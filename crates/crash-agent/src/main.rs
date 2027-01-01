//! `tuna-crash-agent`: the crash-to-agent session service (#1913,
//! tuna-crash-agent.service). Idle while `org.tuna.shell default-agent`
//! is empty; otherwise follows new systemd-coredump entries of this
//! user's processes and offers each crash to the agent through an
//! org.freedesktop.Notifications action.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use gio::prelude::*;

use tuna_agent::{Agent, Selection, TerminalSetting};
use tuna_crash_agent::brief::{self, Brief, Flatpak};
use tuna_crash_agent::journal::{self, Coredump};
use tuna_crash_agent::release_version;
use tuna_crash_agent::service::{Follow, Offer, Service, DIAGNOSE_ACTION};
use tuna_crash_agent::wire_body;

const NAME: &str = "tuna-crash-agent";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
/// The app name notifications carry.
const APP_NAME: &str = "Tuna Desktop";
const ICON: &str = "dialog-warning-symbolic";
/// Pending offers kept for their action; the oldest goes first.
const MAX_PENDING: usize = 16;
/// Wait before following again after journalctl exits by itself.
const RESTART_DELAY: Duration = Duration::from_secs(30);

struct State {
    service: Service,
    /// The running journalctl, and its generation (a stopped follower's
    /// loop sees a newer one and ends).
    follower: Option<gio::Subprocess>,
    generation: u64,
    bus: Option<gio::DBusConnection>,
    /// Notification id → the crash it offers.
    pending: Vec<(u32, Coredump)>,
    /// org.freedesktop.Notifications' owner when the last offer went out.
    server: Option<String>,
    _subscriptions: Vec<gio::SignalSubscription>,
}

type Shared = Rc<RefCell<State>>;

fn settings(id: &str) -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    source.lookup(id, true)?;
    Some(gio::Settings::new(id))
}

fn terminal_setting() -> Option<TerminalSetting> {
    let s = settings(tuna_agent::TERMINAL_SCHEMA)?;
    let schema = s.settings_schema()?;
    let read = |key: &str| {
        if schema.has_key(key) {
            s.string(key).to_string()
        } else {
            String::new()
        }
    };
    Some(TerminalSetting {
        exec: read("exec"),
        exec_arg: read("exec-arg"),
    })
}

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("--version") => {
            println!("{NAME} {}", release_version());
            return ExitCode::SUCCESS;
        }
        Some("--help" | "-h") => {
            println!(
                "Usage: {NAME} [--version]\n\nOffers crashes to org.tuna.shell default-agent for \
                 diagnosis; idle while it is empty."
            );
            return ExitCode::SUCCESS;
        }
        Some(other) => {
            eprintln!("{NAME}: unknown argument {other:?}");
            return ExitCode::from(2);
        }
    }
    let Some(shell) = settings(tuna_agent::SCHEMA).filter(|s| {
        s.settings_schema()
            .is_some_and(|k| k.has_key(tuna_agent::KEY))
    }) else {
        eprintln!(
            "{NAME}: {} {} is not installed; nothing to do",
            tuna_agent::SCHEMA,
            tuna_agent::KEY
        );
        return ExitCode::SUCCESS;
    };
    let uid = match std::fs::metadata("/proc/self") {
        Ok(m) => m.uid(),
        Err(e) => {
            eprintln!("{NAME}: cannot tell the user id: {e}");
            return ExitCode::FAILURE;
        }
    };
    let state: Shared = Rc::new(RefCell::new(State {
        service: Service::new(uid),
        follower: None,
        generation: 0,
        bus: None,
        pending: Vec::new(),
        server: None,
        _subscriptions: Vec::new(),
    }));
    let apply = {
        let state = state.clone();
        move |settings: &gio::Settings| {
            let value = settings.string(tuna_agent::KEY);
            let follow = state.borrow_mut().service.set_agent(&value);
            if let Selection::Unknown(id) = state.borrow().service.selection() {
                eprintln!("{NAME}: unknown default-agent {id:?}; staying off");
            }
            match follow {
                Follow::Start => start_following(&state),
                Follow::Stop => stop_following(&state),
                Follow::Keep => {}
            }
        }
    };
    apply(&shell);
    shell.connect_changed(Some(tuna_agent::KEY), move |s, _| apply(s));
    glib::MainLoop::new(None, false).run();
    ExitCode::SUCCESS
}

