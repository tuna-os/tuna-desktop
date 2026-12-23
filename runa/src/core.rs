//! The session: one thread with a GLib main loop owns the control socket, the
//! settings, the notification service and the timers. It hands the surfaces a
//! new [`Session`] after every change and carries out their [`Cmd`]s.

use std::cell::RefCell;
use std::os::fd::AsRawFd;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gio::prelude::*;
use tuna_shell_control::gsettings::{self, settings};
use tuna_shell_host::apps::{self, AppEntry};
use tuna_shell_host::control::{ControlClient, ControlError, Handled};
use tuna_shell_host::intake::NotificationBus;
use tuna_shell_host::notification_policy::GioPolicyStore;
use tuna_shell_host::notifications::{Notification, NotificationCenter, Urgency};

use crate::clock::{self, ClockSettings};
use crate::session::{App, Battery, Cmd, Notice, Osd, Session, Toggles, Window, match_app};

/// `MessageTray.NOTIFICATION_TIMEOUT` and `osdWindow.HIDE_TIMEOUT` of GNOME
/// Shell 51, and the workspace popup's `DISPLAY_TIMEOUT`.
const BANNER_TIMEOUT: Duration = Duration::from_millis(4000);
const OSD_TIMEOUT: Duration = Duration::from_millis(1500);
const WORKSPACE_TIMEOUT: Duration = Duration::from_millis(600);

/// `NotificationClosed` reasons.
const EXPIRED: u32 = 1;
const DISMISSED: u32 = 2;

type Sink = Box<dyn Fn(Arc<Session>)>;

/// Starts the session thread. `sink` runs on it, once per change.
pub fn spawn(commands: async_channel::Receiver<Cmd>, sink: impl Fn(Arc<Session>) + Send + 'static) {
    std::thread::Builder::new()
        .name("session".into())
        .spawn(move || run(commands, Box::new(sink)))
        .expect("the session thread starts");
}

fn would_block(e: &ControlError) -> bool {
    matches!(e, ControlError::Io(e) if e.kind() == std::io::ErrorKind::WouldBlock)
}

/// Connects, greets and waits (at most 5 s) for the first snapshot.
fn attach() -> Option<ControlClient> {
    let path = std::env::var_os("TUNA_CONTROL_SOCKET")?;
    let mut control = ControlClient::connect(std::path::Path::new(&path)).ok()?;
    control.send_hello().ok()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut greeted = false;
    while Instant::now() < deadline {
        let step = if greeted {
            control
                .poll()
                .map(|h| matches!(h, Handled::Snapshot { .. }))
        } else {
            control.await_hello().map(|()| {
                greeted = true;
                false
            })
        };
        match step {
            Ok(true) => return Some(control),
            Ok(false) => {}
            Err(e) if would_block(&e) => std::thread::sleep(Duration::from_millis(2)),
            Err(e) => {
                eprintln!("runa-tuna: control handshake failed: {e}");
                return None;
            }
        }
    }
    eprintln!("runa-tuna: control handshake timed out");
    None
}

struct Core {
    control: Option<ControlClient>,
    session: Session,
    sink: Sink,
    entries: Vec<AppEntry>,
    center: Arc<Mutex<NotificationCenter>>,
    bus: NotificationBus,
    clock: Option<gio::Settings>,
    interface: Option<gio::Settings>,
    color: Option<gio::Settings>,
    notifications: Option<gio::Settings>,
    shell: Option<gio::Settings>,
    osd_timer: Option<glib::SourceId>,
    workspace_timer: Option<glib::SourceId>,
    banner_timer: Option<glib::SourceId>,
}

type Shared = Rc<RefCell<Core>>;

