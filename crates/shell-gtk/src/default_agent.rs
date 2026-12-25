//! The open-agent shortcut (#1912, docs/default-agent.md): opens
//! `org.tuna.shell default-agent`, a desktop app by its desktop file or a
//! CLI in a terminal. Off while the key is empty, its default;
//! [`tuna_agent`] decides what runs, lookups run off the main loop, and a
//! missing agent or terminal is said in a notification instead of
//! running anything.

use std::ffi::OsString;
use std::rc::Rc;

use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use tuna_agent::{Selection, TerminalSetting};

use crate::notify::NotifyUi;

/// The source name the shell's agent notifications show.
const SOURCE: &str = "Tuna Desktop";
const ICON: &str = "utilities-terminal-symbolic";

fn settings(id: &str) -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    source.lookup(id, true)?;
    Some(gio::Settings::new(id))
}

/// The selected agent, from GSettings (off when the schema is missing).
pub fn selection() -> Selection {
    let value = settings(tuna_agent::SCHEMA)
        .filter(|s| {
            s.settings_schema()
                .is_some_and(|schema| schema.has_key(tuna_agent::KEY))
        })
        .map(|s| s.string(tuna_agent::KEY).to_string())
        .unwrap_or_default();
    Selection::from_setting(&value)
}

/// GNOME's preferred terminal, when its schema is installed.
pub fn terminal_setting() -> Option<TerminalSetting> {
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

/// The PATH apps launch with: the session's (launch environment) when it
/// set one, else the shell's.
pub(crate) fn launch_path() -> Option<OsString> {
    tuna_shell_host::apps::launch_environment()
        .into_iter()
        .rev()
        .find(|(k, _)| k == "PATH")
        .map(|(_, v)| OsString::from(v))
        .or_else(|| std::env::var_os("PATH"))
}

/// Open the default agent with no prompt. Does nothing while none is
/// selected.
pub fn open(notify: &Rc<NotifyUi>) {
    let agent = match selection() {
        Selection::Off => {
            eprintln!("tuna-shell-gtk: open-agent: no default agent (org.tuna.shell default-agent is empty)");
            return;
        }
        Selection::Unknown(id) => {
            eprintln!("tuna-shell-gtk: open-agent: unknown default-agent {id:?}");
            return;
        }
        Selection::Agent(agent) => agent,
    };
    let gnome = terminal_setting();
    let path = launch_path();
    let notify = notify.clone();
    glib::spawn_future_local(async move {
        let launch = gio::spawn_blocking(move || {
            let lookup = |program: &str| tuna_agent::find_on_path(program, path.as_deref());
            let app_installed = |id: &str| app_info(id).is_some();
            tuna_agent::plan(
                agent,
                None,
                &tuna_agent::Environment {
                    terminal: gnome.as_ref(),
                    lookup: &lookup,
                    app_installed: &app_installed,
                },
            )
        })
        .await;
        let failure = match launch {
            Ok(Ok(launch)) => match run(&launch) {
                Ok(()) => {
                    if let Some(notice) = launch.notice(agent) {
                        notify.post(SOURCE, ICON, &format!("Opened {}", agent.name), &notice);
                    }
                    return;
                }
                Err(e) => e,
            },
            Ok(Err(e)) => e.to_string(),
            Err(_) => return,
        };
        eprintln!("tuna-shell-gtk: open-agent: {failure}");
        notify.post(
            SOURCE,
            ICON,
            &format!("Could not open {}", agent.name),
            &failure,
        );
    });
}

/// A desktop app's entry, `<app_id>.desktop`, when installed (gio 0.22
/// has no `DesktopAppInfo`, so scan the installed apps).
fn app_info(app_id: &str) -> Option<gio::AppInfo> {
    let id = format!("{app_id}.desktop");
    gio::AppInfo::all()
        .into_iter()
        .find(|app| app.id().as_deref() == Some(id.as_str()))
}

/// Carry out a [`tuna_agent::Launch`]: spawn its argv, or launch its app
/// and put the prompt it cannot take on the clipboard.
fn run(launch: &tuna_agent::Launch) -> Result<(), String> {
    match launch {
        tuna_agent::Launch::Command(argv) => spawn(argv).map_err(|e| e.to_string()),
        tuna_agent::Launch::App { app_id, copy } => {
            if let Some(text) = copy {
                if let Some(display) = gtk4::gdk::Display::default() {
                    display.clipboard().set_text(text);
                }
            }
            let info = app_info(app_id).ok_or_else(|| format!("{app_id} is not installed"))?;
            info.launch(
                &[],
                Some(&tuna_shell_host::apps::application_launch_context()),
            )
            .map_err(|e| e.to_string())
        }
    }
}

pub(crate) fn spawn(argv: &[OsString]) -> std::io::Result<()> {
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "empty argv"))?;
    let mut command = tuna_shell_host::apps::application_command(program);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Some(home) = glib::home_dir().to_str().filter(|h| !h.is_empty()) {
        command.current_dir(home);
    }
    let child = command.spawn()?;
    // Reaped by the main loop, as app launches are.
    if let Ok(pid) = i32::try_from(child.id()) {
        glib::child_watch_add(glib::Pid(pid), |_, _| {});
    }
    Ok(())
}