fn start_following(state: &Shared) {
    let uid = fs_uid();
    let generation = {
        let mut s = state.borrow_mut();
        s.generation += 1;
        s.generation
    };
    let argv = journal::follow_argv(uid);
    let argv: Vec<&OsStr> = argv.iter().map(OsStr::new).collect();
    let process = match gio::Subprocess::newv(
        &argv,
        gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
    ) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{NAME}: cannot follow the journal: {e}");
            schedule_restart(state, generation);
            return;
        }
    };
    let Some(stdout) = process.stdout_pipe() else {
        return;
    };
    state.borrow_mut().follower = Some(process);
    eprintln!(
        "{NAME}: following coredumps for {:?}",
        state.borrow().service.agent().map(|a| a.id)
    );
    let lines = gio::DataInputStream::new(&stdout);
    let state = state.clone();
    glib::spawn_future_local(async move {
        loop {
            let line = match lines.read_line_future(glib::Priority::DEFAULT).await {
                Ok(Some(line)) => String::from_utf8_lossy(&line).into_owned(),
                _ => break,
            };
            if state.borrow().generation != generation {
                return;
            }
            let offer = state.borrow_mut().service.on_line(&line, Instant::now());
            if let Some(mut offer) = offer {
                // A Flatpak's executable name says less than its own name.
                if let Some(app) =
                    brief::flatpak_app_id(&offer.coredump).and_then(|id| app_info(&id))
                {
                    offer.summary = format!("{} crashed", app.display_name());
                }
                notify(&state, offer).await;
            }
        }
        // journalctl ended: by stop_following (a newer generation), or by
        // itself, when it is started again shortly.
        if state.borrow().generation == generation {
            eprintln!("{NAME}: journalctl exited; following again in {RESTART_DELAY:?}");
            state.borrow_mut().follower = None;
            schedule_restart(&state, generation);
        }
    });
}

fn fs_uid() -> u32 {
    std::fs::metadata("/proc/self")
        .map(|m| m.uid())
        .unwrap_or(u32::MAX)
}

fn schedule_restart(state: &Shared, generation: u64) {
    let state = state.clone();
    glib::timeout_add_local_once(RESTART_DELAY, move || {
        let current = state.borrow().generation == generation;
        if current && state.borrow().service.agent().is_some() {
            start_following(&state);
        }
    });
}

fn stop_following(state: &Shared) {
    let mut s = state.borrow_mut();
    s.generation += 1;
    if let Some(process) = s.follower.take() {
        process.force_exit();
    }
    s.pending.clear();
    eprintln!("{NAME}: default agent cleared; not following coredumps");
}

async fn bus(state: &Shared) -> Option<gio::DBusConnection> {
    if let Some(bus) = state.borrow().bus.clone() {
        return Some(bus);
    }
    let bus = gio::bus_get_future(gio::BusType::Session).await.ok()?;
    let weak = Rc::downgrade(state);
    let invoked = bus.subscribe_to_signal(
        None,
        Some(NOTIFICATIONS),
        Some("ActionInvoked"),
        Some(NOTIFICATIONS_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            let Some(state) = weak.upgrade() else { return };
            let Some((id, action)) = signal.parameters.get::<(u32, String)>() else {
                return;
            };
            action_invoked(&state, signal.sender_name, id, &action);
        },
    );
    let weak = Rc::downgrade(state);
    let closed = bus.subscribe_to_signal(
        None,
        Some(NOTIFICATIONS),
        Some("NotificationClosed"),
        Some(NOTIFICATIONS_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            let Some(state) = weak.upgrade() else { return };
            let Some((id, _reason)) = signal.parameters.get::<(u32, u32)>() else {
                return;
            };
            let mut s = state.borrow_mut();
            if s.server.as_deref() == Some(signal.sender_name) {
                s.pending.retain(|(pending, _)| *pending != id);
            }
        },
    );
    let mut s = state.borrow_mut();
    s._subscriptions = vec![invoked, closed];
    s.bus = Some(bus.clone());
    Some(bus)
}