fn run(commands: async_channel::Receiver<Cmd>, sink: Sink) {
    // Rune never touches GLib, so this thread takes the default context: GIO
    // and the notification policy deliver there.
    let context = glib::MainContext::default();
    let _owner = context
        .acquire()
        .expect("nothing else runs GLib's main loop");

    let control = attach();
    if control.is_none() {
        eprintln!("runa-tuna: no compositor control socket; windows and workspaces stay empty");
    }

    let mut center = NotificationCenter::load_system();
    center.set_policy(Arc::new(GioPolicyStore::new()));
    let center = Arc::new(Mutex::new(center));
    let mut bus = NotificationBus::new(center.clone());
    let (changed, changes) = async_channel::unbounded::<()>();
    bus.on_change(move || {
        let _ = changed.try_send(());
    });
    bus.deliver_in(context.clone());
    bus.ensure();

    let interface = settings("org.gnome.desktop.interface");
    let core = Rc::new(RefCell::new(Core {
        session: Session {
            connected: control.is_some(),
            ..Default::default()
        },
        control,
        sink,
        entries: Vec::new(),
        center,
        bus,
        clock: interface.clone(),
        interface,
        color: settings("org.gnome.settings-daemon.plugins.color"),
        notifications: settings("org.gnome.desktop.notifications"),
        shell: settings("org.gnome.shell"),
        osd_timer: None,
        workspace_timer: None,
        banner_timer: None,
    }));

    watch_settings(&core);
    watch_input_settings(&core);
    crate::background::watch();
    watch_control(&core);
    watch_apps(&core);
    watch_battery(&core);
    tick_clock(&core);
    refresh(&core);

    glib::spawn_future_local({
        let core = core.clone();
        async move {
            while changes.recv().await.is_ok() {
                refresh(&core);
            }
        }
    });
    glib::spawn_future_local({
        let core = core.clone();
        async move {
            while let Ok(cmd) = commands.recv().await {
                execute(&core, cmd);
                // Commands can leave frames in the client's buffer, which the
                // socket's watch would not see.
                drain(&core);
                refresh(&core);
            }
        }
    });
    glib::MainLoop::new(Some(&context), false).run();
}

fn has(s: &gio::Settings, key: &str) -> bool {
    s.settings_schema()
        .is_some_and(|schema| schema.has_key(key))
}

fn boolean(s: &Option<gio::Settings>, key: &str) -> Option<bool> {
    s.as_ref().filter(|s| has(s, key)).map(|s| s.boolean(key))
}

/// Rebuilds what is read rather than pushed, and hands it to the surfaces.
fn refresh(core: &Shared) {
    let c = &mut *core.borrow_mut();
    if let Some(control) = &c.control {
        read_control(control, &mut c.session);
    }
    c.session.clock = clock::text(
        &jiff::ZonedDateTime::now().datetime(),
        c.clock.as_ref().map(clock_settings).unwrap_or_default(),
    );
    c.session.favorites = match &c.shell {
        Some(s) => {
            // The desktop entries here go by their name without the extension.
            let ids = s.strv("favorite-apps");
            ids.iter()
                .map(|id| id.trim_end_matches(".desktop").to_owned())
                .collect()
        }
        None => Vec::new(),
    };
    let accent = c.interface.as_ref().filter(|s| has(s, "accent-color"));
    c.session.accent = crate::background::accent(
        &accent.map_or_else(Default::default, |s| s.string("accent-color")),
    );
    c.session.toggles = Toggles {
        dark: c
            .interface
            .as_ref()
            .map(|s| s.string("color-scheme") == "prefer-dark"),
        night_light: boolean(&c.color, "night-light-enabled"),
        do_not_disturb: boolean(&c.notifications, "show-banners").map(|show| !show),
    };
    {
        let center = c.center.lock().unwrap_or_else(|e| e.into_inner());
        let banner = center
            .banners()
            .first()
            .map(|n| (notice(n), n.urgency == Urgency::Critical));
        c.session.notices = center.history().iter().rev().map(notice).collect();
        let (banner, critical) = banner.map_or((None, false), |(b, c)| (Some(b), c));
        if banner.as_ref().map(|b| b.id) != c.session.banner.as_ref().map(|b| b.id) {
            if let Some(timer) = c.banner_timer.take() {
                timer.remove();
            }
            // GNOME leaves critical banners up until they are dealt with.
            if let Some(id) = banner.as_ref().filter(|_| !critical).map(|b| b.id) {
                let core = core.clone();
                c.banner_timer = Some(glib::timeout_add_local_once(BANNER_TIMEOUT, move || {
                    core.borrow_mut().banner_timer = None;
                    let _ = core.borrow().bus.dismiss_banner(id as u32, EXPIRED);
                    refresh(&core);
                }));
            }
        }
        c.session.banner = banner;
    }
    (c.sink)(Arc::new(c.session.clone()));
}

fn read_control(control: &ControlClient, session: &mut Session) {
    let model = control.model();
    session.connected = true;
    session.locked = control.locked();
    let ids: Vec<&str> = session.apps.iter().map(|a| a.id.as_str()).collect();
    session.windows = model
        .windows()
        .iter()
        .map(|w| Window {
            id: w.id,
            title: w.title.clone(),
            app: w
                .app_id
                .as_deref()
                .map(|id| match_app(id, &ids).unwrap_or(id).to_owned()),
            focused: w.active,
        })
        .collect();
    session.workspaces = model.workspaces().to_vec();
    session.active_workspace = model.active_workspace();
    session.overview = model.is_overview_open();
    let (previews, hovered) = control.overview_previews();
    session.previews = previews.to_vec();
    session.hovered = hovered;
    session.switcher = model
        .is_switcher_open()
        .then(|| (model.switcher_items(), model.switcher_selection()));
    let outputs = control.outputs();
    if let Some(o) = outputs.iter().find(|o| o.primary).or(outputs.first()) {
        session.screen = (o.width as f32, o.height as f32);
    }
}

fn notice(n: &Notification) -> Notice {
    let actions = n.actions();
    Notice {
        id: n.id,
        app: n.app().to_owned(),
        icon: n.icon().to_owned(),
        title: n.summary().to_owned(),
        body: n.body_text(),
        received: n.received(),
        actions: actions
            .iter()
            .filter(|a| a.id != "default")
            .map(|a| (a.id.clone(), a.label.clone()))
            .collect(),
        has_default: actions.iter().any(|a| a.id == "default"),
    }
}

fn clock_settings(s: &gio::Settings) -> ClockSettings {
    ClockSettings {
        twelve_hour: s.string("clock-format") == "12h",
        weekday: s.boolean("clock-show-weekday"),
        date: s.boolean("clock-show-date"),
        seconds: s.boolean("clock-show-seconds"),
    }
}

/// Shows the time again when the next minute (or second) starts.
fn tick_clock(core: &Shared) {
    let seconds = core
        .borrow()
        .clock
        .as_ref()
        .is_some_and(|s| s.boolean("clock-show-seconds"));
    let wait = clock::until_next(&jiff::ZonedDateTime::now().datetime(), seconds);
    let core = core.clone();
    glib::timeout_add_local_once(wait, move || {
        refresh(&core);
        tick_clock(&core);
    });
}

fn watch_settings(core: &Shared) {
    let all = {
        let c = core.borrow();
        [&c.interface, &c.color, &c.notifications, &c.shell].map(Clone::clone)
    };
    for s in all.into_iter().flatten() {
        let core = core.clone();
        s.connect_changed(None, move |_, _| {
            // Writing a setting signals before `execute` lets go of the core.
            let core = core.clone();
            glib::idle_add_local_once(move || refresh(&core));
        });
    }
}

/// Keyboard layout, pointers and touchpad follow GNOME's settings, which the
/// compositor hears about from its shell.
fn watch_input_settings(core: &Shared) {
    let all = Rc::new(gsettings::input_schemas());
    let send = {
        let (core, all) = (core.clone(), all.clone());
        move || {
            if let Some(control) = core.borrow_mut().control.as_mut() {
                let _ = control.set_input_settings(gsettings::input_settings(&all, false));
            }
        }
    };
    send();
    for s in all.iter().flatten() {
        let send = send.clone();
        s.connect_changed(None, move |_, _| {
            let send = send.clone();
            glib::idle_add_local_once(send);
        });
    }
}