async fn notify(state: &Shared, offer: Offer) {
    let Some(bus) = bus(state).await else {
        eprintln!("{NAME}: no session bus for the crash notification");
        return;
    };
    let owner = bus
        .call_future(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetNameOwner",
            Some(&(NOTIFICATIONS,).to_variant()),
            Some(<(String,) as glib::variant::StaticVariantType>::static_variant_type().as_ref()),
            gio::DBusCallFlags::NONE,
            5_000,
        )
        .await
        .ok()
        .and_then(|v| v.get::<(String,)>())
        .map(|(o,)| o);
    let Some(owner) = owner else {
        eprintln!("{NAME}: no notification server for {}", offer.summary);
        return;
    };
    let actions = vec![DIAGNOSE_ACTION.to_owned(), offer.action_label.clone()];
    let mut hints: HashMap<String, glib::Variant> = HashMap::new();
    hints.insert("urgency".into(), 1u8.to_variant());
    match send(&bus, &owner, &offer.summary, &offer.body, actions, hints).await {
        Some(id) => {
            let mut s = state.borrow_mut();
            if s.service.agent().is_none() {
                return;
            }
            s.server = Some(owner);
            s.pending.push((id, offer.coredump));
            let excess = s.pending.len().saturating_sub(MAX_PENDING);
            s.pending.drain(..excess);
        }
        None => eprintln!("{NAME}: the crash notification failed"),
    }
}

fn action_invoked(state: &Shared, sender: &str, id: u32, action: &str) {
    let (coredump, agent) = {
        let mut s = state.borrow_mut();
        if s.server.as_deref() != Some(sender) {
            return;
        }
        let Some(index) = s.pending.iter().position(|(pending, _)| *pending == id) else {
            return;
        };
        if action != DIAGNOSE_ACTION {
            return;
        }
        let (_, coredump) = s.pending.remove(index);
        // Re-read at the press: the agent may have been changed or cleared.
        let Some(agent) = s.service.agent() else {
            return;
        };
        (coredump, agent)
    };
    let state = state.clone();
    let gnome = terminal_setting();
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(move || prepare(&coredump, agent, gnome.as_ref())).await;
        let outcome = match result {
            Ok(Ok(launch)) => run(&launch).map(|()| launch),
            Ok(Err(e)) => Err(e),
            Err(_) => Err("the diagnosis thread failed".to_owned()),
        };
        match outcome {
            Ok(launch) => {
                eprintln!("{NAME}: opened {}", agent.id);
                if let Some(prompt) = launch.clipboard().map(str::to_owned) {
                    // The person may need the prompt: wl-copy puts it on
                    // the clipboard when it can, else the notification
                    // carries it.
                    let copied = gio::spawn_blocking(move || copy_to_clipboard(&prompt))
                        .await
                        .unwrap_or(false);
                    if let Some(body) = launch.notice(agent, copied) {
                        confirm(&state, &format!("Opened {}", agent.name), &body).await;
                    }
                }
            }
            Err(error) => {
                eprintln!("{NAME}: {error}");
                post(
                    &state,
                    &format!("Could not diagnose with {}", agent.name),
                    &error,
                )
                .await;
            }
        }
    });
}