fn watch_control(core: &Shared) {
    let watched = core
        .borrow()
        .control
        .as_ref()
        .map(|c| (c.as_raw_fd(), c.connection_generation()));
    let Some((fd, generation)) = watched else {
        return;
    };
    let source = core.clone();
    glib_unix::unix_fd_add_local(
        fd,
        glib::IOCondition::IN | glib::IOCondition::HUP,
        move |_, _| {
            let alive = drain(&source);
            refresh(&source);
            if !alive {
                // The compositor restarts its shell with a new socket.
                eprintln!("runa-tuna: the compositor closed the control socket");
                std::process::exit(1);
            }
            let now = source
                .borrow()
                .control
                .as_ref()
                .map(|c| c.connection_generation());
            if now != Some(generation) {
                watch_control(&source);
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        },
    );
    // What came with the first snapshot is in the buffer already.
    drain(core);
}

/// Handles every message that has arrived. False: the connection is gone.
fn drain(core: &Shared) -> bool {
    loop {
        let message = match core.borrow_mut().control.as_mut() {
            None => return true,
            Some(control) => match control.poll() {
                Ok(message) => message,
                Err(e) if would_block(&e) => {
                    if control.has_buffered_frame() {
                        continue;
                    }
                    return true;
                }
                Err(e) => {
                    eprintln!("runa-tuna: control: {e}");
                    if control.is_closed() || matches!(e, ControlError::Decode(_)) {
                        return false;
                    }
                    continue;
                }
            },
        };
        handle(core, message);
    }
}

fn handle(core: &Shared, message: Handled) {
    match message {
        Handled::Gap { .. } => {
            if let Some(control) = core.borrow_mut().control.as_mut() {
                let _ = control.request_snapshot();
            }
        }
        Handled::Environment { .. } => {
            if let Some(control) = &core.borrow().control {
                apps::set_launch_environment(control.environment().to_vec());
            }
        }
        Handled::Overview { open: false } => set_app_grid(&mut core.borrow_mut(), false),
        Handled::ShowOsd { icon, label, .. } => {
            let c = &mut *core.borrow_mut();
            c.session.osd = Some(Osd { icon, label });
            rearm(core, &mut c.osd_timer, OSD_TIMEOUT, |c| {
                c.osd_timer = None;
                c.session.osd = None;
            });
        }
        Handled::WorkspacePopup { index, count } => {
            let c = &mut *core.borrow_mut();
            c.session.workspace_popup = Some((index, count));
            rearm(core, &mut c.workspace_timer, WORKSPACE_TIMEOUT, |c| {
                c.workspace_timer = None;
                c.session.workspace_popup = None;
            });
        }
        // The compositor asks and waits a few seconds, then reverts by itself.
        Handled::ConfirmDisplayChange(_) => {
            eprintln!("runa-tuna: no dialog to confirm a display change yet (docs/spec/runa)");
        }
        _ => {}
    }
}

/// (Re)starts a one-shot timer that changes the core and shows the result.
fn rearm(core: &Shared, timer: &mut Option<glib::SourceId>, after: Duration, f: fn(&mut Core)) {
    if let Some(timer) = timer.take() {
        timer.remove();
    }
    let core = core.clone();
    *timer = Some(glib::timeout_add_local_once(after, move || {
        f(&mut core.borrow_mut());
        refresh(&core);
    }));
}

fn set_app_grid(c: &mut Core, active: bool) {
    if c.session.app_grid == active {
        return;
    }
    c.session.app_grid = active;
    if let Some(control) = c.control.as_mut() {
        let _ = control.set_overview_app_grid(active);
    }
}

fn execute(core: &Shared, cmd: Cmd) {
    let c = &mut *core.borrow_mut();
    let open = c.session.overview;
    let result = match (cmd, c.control.as_mut()) {
        (Cmd::ToggleOverview, Some(control)) => control.toggle_overview().map(drop),
        (Cmd::CloseOverview, Some(control)) if open => control.toggle_overview().map(drop),
        (Cmd::AppGrid(show), Some(control)) => {
            let opened = if show && !open {
                control.toggle_overview().map(drop)
            } else {
                Ok(())
            };
            set_app_grid(c, show);
            opened
        }
        (Cmd::Searching(active), Some(control)) => {
            c.session.searching = active;
            control.set_overview_search(active).map(drop)
        }
        (Cmd::CloseWindow(id), Some(control)) => control.close_window(id).map(drop),
        (Cmd::OpenApp(id), _) => {
            open_app(c, &id, true);
            Ok(())
        }
        (Cmd::LaunchApp(id), _) => {
            open_app(c, &id, false);
            Ok(())
        }
        (Cmd::Dark(on), _) => {
            let scheme = if on { "prefer-dark" } else { "default" };
            c.interface
                .iter()
                .for_each(|s| report(s.set_string("color-scheme", scheme)));
            Ok(())
        }
        (Cmd::NightLight(on), _) => {
            c.color
                .iter()
                .for_each(|s| report(s.set_boolean("night-light-enabled", on)));
            Ok(())
        }
        (Cmd::DoNotDisturb(on), _) => {
            c.notifications
                .iter()
                .for_each(|s| report(s.set_boolean("show-banners", !on)));
            Ok(())
        }
        (Cmd::Invoke(id, action), _) => {
            if let Err(e) = c.bus.invoke_action(id as u32, &action) {
                eprintln!("runa-tuna: notification {id}: {e:?}");
            }
            let _ = c.bus.dismiss_banner(id as u32, DISMISSED);
            Ok(())
        }
        (Cmd::Dismiss(id), _) => {
            let _ = c.bus.dismiss_banner(id as u32, DISMISSED);
            c.center
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(id);
            Ok(())
        }
        (Cmd::ClearNotices, _) => {
            for n in &c.session.notices {
                let _ = c.bus.dismiss_banner(n.id as u32, DISMISSED);
            }
            c.center
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear_history();
            Ok(())
        }
        // No compositor, or an overview that is closed already.
        _ => Ok(()),
    };
    if let Err(e) = result
        && !would_block(&e)
    {
        eprintln!("runa-tuna: command failed: {e}");
    }
}

fn report(written: Result<(), glib::BoolError>) {
    if let Err(e) = written {
        eprintln!("runa-tuna: a setting was not saved: {e}");
    }
}

/// Focuses the app's most recent window, or starts it. Closes the overview.
fn open_app(c: &mut Core, id: &str, focus: bool) {
    let running: Vec<u64> = c
        .session
        .windows
        .iter()
        .filter(|w| focus && w.app.as_deref() == Some(id))
        .map(|w| w.id)
        .collect();
    let recent = c.control.as_ref().and_then(|control| {
        let used = control.model().mru_order();
        used.iter()
            .find(|w| running.contains(w))
            .or(running.first())
            .copied()
    });
    if let Some(window) = recent {
        if let Some(control) = c.control.as_mut() {
            let _ = control.activate_window(window);
        }
    } else if let Some(entry) = c.entries.iter().find(|e| e.app_id == id) {
        if let Err(e) = apps::launch(entry) {
            eprintln!("runa-tuna: {id} did not start: {e}");
        }
    } else {
        eprintln!("runa-tuna: {id} is not installed");
    }
    if c.session.overview
        && let Some(control) = c.control.as_mut()
    {
        let _ = control.toggle_overview();
    }
}

/// Big enough for search results, and for the dash on a screen of twice the density.
fn app_icon(name: &str) -> Option<rune::Pixels> {
    adw::icon::picture(name, 96, 2, adw::shell::overview_text())
}

/// Lists the applications now and whenever one is installed or removed.
fn watch_apps(core: &Shared) {
    let (found, list) =
        async_channel::unbounded::<(Vec<AppEntry>, Vec<App>, Option<rune::Pixels>)>();
    let load = move || {
        let found = found.clone();
        // Reading and rasterizing a few hundred icons takes a while.
        std::thread::spawn(move || {
            let entries = apps::discover_system();
            let mut shown: Vec<App> = entries
                .iter()
                .map(|e| App {
                    id: e.app_id.clone(),
                    name: e.name.clone(),
                    keywords: e.keywords.iter().chain(&e.generic_name).cloned().collect(),
                    icon: e.icon.as_deref().and_then(app_icon),
                })
                .collect();
            shown.sort_by_key(|a| a.name.to_lowercase());
            let _ = found.send_blocking((entries, shown, app_icon("application-x-executable")));
        });
    };
    load();
    let monitor = gio::AppInfoMonitor::get();
    monitor.connect_changed(move |_| load());
    let core = core.clone();
    glib::spawn_future_local(async move {
        let _keep = monitor;
        while let Ok((entries, shown, no_icon)) = list.recv().await {
            let c = &mut *core.borrow_mut();
            c.entries = entries;
            c.session.apps = Arc::new(shown);
            c.session.no_icon = no_icon;
            let core = core.clone();
            glib::idle_add_local_once(move || refresh(&core));
        }
    });
}

/// UPower's aggregate battery. Nothing is shown on a machine without one.
fn watch_battery(core: &Shared) {
    let core = core.clone();
    glib::spawn_future_local(async move {
        let device = gio::DBusProxy::for_bus_future(
            gio::BusType::System,
            gio::DBusProxyFlags::DO_NOT_AUTO_START,
            None,
            "org.freedesktop.UPower",
            "/org/freedesktop/UPower/devices/DisplayDevice",
            "org.freedesktop.UPower.Device",
        )
        .await;
        let Ok(device) = device else { return };
        let read = move |device: &gio::DBusProxy| {
            let get = |name| device.cached_property(name);
            let present = get("IsPresent").and_then(|v| v.get::<bool>()) == Some(true);
            core.borrow_mut().session.battery = present.then(|| Battery {
                percent: get("Percentage")
                    .and_then(|v| v.get::<f64>())
                    .unwrap_or(0.0)
                    .round() as u8,
                icon: get("IconName")
                    .and_then(|v| v.get::<String>())
                    .unwrap_or_default(),
            });
            refresh(&core);
        };
        read(&device);
        device.connect_local("g-properties-changed", false, move |values| {
            if let Ok(device) = values[0].get::<gio::DBusProxy>() {
                read(&device);
            }
            None
        });
        // The proxy lives as long as the shell does.
        std::mem::forget(device);
    });
}