/// Check the agent, write the brief and plan the launch with the prompt
/// (off the main loop).
fn prepare(
    dump: &Coredump,
    agent: &'static Agent,
    gnome: Option<&TerminalSetting>,
) -> Result<tuna_agent::Launch, String> {
    let session_path = std::env::var_os("PATH");
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let cli_path = tuna_agent::user_path(session_path.as_deref(), home.as_deref());
    let search = cli_path.as_deref().or(session_path.as_deref());
    let lookup = |program: &str| tuna_agent::find_on_path(program, search);
    let app_installed = |id: &str| app_info(id).is_some();
    let env = tuna_agent::Environment {
        terminal: gnome,
        lookup: &lookup,
        app_installed: &app_installed,
        cli_path: cli_path.as_deref(),
        home: home.as_deref(),
    };
    // Check the agent (and terminal) first: no brief for nothing to read it.
    tuna_agent::plan(agent, None, &env).map_err(|e| e.to_string())?;
    let state = brief::state_home(
        std::env::var_os("XDG_STATE_HOME").map(PathBuf::from),
        home.clone(),
    )
    .ok_or("neither XDG_STATE_HOME nor HOME is set")?;
    let root =
        brief::brief_root(&state).map_err(|e| format!("cannot make the brief's directory: {e}"))?;
    let home = home.as_deref().and_then(Path::to_str);
    let info = brief::capture(&brief::info_argv(dump), brief::COMMAND_TIMEOUT)
        .map(|info| brief::redact(&info, home))
        .unwrap_or_else(|| "(coredumpctl info gave nothing)".to_owned());
    let (journal_argv, journal_source) = brief::journal_argv(dump);
    let journal = brief::capture(&journal_argv, brief::COMMAND_TIMEOUT)
        .map(|journal| brief::redact(&brief::trim_journal(&journal), home))
        .unwrap_or_default();
    let flatpak = brief::flatpak_app_id(dump).map(|app_id| {
        let argv = ["flatpak".to_owned(), "info".to_owned(), app_id.clone()];
        let info = brief::capture(&argv, brief::COMMAND_TIMEOUT).unwrap_or_default();
        Flatpak { app_id, info }
    });
    let package = match &flatpak {
        // The host's package database knows nothing of the sandbox.
        Some(f) => Some(match brief::flatpak_version(&f.info) {
            Some(version) => format!("{} {version}", f.app_id),
            None => f.app_id.clone(),
        }),
        None => brief::package(dump, || {
            brief::package_queries(&dump.exe)
                .into_iter()
                .filter(|q| lookup(&q[0]).is_some())
                .find_map(|q| brief::capture(&q, brief::COMMAND_TIMEOUT))
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        }),
    };
    let mut shown = dump.clone();
    shown.exe = brief::redact(&dump.exe, home);
    let content = brief::render(
        &shown,
        &Brief {
            info,
            package,
            tuna_version: release_version().to_owned(),
            journal,
            journal_source,
            flatpak,
        },
    );
    let path = brief::write(&root, &dump.brief_id(), &content)
        .map_err(|e| format!("cannot write the crash brief: {e}"))?;
    brief::prune(&root, SystemTime::now());
    eprintln!("{NAME}: wrote {}", path.display());
    let prompt = tuna_agent::crash_prompt(&path);
    let folder = path.parent().unwrap_or(&root);
    let task = tuna_agent::Task {
        prompt: &prompt,
        folder,
    };
    tuna_agent::plan(agent, Some(&task), &env).map_err(|e| e.to_string())
}

/// A desktop app's entry, `<app_id>.desktop`, when installed (gio 0.22
/// has no `DesktopAppInfo`, so scan the installed apps).
fn app_info(app_id: &str) -> Option<gio::AppInfo> {
    let id = format!("{app_id}.desktop");
    gio::AppInfo::all()
        .into_iter()
        .find(|app| app.id().as_deref() == Some(id.as_str()))
}

/// Carry out a launch on the main loop.
fn run(launch: &tuna_agent::Launch) -> Result<(), String> {
    match launch {
        tuna_agent::Launch::Command { argv, .. } => {
            // In a scope of its own, so restarting or stopping this
            // service never takes the agent's terminal with it.
            let scoped: Vec<std::ffi::OsString> = match tuna_agent::find_on_path(
                "systemd-run",
                std::env::var_os("PATH").as_deref(),
            ) {
                Some(systemd_run) => [
                    systemd_run.into_os_string(),
                    "--user".into(),
                    "--scope".into(),
                    "--collect".into(),
                    "--quiet".into(),
                    "--".into(),
                ]
                .into_iter()
                .chain(argv.iter().cloned())
                .collect(),
                None => argv.clone(),
            };
            let (program, args) = scoped.split_first().ok_or("empty argv")?;
            let mut command = std::process::Command::new(program);
            command
                .args(args)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            if let Some(home) = std::env::var_os("HOME") {
                command.current_dir(home);
            }
            let child = command
                .spawn()
                .map_err(|e| format!("cannot start the agent: {e}"))?;
            if let Ok(pid) = i32::try_from(child.id()) {
                glib::child_watch_add_local(glib::Pid(pid), |_, _| {});
            }
            Ok(())
        }
        tuna_agent::Launch::App { app_id, uri, .. } => {
            let info = app_info(app_id).ok_or_else(|| format!("{app_id} is not installed"))?;
            let uris: Vec<&str> = uri.as_deref().into_iter().collect();
            info.launch_uris(&uris, None::<&gio::AppLaunchContext>)
                .map_err(|e| format!("cannot open {app_id}: {e}"))
        }
    }
}

/// Put `text` on the Wayland clipboard with `wl-copy` (wl-clipboard), the
/// service having no window of its own. False when it is not installed
/// or fails.
fn copy_to_clipboard(text: &str) -> bool {
    use std::io::Write;
    let Some(wl_copy) = tuna_agent::find_on_path("wl-copy", std::env::var_os("PATH").as_deref())
    else {
        return false;
    };
    let Ok(mut child) = std::process::Command::new(wl_copy)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return false;
    };
    let written = child
        .stdin
        .take()
        .is_some_and(|mut stdin| stdin.write_all(text.as_bytes()).is_ok());
    // wl-copy forks to serve the selection and its parent exits at once.
    child.wait().is_ok_and(|status| status.success()) && written
}

/// [`post`], for what only says that something happened: not kept in the list.
async fn confirm(state: &Shared, summary: &str, body: &str) {
    let Some(bus) = bus(state).await else { return };
    let hints = HashMap::from([("transient".to_owned(), true.to_variant())]);
    let _ = send(&bus, NOTIFICATIONS, summary, body, Vec::new(), hints).await;
}

async fn post(state: &Shared, summary: &str, body: &str) {
    let Some(bus) = bus(state).await else { return };
    let _ = send(
        &bus,
        NOTIFICATIONS,
        summary,
        body,
        Vec::new(),
        HashMap::new(),
    )
    .await;
}

/// Show a notification through the server at `dest`, its `body` as plain
/// text; the id it got.
async fn send(
    bus: &gio::DBusConnection,
    dest: &str,
    summary: &str,
    body: &str,
    actions: Vec<String>,
    hints: HashMap<String, glib::Variant>,
) -> Option<u32> {
    // A server that does not answer is taken to show bodies as they are.
    let capabilities = bus
        .call_future(
            Some(dest),
            NOTIFICATIONS_PATH,
            NOTIFICATIONS,
            "GetCapabilities",
            None,
            Some(
                <(Vec<String>,) as glib::variant::StaticVariantType>::static_variant_type()
                    .as_ref(),
            ),
            gio::DBusCallFlags::NONE,
            5_000,
        )
        .await
        .ok()
        .and_then(|v| v.get::<(Vec<String>,)>())
        .map(|(c,)| c)
        .unwrap_or_default();
    let params = (
        APP_NAME,
        0u32,
        ICON,
        summary,
        wire_body(body, &capabilities),
        actions,
        hints,
        -1i32,
    )
        .to_variant();
    bus.call_future(
        Some(dest),
        NOTIFICATIONS_PATH,
        NOTIFICATIONS,
        "Notify",
        Some(&params),
        Some(<(u32,) as glib::variant::StaticVariantType>::static_variant_type().as_ref()),
        gio::DBusCallFlags::NONE,
        10_000,
    )
    .await
    .ok()
    .and_then(|v| v.get::<(u32,)>())
    .map(|(id,)| id)
}
