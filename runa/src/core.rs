//! The session: one thread with a GLib main loop owns the control socket, the
//! settings, the notification service and the timers. It hands the surfaces a
//! new [`Session`] after every change, carries out their [`Cmd`]s and takes their
//! [`Answer`]s to whoever asked.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gio::prelude::*;
use tuna_shell_control::gsettings::settings;
use tuna_shell_control::{
    CloseDialogResponse, CommandStatus, DwellClick, MAX_WINDOW_ICON_GEOMETRIES,
    OVERVIEW_STATE_SCALE, OutputInfo, PadOsdTarget, WORKSPACE_PROGRESS_SCALE, WindowAction,
    WindowIconGeometry,
};
use tuna_shell_host::apps::{self, AppEntry};
use tuna_shell_host::control::{
    BackgroundMenuRequest, CloseDialogRequest, ControlClient, ControlError, Handled,
    REDIAL_INTERVAL, WindowMenuRequest,
};
use tuna_shell_host::intake::{Invoked, NotificationBus};
use tuna_shell_host::model::ShellModel;
use tuna_shell_host::notification_policy::GioPolicyStore;
use tuna_shell_host::notifications::{
    NotificationAction, NotificationCenter, NotificationError, Urgency,
};
use tuna_shell_host::settings::{GioBackend, PRIVACY_SCHEMA};

use crate::app_filter;
use crate::app_icons;
use crate::auth::{Auth, Timers};
use crate::battery;
use crate::battery_gauge_rules::Look;
use crate::blur::Blur;
use crate::capture::{self, CopyShot, Shot, Sources as ShotSources, Taken};
use crate::clipboard::{self, Clipboard};
use crate::clock::{self, ClockSettings};
use crate::color_picker::{self, ColorPicker};
use crate::commands;
use crate::compass::{self, Windows};
use crate::dates::Dates;
use crate::device_dialog::Devices;
use crate::displays::{self, Sources};
use crate::dock::{self, Dock, Overlap, Plan};
use crate::dock_previews;
use crate::ext::Extensions;
use crate::extensions::watch::{Interest, PathWatch};
use crate::extras::Extras;
use crate::guard::Vital;
use crate::idle_lock;
use crate::indicators::{self, Place, Status};
use crate::input::Input;
use crate::keynav;
use crate::launcher::{self, Launcher, Undo};
use crate::layout_guide::{self, Tour};
use crate::layout_mode::Layout;
use crate::layout_tour::{self, DesktopEvent, Request};
use crate::light::Light;
use crate::lock_notices;
use crate::logic::{self, ClockFormat};
use crate::messages;
use crate::monitors::Monitors;
use crate::mount_operation::ShellMountOperation;
use crate::mpris::Mpris;
use crate::notify::NotifyUi;
use crate::pad_osd::Pads;
use crate::parts::{Part, Parts};
use crate::permits::Permits;
use crate::pictures::Pictures;
use crate::power::{self, Choice, EndSession, People, Wanted};
use crate::programs::{self, Asked, Programs};
use crate::prompts::Prompts;
use crate::read_aloud;
use crate::recording::{Area, Recording};
use crate::removable_media::RemovableMedia;
use crate::run_completion::{command_completion, completion_dirs, completion_prefix};
#[cfg(not(test))]
use crate::screen_time;
use crate::screensaver;
use crate::screenshot_request::{self, Requests};
use crate::screenshot_ui::ScreenshotUi;
use crate::sensors::Sensors;
use crate::services::{Ask, Services, brightness_level};
use crate::session::{
    Answer, App, Asker, Battery, Cmd, Dialog, Ending, Level, LockView, Osd, PowerAction, Prompt,
    Redraw, RunCommand, Same, Session, Stuck, Toggles, Window, WindowMenu, WindowRow,
};
use crate::share_prompt;
use crate::share_service::Prompter;
use crate::sharing::Sharing;
use crate::shell_dbus::{AcceleratorRequest, Service};
use crate::shortcuts::{self, Does};
use crate::shortcuts_overlay;
use crate::spot::Screen;
use crate::super_tap::SuperTap;
use crate::switch_user::{self, SwitchUser};
use crate::switcher::{Follow, Switcher};
use crate::thunderbolt::{self, Notice, Show, Thunderbolt};
use crate::tiles::{self, Tiles};
use crate::tray::{Tray, TrayItem};
use crate::webcam_bubble::{self, SessionWebcam};
use crate::welcome::Greeter;
use crate::welcome_offers::Offer;
use crate::welcome_rules;
use crate::window_attention::WindowAttention;
use crate::words::{ntr, ptr, ptrs, tr, tr_or, trs};
use crate::{
    attention, bus_names, captive_portal, default_agent, dialogs, end_session, gradia, keybindings,
    launcher_entries, pad_osd, pad_osd_dbus, portal_lockdown, screencast_recorder,
    screencast_sources, strip, tray_switch, webcam_camera,
};
use tuna_read_aloud::reading::State;
use tuna_shell_control::Feature as _;
use tuna_shell_control::features::shell_action::ShellAction;
use tuna_shell_control::features::super_tap_launcher::SuperTapLauncher;

/// `osdWindow.HIDE_TIMEOUT` of GNOME Shell 51, and the workspace popup's `DISPLAY_TIMEOUT`.
const OSD_TIMEOUT: Duration = Duration::from_millis(1500);
/// Longer than `wellbeing` takes from one number of a countdown to the next, or it would blink.
#[cfg(not(test))]
const COUNTDOWN_TIMEOUT: Duration = Duration::from_millis(2500);
const WORKSPACE_TIMEOUT: Duration = Duration::from_millis(600);

/// How long the lock screen's clock is alone, and until a refused lock is asked for again.
const HINT: Duration = Duration::from_secs(4);

/// How big the picture of the user is on the lock screen.
const PORTRAIT: u32 = 160;
/// How long the compositor may take to answer.
const ATTACH: Duration = Duration::from_secs(15);
const LOCK_AGAIN: Duration = Duration::from_millis(500);

/// `NotificationClosed` reasons.
const EXPIRED: u32 = 1;
const DISMISSED: u32 = 2;

type Sink = Box<dyn Fn(Arc<Session>, Redraw)>;

/// Starts the session thread. `sink` runs on it, once per change.
pub fn spawn(
    commands: async_channel::Receiver<Cmd>,
    answers: async_channel::Receiver<Answer>,
    sink: impl Fn(Arc<Session>, Redraw) + Send + 'static,
) {
    std::thread::Builder::new()
        .name("session".into())
        .spawn(move || {
            let _vital = Vital("the session thread");
            run(commands, answers, Box::new(sink));
        })
        .expect("the session thread starts");
}

pub fn would_block(e: &ControlError) -> bool {
    matches!(e, ControlError::WouldBlock)
        || matches!(e, ControlError::Io(e) if e.kind() == std::io::ErrorKind::WouldBlock)
}

/// Connects, greets and waits (at most [`ATTACH`]) for the first snapshot.
fn attach() -> Option<ControlClient> {
    let path = std::env::var_os("TUNA_CONTROL_SOCKET")?;
    let mut control = ControlClient::connect(std::path::Path::new(&path)).ok()?;
    control.send_hello().ok()?;
    let deadline = Instant::now() + ATTACH;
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
    /// What the surfaces have.
    drawn: Option<Arc<Session>>,
    sink: Sink,
    entries: Vec<AppEntry>,
    /// What a parent can name them by, and what they allow.
    app_traits: HashMap<String, app_filter::Traits>,
    app_filter: app_filter::Filter,
    center: Arc<Mutex<NotificationCenter>>,
    bus: NotificationBus,
    clock: Option<gio::Settings>,
    interface: Option<gio::Settings>,
    color: Option<gio::Settings>,
    notifications: Option<gio::Settings>,
    shell: Option<gio::Settings>,
    /// The user's own order of quick settings.
    tiles: Option<gio::Settings>,
    search: Option<gio::Settings>,
    launcher: Launcher,
    undo: Undo,
    /// What the shell itself says.
    own: Rc<NotifyUi>,
    reader_notice: crate::a11y::ReaderNotice,
    attention: Option<Rc<WindowAttention>>,
    media: Option<Rc<RemovableMedia>>,
    osd_timer: Option<glib::SourceId>,
    read_aloud_timer: Option<glib::SourceId>,
    read_aloud_watch: Option<gio::SignalSubscription>,
    workspace_timer: Option<glib::SourceId>,
    banner_timer: Option<glib::SourceId>,
    /// The banner is being read or answered.
    banner_kept: bool,
    /// Counts banners, so that waiting for somebody to read one ends with it.
    banners: u64,
    /// The date menu is open, and shows the notifications in place of a banner.
    list_open: bool,
    /// That, or the session is locked.
    banner_blocked: (bool, bool),
    /// The notifications or players have changed since they were last read.
    messages_changed: bool,
    pictures: Rc<Pictures>,
    mpris: Option<Rc<Mpris>>,
    date_displays: Option<Sources>,
    /// What the displays show has changed since it was last read.
    displays_changed: bool,
    /// The settings of each app that has sent something.
    policies: Vec<(String, gio::Settings)>,
    services: Option<Rc<Services>>,
    extras: Option<Rc<Extras>>,
    /// The pictures for the screenshot tool are being taken.
    freezing: bool,
    /// The apps that wait for a picture of the user's choice, and one for a colour.
    asked: Rc<Requests>,
    picking: Option<color_picker::Done>,
    light: Option<Rc<Light>>,
    sensors: Option<Rc<Sensors>>,
    monitors: Option<Rc<Monitors>>,
    parts: Option<Rc<Parts>>,
    devices: Option<Rc<Devices>>,
    sharing: Sharing,
    recording: Option<Rc<Recording>>,
    pending_webcam: Option<SessionWebcam>,
    webcam_id: u32,
    thunderbolt: Option<Rc<Thunderbolt>>,
    pads: Pads,
    pad_calls: Option<Rc<pad_osd_dbus::Service>>,
    /// The icon of Thunderbolt while it looks for devices.
    probing: Rc<Cell<Option<&'static str>>>,
    /// While other programs may put icons in the top bar.
    tray: Option<Tray>,
    /// All of them, also those an extension stands for.
    tray_items: Vec<TrayItem>,
    extensions: Option<Rc<Extensions>>,
    session_bus: Option<gio::DBusConnection>,
    end_session: Option<Rc<EndSession>>,
    /// What the power menu could offer, if the administrator allows it.
    power: Vec<PowerAction>,
    switch_user: SwitchUser,
    switch_user_timer: Option<glib::SourceId>,
    /// Too little battery to install updates.
    battery_low: bool,
    /// Ends the count of the screen time.
    screen_time: Option<Rc<dyn Fn()>>,
    /// Asks a parent for more time.
    more_time: Option<Rc<dyn Fn()>>,
    /// Whether a parent has set limits, reached or not.
    limited: Option<Rc<dyn Fn() -> bool>>,
    lockdown: Option<gio::Settings>,
    /// `org.gnome.ScreenSaver`, which other programs lock the session with.
    screensaver: Option<Rc<screensaver::Service>>,
    /// The end-session dialog, and the seconds left of all it had.
    ending: Option<(Wanted, u32)>,
    /// The seconds left to keep a change of the displays.
    displays: Option<u32>,
    display_timer: Option<glib::SourceId>,
    /// Windows that don't answer, the last one on top.
    stuck: Vec<CloseDialogRequest>,
    /// The name and the keys of the shell, for other programs and for its own.
    programs: Option<Rc<Service>>,
    /// Whether GNOME's settings daemon has the keys for sound and brightness, once that is known.
    daemon: Option<bool>,
    /// What the list of all keys is read from.
    listed: Rc<shortcuts_overlay::Watched>,
    auth: Auth,
    /// The file of the user's picture, and who says when it changes.
    portrait: Option<String>,
    account: Option<Rc<end_session::FollowedAccount>>,
    asking: Asking,
    /// The seat's screen is touched.
    touch: bool,
    /// Whether a locked session may be restarted.
    restart: Option<gio::Settings>,
    hint_timer: Option<glib::SourceId>,
    swipe_timer: Option<glib::SourceId>,
    prompts: Option<Rc<Prompts>>,
    /// What the cloud drive service asks about a share.
    share: share_prompt::Board,
    sharer: Option<Rc<Prompter>>,
    /// The icon that says that something knows where the user is.
    located: Option<String>,
    input: Option<Rc<Input>>,
    /// What resting the pointer does next.
    next_click: DwellClick,
    /// The keyboard aid the user is asked about.
    aid: Option<crate::keyboard_aids::Switched>,
    /// The scrolling layout, and the tours.
    strip: Option<Rc<strip::Follow>>,
    layout_tour: Option<Rc<Tour>>,
    /// Mosaic's has the key that opens a window.
    window_key: bool,
    /// Welcomes the user, once.
    greeter: Option<Rc<Greeter>>,
    lock_fills: lock_notices::Fills,
    clipboard: Clipboard,
    permits: Permits,
    /// What is blurred behind the shell.
    blur: Option<Blur>,
    /// What a lone Super tap does.
    super_tap: Option<SuperTap>,
    dock: Dock,
    dock_timer: Option<glib::SourceId>,
    /// How often the dock has shown the windows of an app.
    previews: u32,
    screens: Vec<Screen>,
    /// While the dock shows the trash.
    trash: Option<gio::FileMonitor>,
    /// Where the compositor was told that the icons of the windows are, and in which connection.
    icons: (u64, Vec<WindowIconGeometry>),
    /// Where Activities is, and what the compositor was told of that, in which connection.
    activities: (Option<Span>, Option<(u64, Span)>),
    switching: Follow,
    /// For when the windows of the chosen app show, and for their motion.
    switch_timer: Option<glib::SourceId>,
    switch_moves: bool,
}

impl Core {
    /// The user did something that a tour may ask for.
    fn tell_tour(&self, event: DesktopEvent) {
        self.layout_tour.iter().for_each(|t| t.did(event));
    }
}

type Shared = Rc<RefCell<Core>>;
/// Where something begins in the top bar, and how wide it is.
type Span = (u32, u32);

fn run(
    commands: async_channel::Receiver<Cmd>,
    answers: async_channel::Receiver<Answer>,
    sink: Sink,
) {
    // Rune never touches GLib, so this thread takes the default context: GIO
    // and the notification policy deliver there.
    let context = glib::MainContext::default();
    let _owner = context
        .acquire()
        .expect("nothing else runs GLib's main loop");

    let control = attach();
    if control.is_none() {
        eprintln!("runa-tuna: no compositor control socket; windows and workspaces stay empty");
        // One that is there but doesn't answer could lock without this program hearing of it.
        if std::env::var_os("TUNA_CONTROL_SOCKET").is_some() {
            drop(Vital("the connection to the compositor"));
        }
    }

    // Keys that an extension Tuna replaces cleared and never put back: once, and before they are
    // grabbed.
    crate::extension_restore::run_at_session_start();

    let mut center = NotificationCenter::load_system();
    center.set_policy(Arc::new(GioPolicyStore::new()));
    // An app may have been switched off since.
    center.apply_policy();
    let center = Arc::new(Mutex::new(center));
    let mut bus = NotificationBus::new(center.clone());
    let (changed, changes) = async_channel::unbounded::<()>();
    bus.on_change(move || {
        let _ = changed.try_send(());
    });
    bus.deliver_in(context.clone());
    bus.activation_tokens(Box::new(|app| crate::tokens::mint(Some(app))));
    let (open, to_open) = async_channel::unbounded::<String>();
    bus.on_open_app(move |id| {
        let _ = open.try_send(id.to_owned());
    });
    bus.ensure();

    let interface = settings("org.gnome.desktop.interface");
    let calendar = settings("org.gnome.desktop.calendar");
    // The core doesn't exist yet, and some changes come from inside `execute`.
    let (soon, changes_soon) = async_channel::unbounded::<()>();
    let undo = Undo::default();
    let launcher = {
        let (soon, center, undo) = (soon.clone(), center.clone(), undo.clone());
        let changed = Rc::new(move || {
            let _ = soon.try_send(());
        });
        let tell = {
            let changed = changed.clone();
            move |text: String, how| {
                undo.remember(tell_undoable(&center, &text), how);
                changed();
            }
        };
        Launcher::new(changed, Box::new(tell))
    };
    let own = {
        let soon = soon.clone();
        NotifyUi::new(center.clone(), move || {
            let _ = soon.try_send(());
        })
    };
    let core = Rc::new(RefCell::new(Core {
        session: Session {
            connected: control.is_some(),
            dash_icon: std::env::var("RUNA_DASH_ICON")
                .ok()
                .and_then(|v| v.parse().ok()),
            dates: Same::new(read_dates(calendar.as_ref())),
            ..Default::default()
        },
        control,
        drawn: None,
        sink,
        entries: Vec::new(),
        app_traits: HashMap::new(),
        app_filter: Default::default(),
        center,
        bus,
        clock: interface.clone(),
        interface,
        color: settings("org.gnome.settings-daemon.plugins.color"),
        notifications: settings("org.gnome.desktop.notifications"),
        shell: settings("org.gnome.shell"),
        tiles: settings(tiles::SCHEMA),
        search: settings("org.tuna.shell.search"),
        launcher,
        undo: undo.clone(),
        own,
        reader_notice: Default::default(),
        attention: None,
        media: None,
        osd_timer: None,
        read_aloud_timer: None,
        read_aloud_watch: None,
        workspace_timer: None,
        banner_timer: None,
        banner_kept: false,
        banners: 0,
        list_open: false,
        banner_blocked: (false, false),
        messages_changed: true,
        pictures: Rc::default(),
        mpris: None,
        date_displays: None,
        displays_changed: false,
        policies: Vec::new(),
        services: None,
        extras: None,
        freezing: false,
        asked: Rc::default(),
        picking: None,
        light: None,
        sensors: None,
        monitors: None,
        parts: None,
        devices: None,
        sharing: Sharing::default(),
        recording: None,
        pending_webcam: None,
        webcam_id: 0,
        thunderbolt: None,
        pads: Pads::default(),
        pad_calls: None,
        probing: Rc::default(),
        tray: None,
        tray_items: Vec::new(),
        extensions: None,
        session_bus: None,
        end_session: None,
        power: Vec::new(),
        switch_user: SwitchUser::default(),
        switch_user_timer: None,
        battery_low: false,
        screen_time: None,
        more_time: None,
        limited: None,
        lockdown: settings("org.gnome.desktop.lockdown"),
        screensaver: None,
        ending: None,
        displays: None,
        display_timer: None,
        stuck: Vec::new(),
        programs: None,
        daemon: None,
        listed: Rc::new(watched_with_dictation()),
        auth: Auth::default(),
        portrait: None,
        asking: Asking::default(),
        account: None,
        touch: false,
        restart: end_session::restart_settings(),
        hint_timer: None,
        swipe_timer: None,
        prompts: None,
        share: Default::default(),
        sharer: None,
        located: None,
        input: None,
        next_click: DwellClick::Primary,
        aid: None,
        strip: None,
        layout_tour: None,
        window_key: false,
        greeter: None,
        lock_fills: Default::default(),
        clipboard: Clipboard::default(),
        permits: Permits::default(),
        blur: None,
        super_tap: None,
        dock: Dock::default(),
        dock_timer: None,
        previews: 0,
        screens: Vec::new(),
        trash: None,
        icons: Default::default(),
        activities: Default::default(),
        switching: Follow::default(),
        switch_timer: None,
        switch_moves: false,
    }));
    let services = {
        let core = core.clone();
        let shell = core.borrow().shell.clone();
        Services::start(settings("org.gnome.desktop.sound"), shell, move || {
            // Some of these come from inside `execute`.
            let core = core.clone();
            glib::idle_add_local_once(move || refresh(&core));
        })
    };
    core.borrow_mut().services = Some(services);
    start_extras(&core);
    start_prompts(&core);
    start_share_prompt(&core);
    start_own_notices(&core);
    start_recording(&core);
    serve_requests(&core);
    start_thunderbolt(&core);
    start_pads(&core);
    let marked = core.clone();
    launcher_entries::attach(move |app| mark(&marked, app));
    follow_tray(&core);
    start_extensions(&core);

    follow_portrait(&core);
    let input = {
        let core = core.clone();
        Input::start(move || {
            let core = core.clone();
            glib::idle_add_local_once(move || refresh(&core));
        })
    };
    core.borrow_mut().input = Some(input);
    start_messages(&core, to_open);
    if let Some(calendar) = calendar {
        let changed = core.clone();
        calendar.connect_changed(None, move |calendar, _| {
            changed.borrow_mut().session.dates = Same::new(read_dates(Some(calendar)));
            refresh(&changed);
        });
        // It only promises to tell of what was read since it is listened to.
        core.borrow_mut().session.dates = Same::new(read_dates(Some(&calendar)));
        // It signals for as long as it lives.
        std::mem::forget(calendar);
    }

    watch_settings(&core);
    watch_dictation();
    watch_notices(&core);
    let shell = core.borrow().shell.clone();
    core.borrow_mut().dock = Dock::new(shell, dock_changed(&core));
    read_dock(&core);
    let blur = {
        let core = core.clone();
        Blur::start(move || {
            let core = core.clone();
            glib::idle_add_local_once(move || refresh(&core));
        })
    };
    core.borrow_mut().blur = Some(blur);
    let super_tap = {
        let core = core.clone();
        SuperTap::start(move || {
            let core = core.clone();
            glib::idle_add_local_once(move || refresh(&core));
        })
    };
    core.borrow_mut().super_tap = Some(super_tap);
    let clipboard = {
        let core = core.clone();
        Clipboard::new(move || {
            let core = core.clone();
            glib::idle_add_local_once(move || refresh(&core));
        })
    };
    core.borrow_mut().clipboard = clipboard;
    let looks = {
        let core = core.clone();
        move || {
            let core = core.clone();
            glib::idle_add_local_once(move || refresh(&core));
        }
    };
    crate::a11y::watch(looks.clone());
    crate::click_type::watch(looks.clone());
    crate::gauge::watch(looks);
    watch_input_settings(&core);
    {
        let core = core.clone();
        idle_lock::follow(move |ms| {
            // A setting the shell writes signals while the core is taken.
            let core = core.clone();
            glib::idle_add_local_once(move || {
                if let Some(control) = core.borrow_mut().control.as_mut() {
                    let _ = control.set_idle_timeout(ms);
                }
            });
        });
    }
    start_screensaver(&core);
    let switch_user = {
        let core = core.clone();
        SwitchUser::start(move || {
            let core = core.clone();
            glib::idle_add_local_once(move || refresh(&core));
        })
    };
    core.borrow_mut().switch_user = switch_user;
    crate::magnifier_sync::start_sync();
    crate::magnifier_sync::start_zoom_requests();
    crate::switcher::watch({
        let core = core.clone();
        move |policy| {
            if let Some(control) = core.borrow_mut().control.as_mut() {
                control.set_switcher_workspace_policy(policy);
            }
        }
    });
    crate::switcher::watch_layers({
        let core = core.clone();
        move |on| {
            if let Some(control) = core.borrow_mut().control.as_mut() {
                control.set_switcher_floating_separately(on);
            }
        }
    });
    let names = core.borrow().strip.as_ref().map(|s| s.names.clone());
    crate::background::watch(names);
    start_programs(&core);
    start_read_aloud(&core);
    watch_control(&core);
    watch_apps(&core);
    watch_app_filter(&core);
    watch_battery(&core);
    #[cfg(not(test))]
    start_screen_time(&core);
    watch_shortcuts(&core);
    join_session_bus(&core);
    tick_clock(&core);
    refresh(&core);

    glib::spawn_future_local({
        let core = core.clone();
        async move {
            while changes.recv().await.is_ok() {
                refresh_messages(&core);
            }
        }
    });
    glib::spawn_future_local({
        let core = core.clone();
        async move {
            while changes_soon.recv().await.is_ok() {
                // It may have told something.
                refresh_messages(&core);
            }
        }
    });
    let answered = core.clone();
    // GLib only drops a future that panics, and the rest would go on.
    let (heard, taken) = (Vital("the commands"), Vital("the answers"));
    listen(
        commands,
        answers,
        move |cmd| {
            let _ = &heard;
            command(&core, cmd);
        },
        move |answer| {
            let _ = &taken;
            take(&answered, answer);
        },
    );
    glib::MainLoop::new(Some(&context), false).run();
}

/// Has this thread's main loop handle what the surfaces send. Answers have a channel of their own;
/// the commands that wait go before one, so that it can't overtake what was done before it.
fn listen(
    commands: async_channel::Receiver<Cmd>,
    answers: async_channel::Receiver<Answer>,
    command: impl Fn(Cmd) + Clone + 'static,
    take: impl Fn(Answer) + 'static,
) {
    glib::spawn_future_local({
        let (commands, command) = (commands.clone(), command.clone());
        async move {
            while let Ok(answer) = answers.recv().await {
                while let Ok(cmd) = commands.try_recv() {
                    command(cmd);
                }
                take(answer);
            }
        }
    });
    glib::spawn_future_local(async move {
        while let Ok(cmd) = commands.recv().await {
            command(cmd);
        }
    });
}

fn command(core: &Shared, cmd: Cmd) {
    match cmd {
        // What comes of these takes the core.
        Cmd::ShareAnswer(id, yes) => {
            let board = core.borrow().share.clone();
            board.answer(id, yes);
        }
        Cmd::ShareShown(id) => {
            let board = core.borrow().share.clone();
            board.shown(id);
        }
        Cmd::Displays => show_again(core),
        Cmd::Screens(screens) => {
            core.borrow_mut().screens = screens;
            follow(core);
        }
        Cmd::Alive => crate::guard::alive(crate::guard::Thread::Session),
        Cmd::LockAgain => {
            let core = core.clone();
            glib::timeout_add_local_once(LOCK_AGAIN, move || refresh(&core));
        }
        cmd => {
            execute(core, cmd);
            follow(core);
        }
    }
}

/// Takes what was typed to whoever asked. Nothing of it may be printed.
fn take(core: &Shared, answer: Answer) {
    match answer {
        Answer::Unlock(question, typed) => {
            authenticate(core, |auth, control| auth.answer(control, question, typed));
        }
        Answer::Prompt {
            id,
            values,
            check,
            options,
        } => {
            // Their answers come back to the core.
            let prompts = core.borrow().prompts.clone();
            if let Some(prompts) = prompts {
                prompts.reply(id, values, check, &options);
            }
        }
    }
    follow(core);
}

/// Shows what came of a command or an answer. They can leave frames in the client's buffer, which
/// the socket's watch would not see.
fn follow(core: &Shared) {
    pump(core);
}

/// Puts back the surfaces that went with a monitor. That they went can be heard of a little after
/// the monitor.
fn show_again(core: &Shared) {
    for wait in [0, 200, 1000] {
        let core = core.clone();
        glib::timeout_add_local_once(Duration::from_millis(wait), move || {
            let c = core.borrow();
            (c.sink)(Arc::new(c.session.clone()), Redraw::All);
        });
    }
}

pub fn has(s: &gio::Settings, key: &str) -> bool {
    s.settings_schema()
        .is_some_and(|schema| schema.has_key(key))
}

fn boolean(s: &Option<gio::Settings>, key: &str) -> Option<bool> {
    s.as_ref().filter(|s| has(s, key)).map(|s| s.boolean(key))
}

/// Reads whether the session is locked along with the rest the compositor says, and what the lock
/// screen shows then.
fn follow_lock(core: &Shared) {
    let c = &mut *core.borrow_mut();
    if let Some(control) = &c.control {
        read_control(control, &c.launcher, &mut c.session);
    }
    if !c.session.locked {
        if *c.auth.view() != LockView::default() {
            c.auth.forget();
        }
        c.session.lock = LockView::default();
        c.hint_timer.take().into_iter().for_each(|t| t.remove());
        return;
    }
    let now = jiff::ZonedDateTime::now().datetime();
    let twelve_hour = c
        .clock
        .as_ref()
        .map(clock_settings)
        .is_some_and(|s| s.twelve_hour);
    let format = match twelve_hour {
        true => ClockFormat::TwelveHour,
        false => ClockFormat::TwentyFourHour,
    };
    let mut lock = LockView {
        time: logic::lock_clock_text(&now, format),
        date: logic::lock_date_text(now.date()),
        name: logic::real_name(),
        hint: c.session.lock.hint,
        limit: c.auth.limited(),
        // It stays until the agent, which hears of the lock later, says otherwise.
        approval: c.session.lock.approval.take(),
        other_user: may_switch_other(c),
        picture: c
            .pictures
            .icon(c.portrait.as_deref().unwrap_or_default(), PORTRAIT),
        notices: std::mem::take(&mut c.session.lock.notices),
        players: std::mem::take(&mut c.session.lock.players),
        power: lock_power(c),
        ending: std::mem::take(&mut c.session.lock.ending),
        touch: c.touch,
        ..c.auth.view().clone()
    };
    if lock.prompt {
        lock.hint = false;
        c.hint_timer.take().into_iter().for_each(|t| t.remove());
    } else if !lock.hint && c.hint_timer.is_none() {
        rearm(core, &mut c.hint_timer, HINT, |c| {
            c.hint_timer = None;
            c.session.lock.hint = true;
        });
    }
    c.session.lock = lock;
}

/// What the power button may do on the lock screen: sleep, and what the user and the administrator
/// allow besides.
fn lock_power(c: &Core) -> Vec<PowerAction> {
    let ends = boolean(&c.lockdown, "disable-log-out") != Some(true);
    let restart = boolean(&c.restart, end_session::KEY_RESTART_ENABLED) == Some(true);
    let may = |a: &PowerAction| {
        *a == PowerAction::Suspend || end_session::lock_power_actions_visible(restart, &[*a], ends)
    };
    c.power.iter().copied().filter(may).collect()
}

/// Whether this may happen while the session is locked. What was pressed may be older than the lock,
/// or than a setting. Only what is named here does: a new command waits for the unlock.
fn may_while_locked(c: &Core, cmd: &Cmd) -> bool {
    use Cmd::*;
    match cmd {
        Power(action) | EndSession(Some(action)) => lock_power(c).contains(action),
        Media(player, _) => c.session.lock.players.iter().any(|p| p.id == *player),
        // What the lock screen offers, and a parent's approval.
        EndSession(None) | OtherUser | FlipAccess(_) | MoreTime | Refuse(_) => true,
        Input(request) => request.may_while_locked(),
        // What the surfaces say by themselves.
        LockAgain | Displays | Screens(_) | Alive | ActivitiesAt(..) | RecordingShown => true,
        // What was open closes.
        CloseOverview | CloseShortcuts | CloseRun | CloseWindowMenu(None) | QuickClosed => true,
        AppGrid(on) | Searching(on) | ListOpen(on) | Ask(crate::services::Ask::WifiMenu(on)) => !on,
        HideBanner(_) | KeepBanner(_) | LeaveBanner => true,
        _ => false,
    }
}

/// Lets something happen to the lock screen's questions, and starts the timers that come of it.
fn authenticate(core: &Shared, step: impl FnOnce(&mut Auth, &mut ControlClient) -> Timers) {
    let timers = {
        let c = &mut *core.borrow_mut();
        match c.control.as_mut() {
            Some(control) => step(&mut c.auth, control),
            None => return,
        }
    };
    timers.into_iter().for_each(|t| wait_for(core, t));
}

fn wait_for(core: &Shared, (token, ms): (u64, u64)) {
    let core = core.clone();
    glib::timeout_add_local_once(Duration::from_millis(ms), move || {
        authenticate(&core, |auth, control| auth.timeout(control, token));
        refresh(&core);
    });
}

/// Follows the user's picture.
fn follow_portrait(core: &Shared) {
    let user = glib::user_name().to_string_lossy().into_owned();
    follow_picture(core, user, |c, _| Some((&mut c.portrait, &mut c.account)));
}

/// Another account whose password is asked for, and its picture.
#[derive(Default)]
struct Asking {
    login: String,
    picture: Option<String>,
    account: Option<Rc<end_session::FollowedAccount>>,
}

/// Follows the picture of the account whose password is asked for, unless it is the user's, as long
/// as it is asked for.
fn follow_asked(core: &Shared) {
    let c = &mut *core.borrow_mut();
    let prompt = c.prompts.as_ref();
    let prompt = prompt.and_then(|p| p.approval().or_else(|| p.first()));
    let login = prompt.map(|p| p.login).unwrap_or_default();
    if c.asking.login == login {
        return;
    }
    c.asking = Asking {
        login: login.clone(),
        ..Default::default()
    };
    if !login.is_empty() && *login != *glib::user_name().to_string_lossy() {
        follow_picture(core, login, |c, login| {
            let asked = Some(&mut c.asking).filter(|a| a.login == login);
            asked.map(|a| (&mut a.picture, &mut a.account))
        });
    }
}

/// Where the file of an account's picture is kept, and who says when it changes.
type Followed<'a> = (
    &'a mut Option<String>,
    &'a mut Option<Rc<end_session::FollowedAccount>>,
);

/// Follows the picture of the account with this login name, as long as `place` has a place for it.
fn follow_picture(
    core: &Shared,
    login: String,
    place: impl for<'a> Fn(&'a mut Core, &str) -> Option<Followed<'a>> + Copy + 'static,
) {
    let core = core.clone();
    glib::spawn_future_local(async move {
        let Ok(system) = gio::bus_get_future(gio::BusType::System).await else {
            return;
        };
        let changed = {
            let (core, login) = (core.clone(), login.clone());
            move |account: Option<end_session::Account>| {
                let (core, login) = (core.clone(), login.clone());
                glib::idle_add_local_once(move || {
                    {
                        let c = &mut *core.borrow_mut();
                        let picture = account.and_then(|a| a.icon);
                        // AccountsService keeps the name of the file.
                        picture.iter().for_each(|file| c.pictures.forget(file));
                        match place(c, &login) {
                            Some((file, _)) => *file = picture,
                            None => return,
                        }
                    }
                    refresh(&core);
                });
            }
        };
        if let Some((_, account)) = place(&mut core.borrow_mut(), &login) {
            *account = Some(end_session::follow_account(&system, &login, changed));
        }
    });
}

/// The question with the picture of the account whose password it asks for.
fn with_picture(c: &Core, mut prompt: Prompt) -> Prompt {
    let own = *prompt.login == *glib::user_name().to_string_lossy();
    let file = match own {
        true => &c.portrait,
        false if prompt.login == c.asking.login => &c.asking.picture,
        false => &None,
    };
    let file = file.as_deref().unwrap_or_default();
    prompt.picture = c.pictures.icon(file, PORTRAIT);
    prompt
}

/// Hears of smart cards, as long as the shell runs.
fn follow_smartcards(core: &Shared, bus: &gio::DBusConnection) {
    let core = core.clone();
    let watch = tuna_auth_prompt::smartcard::watch(bus, move |_, any| {
        let core = core.clone();
        glib::idle_add_local_once(move || {
            authenticate(&core, |auth, control| auth.smartcard(control, any));
            refresh(&core);
        });
    });
    std::mem::forget(watch);
}

/// Lets other programs ask the user something.
fn start_prompts(core: &Shared) {
    let later = {
        let core = core.clone();
        move || {
            let core = core.clone();
            glib::idle_add_local_once(move || refresh(&core));
        }
    };
    let answer = {
        let core = core.clone();
        move |request, allow| {
            if let Some(control) = core.borrow_mut().control.as_mut() {
                let _ = control.shortcut_consent(request, allow);
            }
        }
    };
    let located = {
        let (core, later) = (core.clone(), later.clone());
        move |icon: Option<&str>| {
            // It is called with the core in use too, and doesn't matter for that.
            let (core, later, icon) = (core.clone(), later.clone(), icon.map(str::to_owned));
            glib::idle_add_local_once(move || {
                core.borrow_mut().located = icon;
                later();
            });
        }
    };
    let prompts = Prompts::start(later, Rc::new(answer), located);
    core.borrow_mut().prompts = Some(prompts);
}

/// Lets the cloud drive service ask about a share.
fn start_share_prompt(core: &Shared) {
    let board = core.borrow().share.clone();
    let sharer = board.start({
        let core = core.clone();
        move || {
            let core = core.clone();
            glib::idle_add_local_once(move || refresh(&core));
        }
    });
    core.borrow_mut().sharer = Some(sharer);
}

/// Rebuilds what is read rather than pushed, and hands it to the surfaces.
fn refresh(core: &Shared) {
    follow_lock(core);
    follow_own_notices(core);
    let extensions = core.borrow().extensions.clone();
    if let Some(extensions) = extensions {
        extensions.follow(&core.borrow().session);
    }
    let prompts = core.borrow().prompts.clone();
    if let Some(prompts) = &prompts {
        let known = core.borrow().control.is_some();
        // Without a compositor there is nobody to say that the session is locked.
        let locked = core.borrow().session.locked;
        let limited = core.borrow().auth.limited();
        if known {
            prompts.lock(locked, limited);
        }
        follow_asked(core);
        let c = &mut *core.borrow_mut();
        let approval = prompts.approval().filter(|_| locked);
        c.session.lock.approval = approval.map(|p| with_picture(c, p));
    }
    follow_share_prompt(core);
    follow_tour(core);
    let c = &mut *core.borrow_mut();
    if let Some(recording) = &c.recording {
        // Nobody could see or stop it. The compositor ends it too.
        if c.session.locked {
            recording.stop();
        }
        c.session.recording = recording.seconds();
    }
    let live = c.recording.as_ref().is_some_and(|r| r.live());
    follow_webcam(&mut c.session, &mut c.pending_webcam, live);
    if let (Some(screensaver), Some(control)) = (&c.screensaver, &c.control) {
        let locked = (!control.needs_snapshot()).then(|| control.locked());
        screensaver.sync(locked, control.lock_screen_shown());
    }
    follow_dock(core, c);
    let settings = c.clock.as_ref().map(clock_settings).unwrap_or_default();
    c.session.twelve_hour = settings.twelve_hour;
    let now = jiff::ZonedDateTime::now().datetime();
    c.session.clock = c.session.dates.clock(&now, settings);
    c.launcher.write(&mut c.session);
    read_extensions(c);
    tell_activities(c);
    follow_lockdown(c);
    if c.switch_user.ready(c.session.locked) {
        c.switch_user_timer
            .take()
            .into_iter()
            .for_each(|t| t.remove());
        switch_user::go();
    }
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
    c.session.fuzzy = boolean(&c.search, "fuzzy-app-search") == Some(true);
    c.session.tiles = Tiles::read(c.tiles.as_ref());
    if let Some(services) = &c.services {
        let extras = c.extras.as_ref();
        c.session.quick = services.quick(extras.map(|e| e.printers()));
        let turns = c.sensors.as_ref().and_then(|s| s.rotation());
        let more = extras.map_or_else(Vec::new, |e| e.quick());
        c.session.more = turns.into_iter().chain(more).collect();
        c.session.brightness_menu = c.sensors.as_ref().and_then(|s| s.brightness());
        c.session.orientation_lock = c.sensors.as_ref().and_then(|s| s.orientation_locked());
        let located = c.located.iter();
        let located = located.map(|icon| Status::private(Place::Location, icon, "Location in use"));
        let night = c.session.toggles.night_light == Some(true);
        let night = night
            .then(|| Status::new(Place::NightLight, "night-light-symbolic", tr("Night Light")));
        let recording = c.sharing.recording(c.session.recording.is_some()).then(|| {
            let label = "Screen is being recorded";
            Status::private(Place::Recording, "media-record-symbolic", label)
        });
        let status = services.status().into_iter();
        let status = status.chain(extras.into_iter().flat_map(|e| e.status()));
        let probing = c.probing.get().into_iter();
        let probing = probing.map(|i| Status::new(Place::Thunderbolt, i, "Thunderbolt"));
        let status = status.chain(located).chain(probing).chain(night);
        let status = status.chain(recording);
        let status = status.chain(c.extensions.iter().flat_map(|e| e.status()));
        c.session.status = indicators::arranged(status);
        c.session.strip_choices = extras.map(|e| e.strip_choices()).unwrap_or_default();
        c.session.volume = services.volume();
        c.session.outputs = services.outputs();
        c.session.microphone = services.microphone();
        c.session.inputs = services.inputs();
        let own = c.light.as_ref().and_then(|l| l.level());
        c.session.brightness = own.map(brightness_level).or(services.brightness());
    }
    if let Some(thunderbolt) = &c.thunderbolt {
        thunderbolt.sync_lock(locked(c));
    }
    if let (Some(light), Some(control)) = (&c.light, &c.control) {
        light.follow(control.native_outputs());
        light.set_locked(c.session.locked);
    }
    if c.session.locked {
        c.session.shot.open = None;
        c.asked.take().finish(None);
        if let Some(done) = c.picking.take() {
            done(None);
        }
    }
    if c.session.locked {
        let gone = c.pads.close();
        tell_pads(c, gone);
    }
    c.session.pad = c.pads.shown();
    c.session.monitors = c.monitors.as_ref().and_then(|m| m.choice());
    if c.session.locked {
        c.parts.iter().for_each(|p| p.end());
    }
    c.session.parts = c.parts.as_ref().and_then(|p| p.choice());
    c.session.devices = c.devices.as_ref().and_then(|d| d.asked());
    c.session.shared = c.sharing.shown();
    let in_bar = boolean(&c.interface, "show-battery-percentage") == Some(true);
    if let Some(b) = &mut c.session.battery {
        b.in_bar = in_bar;
        b.gauge = crate::gauge::wanted();
    }
    read_messages(core, c);
    if std::mem::take(&mut c.displays_changed)
        && let Some(displays) = &c.date_displays
    {
        c.session.displays = displays.read();
    }
    c.session.on_banner &= c.session.banner.is_some();
    crate::a11y::read(&mut c.session);
    c.session.click = crate::click_type::chosen_in_the_bar().then_some(c.next_click);
    show_dialogs(c);
    // After the dialogs, for it has to know when one asks for a password.
    if let Some(input) = c.input.clone() {
        c.session.input = input.follow(&c.session, c.control.as_mut());
    }
    if let Some(control) = c.control.as_mut() {
        crate::a11y::publish_reader(control);
    }
    if let Some(blur) = &mut c.blur {
        let saving = c.services.as_ref().is_some_and(|s| s.power_saver());
        blur.power_saver(saving);
        c.session.glass = blur.glass(c.session.overview);
        c.session.bare = blur.bare();
        c.control.iter_mut().for_each(|c| blur.send(c));
    }
    if let Some(tap) = &mut c.super_tap {
        c.control.iter_mut().for_each(|c| tap.send(c));
    }
    if c.session.locked {
        c.clipboard.lock();
        c.permits.dismiss();
        c.launcher.removal.dismiss();
    }
    if let Some(extras) = &c.extras {
        extras.cloud.set_locked(c.session.locked);
    }
    if let Some(strip) = &c.strip {
        strip.read(c.control.as_ref(), &mut c.session);
    }
    if let Some(tour) = &c.layout_tour {
        c.session.layout_tour = tour.card(|| shortcuts_overlay::entries(&c.listed.read()));
        c.session.practice = tour.windows();
        c.session.tours = true;
    }
    c.session.welcome = c.greeter.as_ref().and_then(|g| g.view());
    c.clipboard.follow(c.control.as_mut());
    c.session.clipboard = c.clipboard.view.clone();
    follow_switcher(core, c);
    tell_icons(c);
    tell_activities(c);
    show_dialogs(c);
    let redraw = match &c.drawn {
        Some(drawn) => c.session.redraw(drawn),
        None => Redraw::All,
    };
    if redraw != Redraw::Nothing {
        let shown = Arc::new(c.session.clone());
        c.drawn = Some(shown.clone());
        (c.sink)(shown, redraw);
    }
}

/// Has the tour go on with what happened. It may send something to the compositor.
fn follow_tour(core: &Shared) {
    let Some(tour) = core.borrow().layout_tour.clone() else {
        return;
    };
    let (desktop, locked, welcoming) = {
        let c = core.borrow();
        let apps = c.session.overview && c.session.app_grid && !c.session.searching;
        let control = c.control.as_ref().filter(|c| !c.needs_snapshot());
        let desktop = control.map(|c| layout_guide::desktop(c.model(), apps));
        let welcome = c.greeter.as_ref().and_then(|g| g.view());
        let modal = welcome.is_some_and(|w| w.modal);
        (desktop, c.session.locked, modal)
    };
    tour.follow(desktop, locked, welcoming);
    let greeter = core.borrow().greeter.clone();
    if let Some(greeter) = greeter.filter(|_| !tour.running()) {
        greeter.tour_over();
    }
    let key = tour.needs_window_key();
    if std::mem::replace(&mut core.borrow_mut().window_key, key) != key {
        set_keys(core);
    }
}

/// Focuses a workspace or a window for the tour.
fn focus_for_tour(core: &Shared, request: Request) -> Option<u64> {
    let mut core = core.try_borrow_mut().ok()?;
    let control = core.control.as_mut()?;
    match request {
        Request::Focus(workspace) => control.focus_workspace(workspace).ok(),
        Request::Activate(window) => control.activate_window(window).ok(),
        _ => None,
    }
}

/// Whether the session is locked, also before the surfaces have heard of it.
fn locked_now(c: &Core) -> bool {
    c.session.locked || c.control.as_ref().is_some_and(ControlClient::locked)
}

/// Whether the session is locked, once the compositor has said so.
fn locked(c: &Core) -> Option<bool> {
    let control = c.control.as_ref().filter(|c| !c.needs_snapshot());
    control.map(|c| c.locked())
}

/// It asks nothing unless the session is known to be unlocked.
fn follow_share_prompt(core: &Shared) {
    let (locked, sharer) = {
        let c = core.borrow();
        let outputs = c.control.iter().flat_map(|c| c.outputs());
        let sizes = outputs.map(|o| (o.width as f32, o.height as f32));
        c.share.follow(sizes, &c.session.fonts);
        (locked(&c), c.sharer.clone())
    };
    if let Some(sharer) = sharer {
        sharer.sync_lock(locked);
    }
}

/// What the administrator allows now, in the menus and in a dialog that is open.
fn follow_lockdown(c: &mut Core) {
    c.session.never_locks = boolean(&c.lockdown, "disable-lock-screen") == Some(true);
    let kept = boolean(&c.lockdown, "disable-log-out") == Some(true);
    let power = c.power.iter().copied();
    c.session.power = power
        .filter(|a| end_session::action_allowed(*a, !kept))
        .collect();
    c.session.switch_user = c.switch_user.offered(may_switch_user(c), c.session.locked);
    let denied = |(w, _): &mut (Wanted, u32)| !end_session::action_allowed(w.content.action, !kept);
    if let Some((wanted, _)) = c.ending.take_if(denied) {
        c.end_session
            .iter()
            .for_each(|e| e.answer(&wanted, Choice::No));
    }
}

/// Whether the lock screen has its button for another user now.
fn may_switch_other(c: &Core) -> bool {
    let up = c.auth.view().prompt;
    c.switch_user.beside_the_question(may_switch_user(c), up)
}

/// Shows the login screen and puts the question away. The session stays locked.
fn other_user(core: &Shared) {
    if !may_switch_other(&core.borrow()) {
        eprintln!("runa-tuna: switch user is not available");
        return;
    }
    switch_user::go();
    authenticate(core, |auth, control| {
        auth.execute(control, Cmd::ClosePrompt)
    });
}

fn may_switch_user(c: &Core) -> bool {
    boolean(&c.lockdown, "disable-user-switching") != Some(true)
}

/// Locks, and then shows the login screen. Where nothing may lock it switches at once, as GNOME does.
fn switch_user(core: &Shared, c: &mut Core) {
    // The menu may be older than what is allowed now.
    let locked = c.control.as_ref().is_some_and(ControlClient::locked);
    if !c.switch_user.offered(may_switch_user(c), locked) {
        eprintln!("runa-tuna: switch user is not available");
        return;
    }
    if boolean(&c.lockdown, "disable-lock-screen") == Some(true) {
        eprintln!("runa-tuna: switch user: screen lock is locked down, not locking");
        switch_user::go();
        return;
    }
    match c.control.as_mut().map(ControlClient::lock) {
        Some(Ok(request)) => {
            c.switch_user.wait(request);
            let patience = switch_user::PATIENCE;
            rearm(core, &mut c.switch_user_timer, patience, |c| {
                c.switch_user_timer = None;
                c.switch_user.give_up("the session was not locked in time");
            });
        }
        Some(Err(e)) => eprintln!("runa-tuna: switch user: lock failed: {e}; not switching"),
        None => eprintln!("runa-tuna: switch user: no compositor to lock; not switching"),
    }
}

/// Lets other programs lock the session and hear that it is, as GNOME's settings daemon does.
fn start_screensaver(core: &Shared) {
    let lock = {
        let core = core.clone();
        move || {
            let c = &mut *core.borrow_mut();
            if boolean(&c.lockdown, "disable-lock-screen") == Some(true) {
                eprintln!("runa-tuna: lock refused by administrator policy");
                return Err("lock screen disabled by administrator");
            }
            let control = c.control.as_mut().ok_or("compositor unavailable")?;
            let asked = control.lock().map(drop);
            asked.map_err(|_| "compositor refused the lock request")
        }
    };
    let active = {
        let core = core.clone();
        move || {
            core.borrow()
                .control
                .as_ref()
                .is_some_and(ControlClient::lock_screen_shown)
        }
    };
    let served = screensaver::start(Rc::new(lock), Rc::new(active));
    core.borrow_mut().screensaver = Some(served);
}

fn focused_window(windows: &[Window]) -> Option<u64> {
    windows.iter().find(|w| w.focused).map(|w| w.id)
}

/// Puts the docks and the overview dash on the monitors that are there.
fn place_docks(dock: &mut Dock, session: &mut Session, outputs: &[OutputInfo], screens: &[Screen]) {
    dock.place(outputs, screens, session.screen);
    session.follow_primary(outputs, screens);
}

/// Has the dock come or go.
fn follow_dock(core: &Shared, c: &mut Core) {
    if let Some(timer) = c.dock_timer.take() {
        timer.remove();
    }
    let outputs = c.control.as_ref().map_or(&[][..], |c| c.outputs());
    place_docks(&mut c.dock, &mut c.session, outputs, &c.screens);
    follow_previews(c);
    let focused = focused_window(&c.session.windows);
    c.dock
        .keep_keys(focused, c.session.overview || c.session.locked);
    let held = c.session.launcher.anchor().map(|at| &at.on);
    let wait = c.dock.follow(Instant::now(), c.session.overview, held);
    if let Some(wait) = wait {
        rearm(core, &mut c.dock_timer, wait, |c| c.dock_timer = None);
    }
    c.session.dock = c.dock.view();
    if let Some(control) = c.control.as_mut()
        && let Some(pressure) = c.dock.pressure(control.connection_generation())
    {
        let _ = control.set_dock_pressure(pressure);
    }
}

/// Keeps the open window previews to the windows there are. They go with the last of those, for the
/// lock screen, for Alt+Tab, whose windows the compositor draws in their place, and as the overview
/// opens or closes.
fn follow_previews(c: &mut Core) {
    let s = &mut c.session;
    let Some(open) = &mut s.launcher.previews else {
        return;
    };
    open.windows = dock_previews::windows(&open.app, &s.windows);
    let stale = open.windows.is_empty()
        || s.locked
        || s.switcher.is_some()
        || s.overview != open.overview
        || !c.dock.has(&open.at.on);
    if stale {
        s.launcher.previews = None;
    }
}

/// Says where Activities is: the compositor acts on what is pressed there.
fn tell_activities(c: &mut Core) {
    let Some(control) = c.control.as_mut() else {
        return;
    };
    let at = c
        .activities
        .0
        .map(|at| (control.connection_generation(), at));
    if let Some((_, (start, width))) = at.filter(|_| at != c.activities.1)
        && control.set_activities_bounds(start, width).is_ok()
    {
        c.activities.1 = at;
    }
}

/// Says where windows go that are minimized.
fn tell_icons(c: &mut Core) {
    let Some(control) = c.control.as_mut() else {
        return;
    };
    if !c.session.overview && c.session.dock.is_none() {
        return;
    }
    let icons = crate::dash::icons(&c.session).into_iter();
    let icons = icons.take(MAX_WINDOW_ICON_GEOMETRIES).map(|(window, at)| {
        let [x, y, width, height] = at.map(|v| v.round() as i32);
        WindowIconGeometry {
            window,
            x,
            y,
            width,
            height,
        }
    });
    let icons = (control.connection_generation(), icons.collect());
    if icons != c.icons {
        let _ = control.set_window_icon_geometries(icons.1.clone());
        c.icons = icons;
    }
}

/// Opens the trash or a volume in the file manager.
fn open_place(uri: &str) {
    if let Err(e) = gio::AppInfo::launch_default_for_uri(uri, gio::AppLaunchContext::NONE) {
        eprintln!("runa-tuna: {uri} did not open: {e}");
    }
}

/// A setting of the dock has changed, or one of its places.
fn read_dock(core: &Shared) {
    {
        let c = &mut *core.borrow_mut();
        c.dock.read();
        let prefs = c.dock.prefs();
        c.dock
            .set_places(prefs.map_or_else(Vec::new, |p| dock::places(p, app_icon)));
        if prefs.is_some() && c.trash.is_none() {
            c.trash = dock::watch_places(dock_changed(core));
        }
    }
    refresh(core);
}

fn dock_changed(core: &Shared) -> impl Fn() + Clone + 'static {
    let core = Rc::downgrade(core);
    move || {
        if let Some(core) = core.upgrade() {
            glib::idle_add_local_once(move || read_dock(&core));
        }
    }
}

/// Has the compositor draw the windows of the switcher, now and as they move.
fn follow_switcher(core: &Shared, c: &mut Core) {
    if let Some(timer) = c.switch_timer.take() {
        timer.remove();
    }
    let now = Instant::now();
    if let Some(wait) = c.switching.follow(&mut c.session, now) {
        rearm(core, &mut c.switch_timer, wait, |c| c.switch_timer = None);
    }
    let Some(control) = c.control.as_mut() else {
        return;
    };
    c.switching.send(control, now);
    if c.switch_moves || !c.switching.moves(now) {
        return;
    }
    c.switch_moves = true;
    // Only the compositor draws again for these.
    let core = core.clone();
    glib::timeout_add_local(Duration::from_millis(8), move || {
        let c = &mut *core.borrow_mut();
        let now = Instant::now();
        c.switch_moves = c.switching.moves(now);
        if let Some(control) = c.control.as_mut() {
            c.switching.send(control, now);
        }
        match c.switch_moves {
            true => glib::ControlFlow::Continue,
            false => glib::ControlFlow::Break,
        }
    });
}

/// The app `window` is shown as. The model says which by the sandbox it comes from too, which its
/// own name need not match: Claude Desktop's Flatpak calls its window `com.anthropic.Claude`.
fn dock_app<'a>(
    model: &ShellModel,
    window: u64,
    app_of: impl Fn(&str) -> Option<&'a str>,
) -> Option<String> {
    let name = model.window_app(window)?;
    Some(app_of(&name).map(str::to_owned).unwrap_or(name))
}

fn read_control(control: &ControlClient, launcher: &Launcher, session: &mut Session) {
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
            app: dock_app(model, w.id, |name| launcher.app_of(name, &ids)),
            focused: w.active,
        })
        .collect();
    session.workspaces = model.workspaces().to_vec();
    session.active_workspace = model.active_workspace();
    session.overview = model.is_overview_open();
    let (previews, hovered) = control.overview_previews();
    session.previews = previews.to_vec();
    session.hovered = hovered;
    session.glide = control.overview_preview_glide();
    session.faded = control.overview_preview_opacities().to_vec();
    session.switcher = Switcher::of(control);
    let outputs = control.outputs();
    if let Some(o) = outputs.iter().find(|o| o.primary).or(outputs.first()) {
        session.screen = (o.width as f32, o.height as f32);
    }
}

/// Says that something was done, and offers to undo it.
fn tell_undoable(center: &Mutex<NotificationCenter>, text: &str) -> u64 {
    let undo = NotificationAction {
        id: launcher::UNDO.into(),
        label: tr("Undo"),
    };
    let mut center = center.lock().unwrap_or_else(|e| e.into_inner());
    let id = center.notify(&tr("System"), text, "", vec![undo], Urgency::Normal, None);
    center.set_source(id, "emblem-system-symbolic", "");
    id
}

/// Loads what the message list shows: pictures, media players and the settings of apps.
fn start_messages(core: &Shared, to_open: async_channel::Receiver<String>) {
    let changed = {
        let core = core.clone();
        // Some of these come while the core is being changed.
        move || {
            let core = core.clone();
            glib::idle_add_local_once(move || refresh_messages(&core));
        }
    };
    let mpris = Mpris::start();
    mpris.connect_changed(changed.clone());
    let live = core.borrow().launcher.apps.clone();
    let displays = Sources::new(&live, {
        let core = core.clone();
        // Some of these come while the core is being changed.
        move || {
            let core = core.clone();
            glib::idle_add_local_once(move || {
                core.borrow_mut().displays_changed = true;
                refresh(&core);
            });
        }
    });
    {
        let c = &mut *core.borrow_mut();
        c.pictures = Pictures::new(changed);
        c.mpris = Some(mpris);
        c.date_displays = Some(displays);
    }
    // Another program may have had the notifications' name when this one started.
    {
        let core = core.clone();
        glib::timeout_add_seconds_local(2, move || {
            let bus = &mut core.borrow_mut().bus;
            match bus.connected() || bus.ensure() {
                true => glib::ControlFlow::Break,
                false => glib::ControlFlow::Continue,
            }
        });
    }
    let core = core.clone();
    glib::spawn_future_local(async move {
        while let Ok(id) = to_open.recv().await {
            open_app(&mut core.borrow_mut(), &id, true);
            refresh(&core);
        }
    });
}

fn refresh_messages(core: &Shared) {
    core.borrow_mut().messages_changed = true;
    refresh(core);
}

/// Reads the notifications and the media players again, and shows and times the banner.
fn read_messages(core: &Shared, c: &mut Core) {
    let locked = c.session.locked;
    let shown = c.session.banner.as_ref().map(|b| b.id);
    let blocked = locked || c.list_open;
    let now = (locked, c.list_open);
    let before = std::mem::replace(&mut c.banner_blocked, now);
    c.messages_changed |= before != now;
    if !std::mem::take(&mut c.messages_changed) {
        return;
    }
    let policy = {
        let core = core.clone();
        move || {
            // The shell's own writes signal while the notifications are being changed.
            let core = core.clone();
            glib::idle_add_local_once(move || {
                let center = core.borrow().center.clone();
                center
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .apply_policy();
                refresh_messages(&core);
            });
        }
    };
    messages::watch_policy(&c.center, &mut c.policies, policy);

    let center = c.center.clone();
    let mut center = center.lock().unwrap_or_else(|e| e.into_inner());
    if locked && let Some(id) = shown {
        // It was seen. What comes from now on waits until the session is unlocked.
        let _ = center.dismiss(id);
    }
    if c.list_open {
        // Everything is seen in the list, so no banner has to tell of it any more.
        let queued: Vec<u64> = center.banners().iter().map(|n| n.id).collect();
        queued.iter().for_each(|id| _ = center.dismiss(*id));
        let all: Vec<u64> = center.history().iter().map(|n| n.id).collect();
        center.acknowledge(&all);
    }
    let own = c.own.clone();
    let read = |n: &tuna_shell_host::notifications::Notification| {
        let id = n.id;
        messages::notice(n, &center, &c.pictures, |action| own.runs(id, action))
    };
    let next = messages::next_banner(&center, shown).filter(|_| !blocked);
    let again = next.is_some_and(|n| Some(n.id) != shown || !n.acknowledged());
    let stays = next.is_some_and(|n| n.urgency == Urgency::Critical);
    c.session.banner = next.map(read);
    c.session.notices = center.history().iter().rev().map(read).collect();
    if let Some(mpris) = &c.mpris {
        c.session.players = messages::players(mpris, &c.pictures);
    }
    read_lock_notices(c, &center, before.0);
    c.pictures.sweep();

    let banner = c.session.banner.as_ref().map(|b| b.id);
    if banner.is_none() || again {
        c.banners += 1;
        c.banner_kept &= banner == shown && banner.is_some();
        if let Some(timer) = c.banner_timer.take() {
            timer.remove();
        }
    }
    if let Some(id) = banner.filter(|_| again) {
        if let Some(sound) = center.banner_sound(id) {
            crate::sound_feedback::notification(&sound);
        }
        center.acknowledge(&[id]);
        c.session
            .banner
            .iter()
            .for_each(crate::a11y::read_aloud_banner);
        // GNOME leaves critical banners up until they are dealt with.
        if !stays {
            time_banner(core, c.banners);
        }
    }
}

/// Reads what the lock screen may show, and has something new there light a dark screen.
fn read_lock_notices(c: &mut Core, center: &NotificationCenter, was_locked: bool) {
    let lock = &mut c.session.lock;
    if !c.session.locked {
        c.lock_fills = Default::default();
        return;
    }
    let notices = lock_notices::read(center, &c.pictures, &mut c.lock_fills);
    let wakes = was_locked && lock_notices::wakes(&lock.notices, &notices);
    lock.notices = notices;
    if let Some(mpris) = &c.mpris {
        lock.players = lock_notices::players(mpris, &c.pictures);
    }
    if wakes
        && boolean(&c.notifications, "show-banners") != Some(false)
        && let Some(control) = c.control.as_mut()
        && control.wake_up_screen().is_ok()
    {
        // GNOME's settings daemon has to know too.
        c.screensaver.iter().for_each(|s| s.wake_up_screen());
    }
}

/// Lets the banner go after a while, once somebody is there to see it.
fn time_banner(core: &Shared, banner: u64) {
    let core = core.clone();
    glib::spawn_future_local(async move {
        let bus = core.borrow().session_bus.clone();
        let time = match bus {
            Some(bus) => messages::someone_there(&bus).await,
            None => messages::BANNER_TIME,
        };
        let c = &mut *core.borrow_mut();
        if c.banners == banner && !c.banner_kept && c.banner_timer.is_none() {
            c.banner_timer = Some(end_banner(&core, time));
        }
    });
}

fn end_banner(core: &Shared, after: Duration) -> glib::SourceId {
    let core = core.clone();
    glib::timeout_add_local_once(after, move || {
        let c = &mut *core.borrow_mut();
        c.banner_timer = None;
        if let Some(banner) = &c.session.banner {
            let _ = c.bus.dismiss_banner(banner.id as u32, EXPIRED);
        }
        let core = core.clone();
        glib::idle_add_local_once(move || refresh_messages(&core));
    })
}

/// Keeps the banner, or lets it go after a while.
fn keep_banner(core: &Shared, c: &mut Core, then: Option<Duration>) {
    if let Some(timer) = c.banner_timer.take() {
        timer.remove();
    }
    c.banner_kept = then.is_none();
    let id = c.session.banner.as_ref().map(|b| b.id);
    let center = c.center.lock().unwrap_or_else(|e| e.into_inner());
    let all = center.banners();
    let critical = all
        .iter()
        .any(|n| Some(n.id) == id && n.urgency == Urgency::Critical);
    if let Some(time) = then.filter(|_| !critical) {
        c.banner_timer = Some(end_banner(core, time));
    }
}

/// Changes the user's toggles as they are stored now.
fn read_dates(calendar: Option<&gio::Settings>) -> Dates {
    const KEY: &str = "week-start-day";
    let start = calendar.filter(|s| has(s, KEY)).map(|s| s.string(KEY));
    let numbered = calendar
        .filter(|s| has(s, "show-weekdate"))
        .is_some_and(|s| s.boolean("show-weekdate"));
    Dates::of_locale(&start.unwrap_or_default(), numbered)
}

fn clock_settings(s: &gio::Settings) -> ClockSettings {
    ClockSettings {
        twelve_hour: s.string("clock-format") == "12h",
        weekday: s.boolean("clock-show-weekday"),
        date: s.boolean("clock-show-date"),
        seconds: s.boolean("clock-show-seconds"),
    }
}

/// Starts what belongs to the desktop rather than to a system service.
fn start_extras(core: &Shared) {
    let changed = {
        let core = core.clone();
        move || {
            let core = core.clone();
            glib::idle_add_local_once(move || refresh(&core));
        }
    };
    let notify = {
        let core = core.clone();
        move |icon: &str, label: &str| {
            let osd = Osd {
                icon: icon.into(),
                spoken: label.into(),
                label: label.into(),
                level: None,
                limit: 1.0,
                monitor: None,
            };
            let core = core.clone();
            glib::idle_add_local_once(move || {
                show_osd(&core, &mut core.borrow_mut(), osd);
                refresh(&core);
            });
        }
    };
    let light = Light::start(changed.clone());
    let sensors = Sensors::start(changed.clone());
    let devices = Devices::start(changed.clone());
    let choose = {
        let core = core.clone();
        move |config| {
            if let Some(control) = core.borrow_mut().control.as_mut() {
                let _ = control.switch_monitor(config);
            }
        }
    };
    let monitors = Monitors::new(choose, changed.clone());
    let parts = {
        let core = core.clone();
        Parts::new(move |part| go_to(&core, part), changed.clone())
    };
    let strip = strip::Follow::start(changed.clone());
    let focus = {
        let core = core.clone();
        move |request| focus_for_tour(&core, request)
    };
    let tour = Tour::start(focus, changed.clone());
    let extras = Extras::start(changed, notify, core.borrow().own.clone());
    let c = &mut *core.borrow_mut();
    c.strip = Some(strip);
    c.layout_tour = tour;
    c.extras = Some(extras);
    c.light = Some(light);
    c.sensors = Some(sensors);
    c.devices = Some(devices);
    c.monitors = Some(monitors);
    c.parts = Some(parts);
}

/// Starts what the shell tells the user of by itself.
fn start_own_notices(core: &Shared) {
    let notify = core.borrow().own.clone();
    let activate = {
        let core = core.clone();
        move |window| {
            {
                let c = &mut *core.borrow_mut();
                if let Some(control) = c.control.as_mut() {
                    let _ = control.activate_window(window);
                }
                leave_overview(c);
            }
            follow(&core);
        }
    };
    let attention = WindowAttention::new(notify.clone(), Rc::new(activate));
    let media = {
        let prompts = core.borrow().prompts.clone();
        let board = prompts.map(|p| p.board().clone());
        board.and_then(|board| {
            let operation =
                move |volume: &_, dialog| ShellMountOperation::new(&board, volume, dialog);
            RemovableMedia::start(operation, notify.clone())
        })
    };
    captive_portal::start(notify);
    let shell = core.borrow().shell.clone();
    if let Some(shell) = &shell {
        let core = core.clone();
        let tour = core.borrow().layout_tour.is_some();
        let window_core = core.clone();
        let setup_window = move || {
            window_core.try_borrow().is_ok_and(|c| {
                c.control.as_ref().is_some_and(|control| {
                    let windows = control.model().windows().iter();
                    welcome_rules::setup_window(windows.map(|w| w.app_id.as_deref()))
                })
            })
        };
        let setup_core = core.clone();
        let close_overview = move || {
            let Ok(mut c) = setup_core.try_borrow_mut() else {
                return false;
            };
            let Some(control) = c.control.as_mut() else {
                return true;
            };
            if control.needs_snapshot() {
                return false;
            }
            !control.model().is_overview_open() || control.toggle_overview().is_ok()
        };
        Greeter::start(shell, tour, setup_window, close_overview, move |greeter| {
            core.borrow_mut().greeter = Some(greeter);
            refresh(&core);
        });
    }
    let c = &mut *core.borrow_mut();
    c.attention = Some(attention);
    c.media = media;
}

/// Tells of windows that ask for attention, once their apps are known, and of drives while the
/// session isn't locked.
fn follow_own_notices(core: &Shared) {
    let c = core.borrow();
    if let Some(media) = &c.media {
        // Without a compositor there is nobody to say that the session isn't locked.
        media.sync_lock(c.control.is_some().then_some(c.session.locked));
    }
    if let Some(attention) = c.attention.as_ref().filter(|_| !c.entries.is_empty()) {
        let source = |app: Option<&str>| attention::source(&c.entries, app);
        attention.sync(&attention::windows(&c.session), &source);
    }
}

/// Gets ready to record the screen, for the screenshot tool only.
fn start_recording(core: &Shared) {
    let notify = {
        let core = core.clone();
        move |title: &str, body: &str| {
            let (title, body) = (tr(title), body.to_owned());
            let core = core.clone();
            glib::idle_add_local_once(move || {
                {
                    let c = core.borrow();
                    let mut center = c.center.lock().unwrap_or_else(|e| e.into_inner());
                    let id = center.notify(
                        &tr_or("Screen Capture", "Screenshot"),
                        &title,
                        &body,
                        Vec::new(),
                        Urgency::Normal,
                        None,
                    );
                    center.set_source(id, "screencast-recorded-symbolic", "");
                }
                refresh_messages(&core);
            });
        }
    };
    let changed = {
        let core = core.clone();
        // It can come from inside `refresh`.
        move || {
            let core = core.clone();
            glib::idle_add_local_once(move || refresh(&core));
        }
    };
    let finished = {
        let core = core.clone();
        move |path: PathBuf| copy_recording(&core, path)
    };
    let recording = Recording::new(Rc::new(notify), changed, finished);
    recording.serve();
    core.borrow_mut().recording = Some(Rc::new(recording));
}

/// Lets Thunderbolt devices in while the user is here, and says when one can't come in.
fn start_thunderbolt(core: &Shared) {
    let indicator = {
        let (weak, probing) = (Rc::downgrade(core), core.borrow().probing.clone());
        move |icon| {
            if probing.replace(icon) == icon {
                return;
            }
            // It can come from inside `refresh`.
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                if let Some(core) = weak.upgrade() {
                    refresh(&core);
                }
            });
        }
    };
    let notice = {
        let (core, center) = (core.clone(), core.borrow().center.clone());
        let actions = core.borrow().undo.clone();
        move |previous: Option<u64>, notice: &Notice| {
            let mut center = center.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(previous) = previous {
                center.remove(previous);
            }
            let open = NotificationAction {
                id: "default".into(),
                label: String::new(),
            };
            let title = tr(notice.title());
            let body = match notice {
                Notice::AuthError(why) => {
                    tr("Could not authorize the Thunderbolt device: %s").replacen("%s", why, 1)
                }
                _ => tr(&notice.body()),
            };
            let id = center.notify(
                &tr("System"),
                &title,
                &body,
                vec![open],
                Urgency::High,
                None,
            );
            center.set_source(id, thunderbolt::ICON, "");
            drop(center);
            actions.on(id, "default", Rc::new(thunderbolt::open_panel));
            let core = core.clone();
            glib::idle_add_local_once(move || refresh_messages(&core));
            Some(id)
        }
    };
    let thunderbolt = Thunderbolt::start(Show {
        indicator: Box::new(indicator),
        notice: Box::new(notice),
    });
    core.borrow_mut().thunderbolt = Some(thunderbolt);
}

/// An app says something else on its icon.
fn mark(core: &Shared, app: &str) {
    let marks = launcher_entries::current(app);
    {
        let all = &mut core.borrow_mut().session.marks;
        match marks == Default::default() {
            true => all.remove(app),
            false => all.insert(app.to_owned(), marks),
        };
    }
    refresh(core);
}

/// Tells the compositor what became of a tablet's pad.
fn tell_pads(c: &mut Core, told: impl IntoIterator<Item = pad_osd::Tell>) {
    let Some(control) = c.control.as_mut() else {
        return;
    };
    for tell in told {
        let sent = match tell {
            pad_osd::Tell::Closed(pad) => control.pad_osd_closed(pad),
            pad_osd::Tell::Request { pad, edition } => {
                control.request_pad_osd(PadOsdTarget::Pad(pad), edition)
            }
        };
        if let Err(e) = sent {
            eprintln!("runa-tuna: pad: {e}");
        }
    }
}

/// Lets Settings show what the buttons of a drawing tablet do.
fn start_pads(core: &Shared) {
    let asked = core.clone();
    let request = move |target, edition| {
        let id = {
            let c = &mut *asked.borrow_mut();
            c.control.as_mut()?.request_pad_osd(target, edition).ok()?
        };
        // The answer may be in the client's buffer, which the socket's watch would not see.
        let core = asked.clone();
        glib::idle_add_local_once(move || {
            pump(&core);
        });
        Some(id)
    };
    let calls = pad_osd_dbus::start(Rc::new(request));
    core.borrow_mut().pad_calls = Some(calls);
}

/// Counts the screen time and reminds of breaks.
#[cfg(not(test))]
fn start_screen_time(core: &Shared) {
    // What it last showed, to take nothing else away.
    let shown = Rc::new(RefCell::new(None));
    let countdown = {
        let (core, shown) = (core.clone(), shown.clone());
        move |osd: Osd| {
            eprintln!("runa-tuna: wellbeing: countdown {}", osd.label);
            *shown.borrow_mut() = Some(osd.clone());
            show_osd_for(&core, &mut core.borrow_mut(), osd, COUNTDOWN_TIMEOUT);
            refresh(&core);
        }
    };
    let countdown_ends = {
        let core = core.clone();
        move || {
            let shown = shown.borrow_mut().take();
            if shown.is_none() || core.borrow().session.osd != shown {
                return;
            }
            core.borrow_mut().session.osd = None;
            refresh(&core);
        }
    };
    let lock = {
        let core = core.clone();
        move || {
            if let Some(Err(e)) = core.borrow_mut().control.as_mut().map(ControlClient::lock) {
                eprintln!("runa-tuna: wellbeing: lock failed: {e}");
            }
        }
    };
    let effects = {
        let core = core.clone();
        move |gray, dark| {
            let c = &mut *core.borrow_mut();
            let Some(control) = c.control.as_mut() else {
                return false;
            };
            control
                .reconcile_wellbeing_effects(gray, dark)
                .unwrap_or_else(|e| {
                    eprintln!("runa-tuna: wellbeing: effects send failed: {e}");
                    false
                })
        }
    };
    let limit = {
        let core = core.clone();
        move |reached| {
            let c = &mut *core.borrow_mut();
            // The next tick tries again.
            let Some(control) = c.control.as_mut() else {
                return false;
            };
            control
                .reconcile_parental_lock(reached)
                .unwrap_or_else(|e| {
                    eprintln!("runa-tuna: wellbeing: parental lock send failed: {e}");
                    false
                })
        }
    };
    let shield = {
        let core = core.clone();
        move |reached| {
            if core.borrow().auth.limited() == reached {
                return;
            }
            if core.borrow_mut().auth.limit(reached) {
                authenticate(&core, Auth::start_over);
            }
            refresh(&core);
        }
    };
    let own = core.borrow().own.clone();
    let parent = screen_time::start(
        own,
        screen_time::Means {
            countdown: Box::new(countdown),
            countdown_ends: Box::new(countdown_ends),
            lock: Box::new(lock),
            effects: Box::new(effects),
            limit: Box::new(limit),
            shield: Box::new(shield),
        },
    );
    let c = &mut *core.borrow_mut();
    c.screen_time = Some(parent.shutdown);
    c.more_time = Some(parent.request_extension);
    c.limited = Some(parent.session_limits_enabled);
}

/// Has a tray for as long as the user wants one. Its name on the bus goes with it, so that no
/// program hides in a tray that isn't there.
fn follow_tray(core: &Shared) {
    let core = core.clone();
    tray_switch::follow(move |on| {
        // It can come from inside `execute`.
        let core = core.clone();
        glib::idle_add_local_once(move || {
            if core.borrow().tray.is_some() == on {
                return;
            }
            let shown = {
                let core = core.clone();
                move |items| {
                    let on = core.borrow().tray.is_some();
                    core.borrow_mut().tray_items = if on { items } else { Vec::new() };
                    refresh(&core);
                }
            };
            let tray = on.then(|| Tray::start(shown)).flatten();
            core.borrow_mut().tray = tray;
            core.borrow_mut().tray_items.clear();
            refresh(&core);
        });
    });
}

/// Starts the extensions the user has switched on.
fn start_extensions(core: &Shared) {
    let changed = {
        let core = core.clone();
        move || {
            let core = core.clone();
            glib::idle_add_local_once(move || refresh(&core));
        }
    };
    let show_apps = {
        let core = core.clone();
        move || {
            let core = core.clone();
            glib::idle_add_local_once(move || command(&core, Cmd::AppGrid(true)));
        }
    };
    let copies = {
        let core = core.clone();
        move |secret| {
            let core = core.clone();
            glib::idle_add_local_once(move || command(&core, Cmd::CopySecret(secret)));
        }
    };
    let own = core.borrow().own.clone();
    let extensions = Extensions::start(own, changed, show_apps, copies);
    core.borrow_mut().extensions = Some(extensions);
}

/// Reads what extensions show, and the tray without the programs they stand for.
fn read_extensions(c: &mut Core) {
    let Some(extensions) = c.extensions.clone() else {
        return c.session.tray.clone_from(&c.tray_items);
    };
    c.session.extensions = extensions.shown();
    c.session.tray = extensions.tray(&c.tray_items);
    let results = c.session.launcher.results.clone();
    c.session.launcher.results = extensions.with(results);
}

/// Changes what is known of who sees the screen, and comes back when its button may go.
fn share(core: &Shared, change: impl FnOnce(&mut Sharing, Instant) -> Option<Duration>) {
    let wait = change(&mut core.borrow_mut().sharing, Instant::now());
    if let Some(wait) = wait {
        let core = core.clone();
        glib::timeout_add_local_once(wait, move || {
            share(&core, Sharing::settle);
            refresh(&core);
        });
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
        {
            let c = &mut *core.borrow_mut();
            c.displays_changed |= c.list_open;
        }
        refresh(&core);
        tick_clock(&core);
    });
}

fn watch_settings(core: &Shared) {
    let all = {
        let c = core.borrow();
        [
            &c.interface,
            &c.color,
            &c.notifications,
            &c.shell,
            &c.lockdown,
            &c.tiles,
            &c.search,
            &c.restart,
        ]
        .map(Clone::clone)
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

/// Hex and its speech model are got ready as soon as dictation is on, so the
/// first key press records.
fn watch_dictation() {
    let Some(settings) = tuna_ibus::dictation::settings() else {
        return;
    };
    tuna_ibus::dictation::prepare();
    settings.connect_changed(Some(tuna_ibus::dictation::ENABLED_KEY), |_, _| {
        tuna_ibus::dictation::prepare();
    });
    // The signal comes only while the object lives, and only for a key read.
    let _ = settings.boolean(tuna_ibus::dictation::ENABLED_KEY);
    std::mem::forget(settings);
}

/// Reads the messages again when the settings for all notifications change.
fn watch_notices(core: &Shared) {
    let settings = core.borrow().notifications.clone();
    let core = core.clone();
    if let Some(settings) = settings {
        settings.connect_changed(None, move |_, _| {
            let core = core.clone();
            glib::idle_add_local_once(move || refresh_messages(&core));
        });
    }
}

/// Keyboard layout, pointers and touchpad follow GNOME's settings, which the
/// compositor hears about from its shell.
fn watch_input_settings(core: &Shared) {
    let all = Rc::new(crate::input_settings::Watched::new());
    let send = {
        let (core, all) = (core.clone(), all.clone());
        move || {
            if let Some(control) = core.borrow_mut().control.as_mut() {
                let _ = control.set_input_settings(all.read());
            }
            // The compositor knows the layouts now, by their places.
            let input = core.borrow().input.clone();
            input.iter().for_each(|i| i.sync());
        }
    };
    // Watched before they are read, so that no change is missed.
    for s in all.all() {
        let send = send.clone();
        s.connect_changed(None, move |_, _| {
            let send = send.clone();
            glib::idle_add_local_once(send);
        });
    }
    send();
}

/// The watch on the control socket: which watch is current, the generation
/// it follows, and whether a redial timer runs.
#[derive(Clone, Copy, Default)]
struct LinkWatch {
    epoch: u64,
    generation: Option<u64>,
    retrying: bool,
}

thread_local! {
    static LINK: Cell<LinkWatch> = const { Cell::new(LinkWatch { epoch: 0, generation: None, retrying: false }) };
}

#[derive(Debug, PartialEq)]
enum LinkStep {
    Steady,
    /// The link is closed: no fd to watch, redial on a timer.
    Retry,
    /// The link is a new connection: watch it.
    Rewatch,
}

fn link_step(watched: Option<u64>, now: Option<u64>, closed: bool) -> LinkStep {
    if closed {
        LinkStep::Retry
    } else if now.is_some() && now != watched {
        LinkStep::Rewatch
    } else {
        LinkStep::Steady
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
    let epoch = {
        let mut link = LINK.get();
        link.epoch += 1;
        link.generation = Some(generation);
        LINK.set(link);
        link.epoch
    };
    let source = core.clone();
    glib_unix::unix_fd_add_local(
        fd,
        glib::IOCondition::IN | glib::IOCondition::HUP,
        move |_, _| {
            // A newer watch, or a redial timer, owns the link now.
            if LINK.get().epoch != epoch {
                return glib::ControlFlow::Break;
            }
            pump(&source);
            if LINK.get().epoch == epoch {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        },
    );
    // What came with the first snapshot is in the buffer already.
    pump(core);
}

/// Handles what has arrived and then follows the link where it went: a
/// redial gets a new watch, a closed link a timer.
fn pump(core: &Shared) {
    let alive = drain(core);
    refresh(core);
    if !alive {
        // The compositor restarts its shell with a new socket.
        eprintln!("runa-tuna: the compositor closed the control socket");
        let ends = core.borrow().screen_time.clone();
        ends.iter().for_each(|end| end());
        std::process::exit(1);
    }
    let (now, closed) = {
        let c = core.borrow();
        let control = c.control.as_ref();
        (
            control.map(|c| c.connection_generation()),
            control.is_some_and(|c| c.is_closed()),
        )
    };
    let programs = core.borrow().programs.clone();
    for p in programs.iter() {
        // A closed link has no generation: its pending calls are void.
        p.control_changed(if closed { None } else { now });
        p.sync_compass_windows();
    }
    match link_step(LINK.get().generation, now, closed) {
        LinkStep::Steady => {}
        LinkStep::Retry => retry_link(core),
        LinkStep::Rewatch => {
            core.borrow_mut().session.resizing = None;
            share(core, |s, at| s.connected(now.unwrap_or(0), at));
            authenticate(core, Auth::reconnected);
            watch_control(core);
        }
    }
}

/// Redials a closed link on `REDIAL_INTERVAL` until it is open again. The
/// dead fd is not watched: the watch on it ends.
fn retry_link(core: &Shared) {
    let mut link = LINK.get();
    link.epoch += 1;
    let running = std::mem::replace(&mut link.retrying, true);
    LINK.set(link);
    if running {
        return;
    }
    let core = core.clone();
    glib::timeout_add_local(REDIAL_INTERVAL, move || {
        pump(&core);
        let closed = core
            .borrow()
            .control
            .as_ref()
            .is_some_and(|c| c.is_closed());
        if closed {
            return glib::ControlFlow::Continue;
        }
        let mut link = LINK.get();
        link.retrying = false;
        LINK.set(link);
        glib::ControlFlow::Break
    });
}

/// Whether an error that is not a wait ends the session. A link that is
/// closed because a frame did not decode stays: the compositor is there
/// and the redial is retried. Without a socket to redial, or after a
/// hang-up, the compositor restarts the shell.
fn link_lost(e: &ControlError, closed: bool, desynchronised: bool) -> bool {
    !desynchronised && (closed || matches!(e, ControlError::Decode(_)))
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
                    if link_lost(&e, control.is_closed(), control.is_desynchronised()) {
                        return false;
                    }
                    if control.is_desynchronised() {
                        // The redial is retried on the timer.
                        return true;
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
        Handled::Snapshot { .. } => authenticate(core, Auth::resume),
        Handled::AuthEvent {
            request,
            service,
            event,
        } => authenticate(core, |auth, control| {
            auth.event(control, request, service, &event)
        }),
        Handled::CommandResult { id, status } => {
            let applied = status == CommandStatus::Applied;
            authenticate(core, |auth, control| auth.result(control, id, applied));
            core.borrow_mut().switch_user.answered(id, applied);
            let programs = core.borrow().programs.clone();
            programs.iter().for_each(|p| p.command_result(id, applied));
            let pads = core.borrow().pad_calls.clone();
            pads.iter().for_each(|p| p.command_result(id, applied));
            let tour = core.borrow().layout_tour.clone();
            tour.iter().for_each(|t| t.result(id, applied));
        }
        Handled::Environment { .. } => {
            if let Some(control) = &core.borrow().control {
                apps::set_launch_environment(control.environment().to_vec());
            }
        }
        Handled::Overview { open: false } => {
            let c = &mut *core.borrow_mut();
            c.session.launcher.menu = None;
            c.session.swipe.overview = None;
            set_app_grid(c, false);
        }
        Handled::DockOverlap {
            output,
            any,
            focused_app,
            maximized,
            fullscreen,
        } => {
            let overlap = Overlap {
                any,
                focused_app,
                maximized,
                fullscreen,
            };
            core.borrow_mut().dock.overlaps(output, overlap);
        }
        Handled::ClipboardHistory { current, items } => {
            let c = &mut *core.borrow_mut();
            if c.clipboard.update(current, items, c.session.look.still) {
                rearm(core, &mut c.clipboard.flash_timer, clipboard::FLASH, |c| {
                    c.clipboard.flash_timer = None;
                    c.clipboard.view.lit = false;
                });
            }
        }
        Handled::ClipboardRevealed { id, text } => core.borrow_mut().clipboard.reveal(id, text),
        Handled::ClipboardConsent(request) => core.borrow_mut().permits.clipboard(request),
        Handled::WindowNearPanel(near) => {
            core.borrow().blur.iter().for_each(|b| b.near(near));
        }
        Handled::DockPressure { output } => {
            core.borrow_mut().dock.pushed(&output);
        }
        Handled::ShowOsd {
            connector,
            icon,
            label,
        } => {
            let osd = Osd {
                icon,
                spoken: label.clone(),
                label,
                level: None,
                limit: 1.0,
                monitor: connector,
            };
            show_osd(core, &mut core.borrow_mut(), osd);
        }
        Handled::WorkspaceProgress {
            position,
            duration_us,
        } => {
            let at = position as f32 / WORKSPACE_PROGRESS_SCALE as f32;
            let seconds = duration_us as f32 / 1e6;
            core.borrow_mut().session.swipe.workspace = Some((at, seconds));
        }
        Handled::OverviewSwipe { state, settle_us } => {
            let c = &mut *core.borrow_mut();
            let at = state as f32 / OVERVIEW_STATE_SCALE as f32;
            let settle = settle_us.map(|us| us as f32 / 1e6);
            c.session.swipe.overview = Some((at, settle));
            if settle.is_some() && c.session.overview && !c.session.searching {
                set_app_grid(c, at >= 2.0);
            }
            c.swipe_timer.take().into_iter().for_each(|t| t.remove());
            // Nothing says that an overview which didn't open is gone again.
            if let Some(settle) = settle.filter(|_| at <= 0.0) {
                let gone = Duration::from_secs_f32(settle.max(0.0));
                rearm(core, &mut c.swipe_timer, gone, |c| {
                    c.swipe_timer = None;
                    c.session.swipe.overview = None;
                });
            }
        }
        Handled::OverviewWindowDrag(dragging) => {
            core.borrow_mut().session.dragging = dragging;
        }
        Handled::WorkspacePopup { index, count } => {
            show_workspace(core, &mut core.borrow_mut(), index, count);
        }
        Handled::ShowPadOsd(info) => {
            let c = &mut *core.borrow_mut();
            let told = c.pads.show(*info, locked(c) != Some(false));
            tell_pads(c, told);
        }
        Handled::PadOsdLabels { pad, labels } => core.borrow().pads.labels(pad, labels),
        Handled::PadOsdInput { pad, event } => {
            let c = &mut *core.borrow_mut();
            let told = c.pads.input(pad, event);
            tell_pads(c, told);
        }
        Handled::ClosePadOsd { pad } => {
            let c = &mut *core.borrow_mut();
            let told = c.pads.close_pad(pad);
            tell_pads(c, told);
        }
        Handled::ConfirmDisplayChange(seconds) => confirm_displays(core, seconds),
        Handled::ShowCloseDialog(request) => {
            let c = &mut *core.borrow_mut();
            // It comes again when the window moves.
            match c.stuck.iter_mut().find(|r| r.window == request.window) {
                Some(shown) => *shown = request,
                None => c.stuck.push(request),
            }
        }
        Handled::ShortcutConsent(request) => {
            let (prompts, locked) = {
                let c = core.borrow();
                let locked = c.control.as_ref().is_some_and(|c| c.locked());
                (c.prompts.clone(), locked)
            };
            if let Some(prompts) = prompts.filter(|_| !locked) {
                prompts.shortcuts(request);
            }
        }
        Handled::HideCloseDialog(window) => {
            core.borrow_mut().stuck.retain(|r| r.window != window);
        }
        Handled::WindowMenu(request) => {
            core.borrow_mut().session.window_menu = Some(window_menu(&request));
        }
        Handled::BackgroundMenu(request) => {
            let c = &mut *core.borrow_mut();
            if locked(c) == Some(false) {
                let outputs = c.control.as_ref().map_or(&[][..], |c| c.outputs());
                c.session.window_menu = Some(wallpaper_menu(&request, outputs));
            }
        }
        Handled::ResizePopup(popup) => core.borrow_mut().session.resizing = popup,
        Handled::MonitorSwitch {
            can_switch,
            has_builtin,
            current,
        } => {
            let monitors = core.borrow().monitors.clone();
            monitors
                .iter()
                .for_each(|m| m.follow(can_switch, has_builtin, current));
        }
        Handled::StripView(view) => core.borrow().strip.iter().for_each(|s| s.view(view)),
        Handled::StripMinimap(map) => {
            core.borrow().strip.iter().for_each(|s| s.map(map.clone()));
        }
        Handled::Feature { name, body } => {
            if name == SuperTapLauncher::NAME && !core.borrow().session.locked {
                crate::super_tap::launch();
            }
            if name == ShellAction::NAME
                && let Ok(action) = tuna_shell_control::features::decode::<ShellAction>(&body)
            {
                press(core, crate::shortcuts::does_shell_action(action));
            }
            let news = core.borrow_mut().auth.passkey(&name, &body);
            if news && core.borrow().auth.view().prompt {
                authenticate(core, Auth::refresh);
            }
            let tour = core.borrow().layout_tour.clone();
            if let (Some(tour), Some(event)) = (tour, layout_tour::event(&name, &body)) {
                tour.did(event);
            }
        }
        Handled::RemoteAccess(handles) => share(core, |s, now| s.update(&handles, now)),
        Handled::Accelerator { action, time, mode } => {
            // One of the shell's own comes back as a call of `press`.
            let programs = core.borrow().programs.clone();
            programs
                .iter()
                .for_each(|p| p.accelerator_activated(action, time, mode));
        }
        Handled::AcceleratorDeactivated { action, time, mode } => {
            let programs = core.borrow().programs.clone();
            programs
                .iter()
                .for_each(|p| p.accelerator_deactivated(action, time, mode));
        }
        Handled::KeyboardAidToggled { aid, enabled } => {
            let switched = (aid, enabled);
            crate::keyboard_aids::save(switched, enabled);
            core.borrow_mut().aid = Some(switched);
        }
        Handled::ScreenReader(state) => {
            let c = &mut *core.borrow_mut();
            c.reader_notice.follow(state, &c.own);
        }
        Handled::SeatTouchMode(on) => core.borrow_mut().touch = on,
        Handled::DwellClickType(click) => core.borrow_mut().next_click = click,
        Handled::PointerTimeout {
            duration_ms,
            clicked,
            x,
            y,
            ..
        } => {
            let wait = &mut core.borrow_mut().session.wait;
            crate::pie::follow(wait, duration_ms, clicked, (x, y));
        }
        Handled::WindowAttention {
            window,
            demands_attention,
            urgent,
        } => {
            let asks = demands_attention || urgent;
            core.borrow_mut().dock.attention(window, asks);
            if let Some(attention) = &core.borrow().attention {
                attention.update(window, demands_attention, urgent);
            }
        }
        message => {
            let input = core.borrow().input.clone();
            if let Some(input) = input {
                input.handle(message);
            }
        }
    }
}

/// Gives the keyboard to a part of the shell, once the popup has let go of it.
fn go_to(core: &Shared, part: Part) {
    let c = &mut *core.borrow_mut();
    let s = &mut c.session;
    c.dock.leave();
    if part == Part::TopBar {
        s.focus_bar = s.focus_bar.wrapping_add(1);
        return;
    }
    s.leave_bar = s.leave_bar.wrapping_add(1);
    let place = match part {
        Part::Windows | Part::TopBar => {
            // The focused window keeps the keyboard, and with none the last one here gets it.
            if let Some(control) = &mut c.control
                && let Some(id) = control.model().default_window()
            {
                let _ = control.activate_window(id);
            }
            return;
        }
        Part::Search => {
            s.search_focus += 1;
            return;
        }
        Part::Dash if !s.overview => {
            c.dock.take_keys(focused_window(&s.windows));
            return;
        }
        Part::Dash => keynav::Place::Dash,
        Part::Apps => keynav::Place::Grid,
        Part::Previews => keynav::Place::Previews,
    };
    if place != keynav::Place::Dash {
        s.search_clears += 1;
    }
    s.go_to = (s.go_to.0.wrapping_add(1), Some(place));
    if place != keynav::Place::Dash {
        set_app_grid(c, place == keynav::Place::Grid);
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
    if Auth::takes(&cmd) {
        return authenticate(core, |auth, control| auth.execute(control, cmd));
    }
    if locked_now(&core.borrow()) && !may_while_locked(&core.borrow(), &cmd) {
        eprintln!("runa-tuna: refused while the session is locked");
        return;
    }
    // Their answers come back to the core.
    let prompts = core.borrow().prompts.clone();
    let cmd = match (cmd, prompts) {
        (Cmd::Refuse(id), Some(p)) => return p.refuse(id),
        (Cmd::Permit(id, choice), Some(p)) => return p.permit(id, choice),
        (Cmd::PermitPick(id, choice, value), Some(p)) => return p.pick(id, choice, &value),
        (Cmd::Pick(id, choice), Some(p)) => return p.choose(id, choice),
        (Cmd::Instead(id), Some(p)) => return p.instead(id),
        (cmd, _) => cmd,
    };
    let extensions = core.borrow().extensions.clone();
    let left = match extensions {
        Some(extensions) => extensions.take(cmd),
        None => Some(cmd),
    };
    let Some(cmd) = left else { return };
    if let Cmd::MoreTime = cmd {
        let more = core.borrow().more_time.clone();
        let more = more.filter(|_| core.borrow().auth.limited());
        return more.iter().for_each(|more| more());
    }
    if let Cmd::OtherUser = cmd {
        return other_user(core);
    }
    if let Cmd::CompleteRun(line) = cmd {
        return complete(core, line);
    }
    if let Cmd::OpenScreenshot = cmd {
        return open_screenshot(core, Opens::Tool);
    }
    if let Cmd::ScreenshotFromOverview = cmd {
        return screenshot_after_overview(core);
    }
    if let Cmd::RecordingShown = cmd {
        let recording = core.borrow().recording.clone();
        return recording.iter().for_each(|r| r.shown());
    }
    if let Cmd::OpenRecording | Cmd::StopRecording = cmd {
        let recording = core.borrow().recording.clone();
        return match recording.filter(|r| r.seconds().is_some()) {
            Some(recording) => recording.stop(),
            None if cmd == Cmd::OpenRecording => open_screenshot(core, Opens::Recording),
            None => {}
        };
    }
    if let Cmd::Shot(shot) = cmd {
        return screenshot(core, shot);
    }
    if let Cmd::Monitors(request) = cmd {
        let monitors = core.borrow().monitors.clone();
        return monitors.into_iter().for_each(|m| m.ask(request.clone()));
    }
    if let Cmd::Pad(ask) = cmd {
        let c = &mut *core.borrow_mut();
        let told = c.pads.ask(ask);
        return tell_pads(c, told);
    }
    if let Cmd::Parts(request) = cmd {
        let parts = core.borrow().parts.clone();
        return parts.into_iter().for_each(|p| p.ask(request.clone()));
    }
    if let Cmd::Device(device, settings) = cmd {
        let devices = core.borrow().devices.clone();
        devices.into_iter().for_each(|d| d.answer(device));
        if settings {
            commands::settings_panel("sound");
        }
        if device.is_some() || settings {
            execute(core, Cmd::CloseOverview);
        }
        return;
    }
    if let Cmd::Welcomed(id, offer) = cmd {
        let greeter = core.borrow().greeter.clone();
        let Some(Offer::Tour) = greeter.and_then(|g| g.choose(id, offer)) else {
            return;
        };
        execute(core, Cmd::CloseOverview);
        let whole = layout_guide::Answer::Take(Layout::Windowed);
        execute(core, Cmd::LayoutTour(whole));
        return;
    }
    if let Cmd::LayoutTour(answer) = cmd {
        let tour = core.borrow().layout_tour.clone();
        return tour.into_iter().for_each(|t| t.answer(answer));
    }
    if let Cmd::TourFromShortcuts(layout) = cmd {
        core.borrow_mut().session.shortcuts = None;
        // The list has the keyboard until then.
        let (core, gone) = (core.clone(), adw::shell::time(adw::shell::FADE));
        let start = move || command(&core, Cmd::LayoutTour(layout_guide::Answer::Take(layout)));
        glib::timeout_add_local_once(Duration::from_secs_f32(gone + 0.05), start);
        return;
    }
    if let Cmd::Input(request) = cmd {
        let input = core.borrow().input.clone();
        return input.into_iter().for_each(|i| i.ask(request.clone()));
    }
    let c = &mut *core.borrow_mut();
    if let Cmd::Dock(what) = cmd {
        return use_dock(c, what);
    }
    let open = c.session.overview;
    let result = match (cmd, c.control.as_mut()) {
        (Cmd::ActivitiesAt(start, width), _) => {
            c.activities.0 = Some((start, width));
            Ok(())
        }
        (Cmd::ToggleOverview, Some(control)) => control.toggle_overview().map(drop),
        (Cmd::Column(step), Some(control)) => control.focus_strip_column(step).map(drop),
        (Cmd::StripScroll(scroll), Some(control)) => control.send_feature(&scroll).map(drop),
        (Cmd::FloatingLayer(toggle), Some(control)) => control.send_feature(&toggle).map(drop),
        (Cmd::CopySecret(secret), Some(control)) => control.send_feature(&secret).map(drop),
        (Cmd::FocusWorkspace(workspace), Some(control)) => {
            control.focus_workspace(workspace).map(drop)
        }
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
        (Cmd::Launcher(launcher::Do::PreviewsScrolled(id, to)), _) => {
            c.switching.dock.scrolled(id, to);
            Ok(())
        }
        (Cmd::Launcher(launcher::Do::Preview(window)), Some(control)) => {
            c.session.launcher.previews = None;
            c.dock.minimized(&[window], false);
            let done = control.activate_window(window).map(drop);
            leave_overview(c);
            done
        }
        (Cmd::Launcher(what), control) => {
            let done = c.launcher.run(what, &mut c.session, control, &c.own);
            if done
                && open
                && let Some(control) = c.control.as_mut()
            {
                let _ = control.toggle_overview();
            }
            Ok(())
        }
        (Cmd::CloseWindow(id), Some(control)) => {
            c.session.window_menu = None;
            control.close_window(id).map(drop)
        }
        (Cmd::FlipAccess(index), _) => {
            crate::a11y::flip(index);
            Ok(())
        }
        (Cmd::Follow(what), _) => {
            c.sensors.iter().for_each(|s| s.follow(what));
            Ok(())
        }
        (Cmd::SwitchAid(on), _) => {
            if let Some(aid) = c.aid.take() {
                crate::keyboard_aids::save(aid, on);
            }
            Ok(())
        }
        (Cmd::ClickType(click), Some(control)) => {
            c.next_click = click;
            control.set_dwell_click_type(click).map(drop)
        }
        (Cmd::StripChoice(key, nick), _) => {
            c.extras.iter().for_each(|e| e.choose_strip(key, &nick));
            Ok(())
        }
        (Cmd::LeaveBanner, _) => {
            // The banner lets go of itself, unless the pointer is on it.
            c.session.on_banner = false;
            Ok(())
        }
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
        (Cmd::ArrangeTiles(tiles), _) => {
            c.tiles.iter().for_each(|s| report(tiles.write(s)));
            Ok(())
        }
        (Cmd::QuickOpened, _) => {
            c.services.iter().for_each(|s| s.read_backlight());
            c.extras.iter().for_each(|e| e.shown(true));
            c.light.iter().for_each(|l| l.shown(true));
            Ok(())
        }
        (Cmd::QuickClosed, _) => {
            c.extras.iter().for_each(|e| e.shown(false));
            c.light.iter().for_each(|l| l.shown(false));
            c.tell_tour(DesktopEvent::QuickSettingsClosed);
            Ok(())
        }
        (Cmd::Ask(Ask::Brightness(percent)), _)
            if c.light.as_ref().is_some_and(|l| l.set(percent)) =>
        {
            Ok(())
        }
        (Cmd::Slid(output), _) => {
            c.services.iter().for_each(|s| s.slid(output));
            Ok(())
        }
        (Cmd::Tray(ask), _) => {
            c.tray.iter().for_each(|t| t.ask(ask.clone()));
            Ok(())
        }
        (Cmd::StopSharing, Some(control)) => {
            let all = c.sharing.handles().into_iter();
            all.map(|(kind, id)| control.stop_remote_access(kind, id).map(drop))
                .fold(Ok(()), Result::and)
        }
        (Cmd::Ask(Ask::Extra(extra)), _) => {
            // It may show something over everything, which takes the core.
            if let Some(extras) = c.extras.clone() {
                glib::idle_add_local_once(move || extras.ask(extra));
            }
            Ok(())
        }
        (Cmd::Ask(ask), _) => {
            c.services.iter().for_each(|s| s.ask(ask.clone()));
            Ok(())
        }
        (Cmd::Clip(request), Some(control)) => {
            if c.clipboard.ask(request, control) {
                rearm(core, &mut c.clipboard.type_timer, clipboard::TYPED, |c| {
                    c.clipboard.type_timer = None;
                    if let Some(control) = c.control.as_mut() {
                        c.clipboard.keep(control);
                    }
                });
            }
            Ok(())
        }
        (Cmd::Remove(answer), _) => {
            c.launcher.removal.answer(answer);
            Ok(())
        }
        (Cmd::Grant(id, choice), control) => {
            c.permits.answer(id, choice, control);
            Ok(())
        }
        (Cmd::CloudAnswer(id, yes), _) => {
            if let Some(extras) = &c.extras {
                extras.cloud.answer(id, yes);
            }
            Ok(())
        }
        (Cmd::CloseShortcuts, _) => {
            c.session.shortcuts = None;
            Ok(())
        }
        (Cmd::Lock, Some(control)) => {
            if c.session.never_locks {
                eprintln!("runa-tuna: lock refused by administrator policy");
                Ok(())
            } else {
                control.lock().map(drop)
            }
        }
        (Cmd::Power(action), _) => {
            if let Some(bus) = c.session_bus.clone() {
                glib::spawn_future_local(async move { power::ask(&bus, action).await });
            }
            Ok(())
        }
        (Cmd::EndSession(answer), _) => {
            // The button may be of a dialog that is gone.
            let fits = |(w, _): &mut (Wanted, u32)| answer.is_none_or(|a| a == w.content.action);
            if let Some((wanted, _)) = c.ending.take_if(fits) {
                let answer = match answer {
                    Some(_) => Choice::Yes,
                    None => Choice::No,
                };
                let served = c.end_session.iter();
                served.for_each(|e| e.answer(&wanted, answer));
            }
            Ok(())
        }
        (Cmd::BootOptions, _) => {
            if let Some((wanted, _)) = c.ending.take_if(|(w, _)| w.boot_menu) {
                let served = c.end_session.iter();
                served.for_each(|e| e.answer(&wanted, Choice::BootMenu));
            }
            Ok(())
        }
        (Cmd::InstallUpdates(on), _) => {
            c.ending.iter_mut().for_each(|(w, _)| w.install = on);
            Ok(())
        }
        (Cmd::SwitchUser, _) => {
            switch_user(core, c);
            Ok(())
        }
        (Cmd::KeepDisplays(keep), Some(control)) => {
            c.displays = None;
            if let Some(timer) = c.display_timer.take() {
                timer.remove();
            }
            control.complete_display_change(keep).map(drop)
        }
        (Cmd::ForceQuit(window, quit), Some(control)) => {
            c.stuck.retain(|r| r.window != window);
            let answer = match quit {
                true => CloseDialogResponse::ForceClose,
                false => CloseDialogResponse::Wait,
            };
            control.respond_close_dialog(window, answer).map(drop)
        }
        (Cmd::CloseRun, _) => {
            c.session.run = None;
            Ok(())
        }
        // The administrator may have forbidden it since the dialog opened.
        (Cmd::Run(..), _) if !commands::allowed() => {
            c.session.run = None;
            Ok(())
        }
        (Cmd::Run(line, terminal), _) => {
            // GNOME has no words of its own for a child.
            let internal = !c.limited.as_ref().is_some_and(|limited| limited());
            c.session.run = match commands::run(&line, terminal, internal) {
                Ok(()) => None,
                Err(error) => Some(RunCommand {
                    error: Some(error),
                    history: commands::history(),
                    completion: None,
                }),
            };
            Ok(())
        }
        (Cmd::CloseWindowMenu(chosen), Some(control)) => {
            c.session.window_menu = None;
            match chosen {
                Some((window, action)) => control.window_action(window, action).map(drop),
                None => Ok(()),
            }
        }
        (Cmd::WallpaperSettings(panel), _) => {
            c.session.window_menu = None;
            commands::settings_panel(panel);
            Ok(())
        }
        (Cmd::Screenshot(window), Some(control)) => {
            c.session.window_menu = None;
            let focused = match window {
                Some(window) => control.activate_window(window).map(drop),
                None => Ok(()),
            };
            if let Some(bus) = c.session_bus.clone() {
                let core = core.clone();
                glib::spawn_future_local(async move {
                    let shot = capture::shoot(bus, window.is_some()).await;
                    if shot.as_ref().is_some_and(|s| s.image.is_some()) {
                        hold(&core);
                    }
                    taken(&core, shot);
                });
            }
            focused
        }
        (Cmd::Invoke(id, action), _) => {
            if c.session.locked {
                return;
            }
            c.undo.run(id, &action);
            c.messages_changed = true;
            let resident = {
                let center = c.center.lock().unwrap_or_else(|e| e.into_inner());
                center.history().iter().any(|n| n.id == id && n.resident())
            };
            let invoked = c.bus.invoke_action(id as u32, &action);
            if invoked.is_ok() {
                c.own.chosen(id, &action);
                // Whoever acts on a notification is done with it, unless its sender wants it kept.
                if !resident {
                    let _ = c.bus.dismiss_banner(id as u32, DISMISSED);
                    c.center
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(id);
                }
            }
            after_action(c, id, invoked);
            Ok(())
        }
        (Cmd::Activate(id), _) => {
            if c.session.locked {
                return;
            }
            c.messages_changed = true;
            let used = {
                let center = c.center.lock().unwrap_or_else(|e| e.into_inner());
                messages::used(&center, id)
            };
            let Some(used) = used else {
                return;
            };
            let _ = c.bus.dismiss_banner(id as u32, DISMISSED);
            {
                let mut center = c.center.lock().unwrap_or_else(|e| e.into_inner());
                for other in &used.others {
                    let _ = c.bus.dismiss_banner(*other as u32, DISMISSED);
                    center.remove(*other);
                }
                if !used.resident {
                    center.remove(id);
                }
            }
            if let Some(app) = used.app {
                open_app(c, &app, true);
            }
            Ok(())
        }
        (Cmd::ReplyTo(id, action, text), _) => {
            c.messages_changed = true;
            if !c.session.locked {
                let sent = c.bus.reply(id as u32, &action, &text.0);
                after_action(c, id, sent);
            }
            Ok(())
        }
        (Cmd::Dismiss(id), _) => {
            c.messages_changed = true;
            let _ = c.bus.dismiss_banner(id as u32, DISMISSED);
            c.center
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(id);
            Ok(())
        }
        (Cmd::HideBanner(id), _) => {
            c.messages_changed = true;
            let _ = c.bus.dismiss_banner(id as u32, DISMISSED);
            Ok(())
        }
        (Cmd::KeepBanner(then), _) => {
            keep_banner(core, c, then);
            Ok(())
        }
        (Cmd::ListOpen(open), _) => {
            if std::mem::replace(&mut c.list_open, open) && !open {
                c.tell_tour(DesktopEvent::CalendarClosed);
            }
            if open && let Some(displays) = &c.date_displays {
                displays.open();
                c.displays_changed = true;
            }
            Ok(())
        }
        (Cmd::ShowDays(first, last), _) => {
            c.date_displays
                .iter()
                .for_each(|d| d.show_days(first, last));
            c.displays_changed = true;
            Ok(())
        }
        (Cmd::OpenCalendar(day), _) => {
            displays::open_calendar(day, &c.own);
            leave_overview(c);
            Ok(())
        }
        (Cmd::ClearNotices, _) => {
            c.messages_changed = true;
            for n in &c.session.notices {
                let _ = c.bus.dismiss_banner(n.id as u32, DISMISSED);
            }
            c.center
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear_history();
            Ok(())
        }
        (Cmd::OpenLink(address), _) => {
            if !c.session.locked {
                leave_overview(c);
                glib::spawn_future_local(async move {
                    let context = gio::AppLaunchContext::new();
                    let opened =
                        gio::AppInfo::launch_default_for_uri_future(&address, Some(&context));
                    // The address is part of what a notification says.
                    if opened.await.is_err() {
                        eprintln!("runa-tuna: a notification's link did not open");
                    }
                });
            }
            Ok(())
        }
        (Cmd::Media(player, action), _) => {
            c.mpris.iter().for_each(|m| m.act(&player, action));
            Ok(())
        }
        (Cmd::RaisePlayer(player), _) => {
            let app = RefCell::new(None);
            if let Some(mpris) = &c.mpris {
                mpris.raise(&player, &|entry| {
                    *app.borrow_mut() = Some(entry.app_id.clone())
                });
            }
            match app.into_inner() {
                Some(app) => open_app(c, &app, true),
                None => leave_overview(c),
            }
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

/// Writes the dialogs there are now into the session.
fn show_dialogs(c: &mut Core) {
    let ending = c.ending.as_ref().map(|(wanted, left)| {
        let (title, body, button) = wanted.says(*left);
        let dialog = Dialog {
            title,
            body,
            busy: wanted.busy.clone(),
            buttons: vec![
                (trs("Cancel"), Cmd::EndSession(None)),
                (button, Cmd::EndSession(Some(wanted.content.action))),
            ],
            default: 0,
            cancel: Cmd::EndSession(None),
        };
        let people = wanted.people.iter().flat_map(|p| p.others());
        let picture = |file: Option<String>| {
            c.pictures
                .icon(&file.unwrap_or_default(), dialogs::PICTURE as u32)
        };
        let more = Ending {
            install: wanted.content.checkbox_visible().then_some(wanted.install),
            low_battery: wanted
                .content
                .battery_warning(c.battery_low, wanted.checked()),
            boot_menu: wanted.boot_menu,
            people: people.map(|(name, file)| (name, picture(file))).collect(),
        };
        (dialog, more)
    });
    let displays = c.displays.map(|left| Dialog {
        title: tr("Keep these display settings?"),
        body: ntr(
            "Settings changes will revert in %d second",
            "Settings changes will revert in %d seconds",
            left.into(),
        ),
        busy: Vec::new(),
        buttons: vec![
            (trs("Revert Settings"), Cmd::KeepDisplays(false)),
            (trs("Keep Changes"), Cmd::KeepDisplays(true)),
        ],
        default: 1,
        cancel: Cmd::KeepDisplays(false),
    });
    // The screen may be unusable until the displays are back, and the session is about to end.
    let (ending, more) = ending.filter(|_| displays.is_none()).unzip();
    // The lock screen shows it where one may end the session from there, without what is open.
    c.session.lock.ending = ending.clone().filter(|_| {
        let wanted = c.ending.as_ref().map(|(w, _)| w.content.action);
        c.session.locked && wanted.is_some_and(|a| lock_power(c).contains(&a))
    });
    if let Some(ending) = &mut c.session.lock.ending {
        ending.busy.clear();
    }
    c.session.dialog = displays.or(ending);
    c.session.ending = more;
    let prompts = c.prompts.as_ref();
    c.session.reveal = prompts.is_none_or(|p| p.may_reveal());
    let free = c.session.dialog.is_none();
    let prompt = prompts.filter(|_| free).and_then(|p| p.first());
    c.session.prompt = prompt.map(|p| with_picture(c, p));
    if free && c.session.prompt.is_none() {
        c.session.dialog = prompts.and_then(|p| p.permission());
        c.session.dialog = c.session.dialog.take().or_else(|| c.permits.dialog());
    }
    c.session.asker = None;
    if let Some(dialog) = &mut c.session.dialog
        && free
        && c.session.prompt.is_none()
        && let Some((number, question)) = prompts.and_then(|p| p.asked())
    {
        let id = question.app_id;
        let ids: Vec<&str> = c.session.apps.iter().map(|a| a.id.as_str()).collect();
        let app = c.launcher.app_of(&id, &ids).map(str::to_owned);
        if let Some(app) = app
            .as_deref()
            .and_then(|a| c.session.apps.iter().find(|x| x.id == a))
        {
            // The title has the id, as the GTK dialog needs; here the name and the id are
            // under it.
            dialog.title = dialog.title.replace(&id, &app.name);
        } else if let Some((start, _)) = id.char_indices().nth(64) {
            // All of it is under the title.
            dialog.title = dialog.title.replace(&id, &format!("{}…", &id[..start]));
        }
        c.session.asker = Some(Asker {
            app,
            id,
            number,
            labels: [question.deny_label, question.grant_label],
            choices: question.choices,
            icon: question.icon,
        });
    }
    if let Some(prompts) = prompts {
        prompts.access_on_screen(c.session.asker.is_some());
    }
    c.session.delete_data = None;
    if free
        && c.session.prompt.is_none()
        && c.session.dialog.is_none()
        && let Some((dialog, delete)) = c.launcher.removal.dialog()
    {
        (c.session.dialog, c.session.delete_data) = (Some(dialog), delete);
    }
    c.session.files = None;
    if free
        && c.session.prompt.is_none()
        && c.session.dialog.is_none()
        && let Some((dialog, files)) = c.extras.as_ref().and_then(|e| e.cloud.dialog())
    {
        (c.session.dialog, c.session.files) = (Some(dialog), Some(files));
    }
    if free && c.session.prompt.is_none() && c.session.dialog.is_none() {
        c.session.prompt = prompts.and_then(|p| p.setup());
    }
    c.session.share = c.share.card().filter(|_| locked(c) == Some(false));
    c.session.copied = c.share.copied();
    // On the lock screen it is only saved.
    c.aid = c.aid.take().filter(|_| !c.session.locked);
    c.session.aid = c.aid.map(crate::keyboard_aids::dialog);
    let stuck = c.stuck.iter().map(|r| {
        let name = r.app_id.as_deref().map(|id| {
            let ids: Vec<&str> = c.session.apps.iter().map(|a| a.id.as_str()).collect();
            let app = c.launcher.app_of(id, &ids).and_then(|id| c.session.app(id));
            app.map_or(id, |a| &a.name).to_owned()
        });
        let (x, y, w, h) = (r.x, r.y, r.width, r.height);
        let dialog = Dialog {
            title: tr("“%s” Is Not Responding").replacen(
                "%s",
                &name.unwrap_or_else(|| ptr("program", "Unknown")),
                1,
            ),
            body: tr(
                "You may choose to wait a short while for it to continue or force the app to quit entirely",
            ),
            busy: Vec::new(),
            buttons: vec![
                (trs("Force Quit"), Cmd::ForceQuit(r.window, true)),
                (trs("Wait"), Cmd::ForceQuit(r.window, false)),
            ],
            default: 0,
            cancel: Cmd::ForceQuit(r.window, false),
        };
        Stuck {
            window: r.window,
            dialog,
            at: [x, y, w, h].map(|n| n as f32),
            monitor: r.connector.clone(),
        }
    });
    c.session.stuck = stuck.collect();
}

/// Asks whether to keep a change of the displays. The compositor puts them back by itself when
/// there is no answer in time.
fn confirm_displays(core: &Shared, seconds: u32) {
    let c = &mut *core.borrow_mut();
    if let Some(timer) = c.display_timer.take() {
        timer.remove();
    }
    c.displays = (seconds > 0).then_some(seconds);
    if seconds == 0 {
        return;
    }
    let core = core.clone();
    let tick = move || {
        {
            let c = &mut *core.borrow_mut();
            c.displays = c
                .displays
                .and_then(|left| left.checked_sub(1))
                .filter(|n| *n > 0);
            if c.displays.is_none() {
                c.display_timer = None;
            }
        }
        refresh(&core);
        match core.borrow().displays {
            Some(_) => glib::ControlFlow::Continue,
            None => glib::ControlFlow::Break,
        }
    };
    c.display_timer = Some(glib::timeout_add_local(Duration::from_secs(1), tick));
}

fn window_row(label: &'static str, cmd: Cmd) -> WindowRow {
    WindowRow {
        label,
        enabled: true,
        checked: false,
        icon: None,
        cmd,
    }
}

/// GNOME's menu of the wallpaper.
fn wallpaper_menu(r: &BackgroundMenuRequest, outputs: &[OutputInfo]) -> WindowMenu {
    let row = |label, panel| Some(window_row(label, Cmd::WallpaperSettings(panel)));
    let on = outputs
        .iter()
        .find(|o| Some(&o.name) == r.connector.as_ref());
    WindowMenu {
        at: (r.x as f32, r.y as f32),
        monitor: on.map(|o| (o.name.clone(), (o.width as f32, o.height as f32))),
        rows: vec![
            row(trs("Change Background…"), "background"),
            None,
            row(trs("Display Settings"), "display"),
            row(trs("Settings"), ""),
        ],
    }
}

/// GNOME's rows for this window.
fn window_menu(r: &WindowMenuRequest) -> WindowMenu {
    let row = window_row;
    let does = |label, action| row(label, Cmd::CloseWindowMenu(Some((r.window, action))));
    let size = if r.maximized {
        trs("Restore")
    } else {
        trs("Maximize")
    };
    let mut rows = vec![
        WindowRow {
            enabled: r.capture_excluded != Some(true),
            ..row(
                ptrs("window-menu", "Take Screenshot"),
                Cmd::Screenshot(Some(r.window)),
            )
        },
        does(trs("Hide"), WindowAction::Minimize),
        does(size, WindowAction::ToggleMaximize),
        does(trs("Move"), WindowAction::Move),
        does(trs("Resize"), WindowAction::Resize),
        WindowRow {
            enabled: !r.maximized,
            checked: r.above,
            ..does(trs("Always on Top"), WindowAction::ToggleAbove)
        },
        WindowRow {
            checked: r.sticky,
            ..does(
                trs("Always on Visible Workspace"),
                WindowAction::ToggleSticky,
            )
        },
    ];
    if let Some(floated) = r.mosaic_floated {
        rows.push(WindowRow {
            enabled: r.mosaic_can_toggle,
            checked: floated,
            ..does("Float Above Mosaic", WindowAction::ToggleMosaicFloat)
        });
    }
    if let Some(floated) = r.strip_floated {
        let label = if floated { "Tile" } else { "Float" };
        rows.push(does(label, WindowAction::ToggleStripFloat));
    }
    if let Some(excluded) = r.capture_excluded {
        rows.push(WindowRow {
            checked: excluded,
            icon: excluded.then_some("view-conceal-symbolic"),
            ..does(
                "Hide from Screen Sharing",
                WindowAction::ToggleCaptureExclusion,
            )
        });
    }
    // A window on every workspace has nowhere to go.
    if r.workspace_left && !r.sticky {
        let left = WindowAction::MoveToWorkspaceLeft;
        rows.push(does(trs("Move to Workspace Left"), left));
    }
    if r.workspace_right && !r.sticky {
        let right = WindowAction::MoveToWorkspaceRight;
        rows.push(does(trs("Move to Workspace Right"), right));
    }
    let close = row(trs("Close"), Cmd::CloseWindow(r.window));
    let mut rows: Vec<_> = rows.into_iter().map(Some).collect();
    rows.extend([None, Some(close)]);
    WindowMenu {
        at: (r.x as f32, r.y as f32),
        monitor: None,
        rows,
    }
}

/// Carries out one of the shell's keys.
fn press(core: &Shared, does: Does) {
    if let Err(e) = try_press(core, does)
        && !would_block(&e)
    {
        eprintln!("runa-tuna: a shortcut failed: {e}");
    }
}

fn try_press(core: &Shared, does: Does) -> Result<(), ControlError> {
    // `execute` borrows the core itself.
    let cmd = {
        let c = &*core.borrow();
        let focused = c.session.windows.iter().find(|w| w.focused).map(|w| w.id);
        match &does {
            Does::Send(cmd) => Some(cmd.clone()),
            Does::AppGrid => {
                let s = &c.session;
                let shown = s.overview && s.app_grid && !s.searching;
                Some(match shown {
                    true => Cmd::CloseOverview,
                    false => Cmd::AppGrid(true),
                })
            }
            Does::Shift(up) => match (c.session.overview, c.session.app_grid, up) {
                (false, _, true) => Some(Cmd::ToggleOverview),
                (true, true, false) => Some(Cmd::AppGrid(false)),
                (true, false, true) => Some(Cmd::AppGrid(true)),
                (true, false, false) => Some(Cmd::CloseOverview),
                _ => return Ok(()),
            },
            Does::CloseWindow => focused.map(Cmd::CloseWindow),
            Does::ScreenshotWindow => focused.map(|id| Cmd::Screenshot(Some(id))),
            Does::App(n, new) => {
                let dash = c.session.dash();
                let item = n.checked_sub(1).and_then(|i| dash.get(i));
                item.map(|item| match new {
                    true => Cmd::LaunchApp(item.app.clone()),
                    false => Cmd::OpenApp(item.app.clone()),
                })
            }
            _ => None,
        }
    };
    if let Some(cmd) = cmd {
        if cmd == Cmd::AppGrid(true) {
            core.borrow_mut().session.search_clears += 1;
        }
        execute(core, cmd);
        return Ok(());
    }
    // The compositor sends none of these from the lock screen.
    let opens = matches!(
        does,
        Does::Run | Does::NewWindow | Does::Agent | Does::Menu(_) | Does::ShowAll
    );
    if opens && core.borrow().session.locked {
        return Ok(());
    }
    if does == Does::NewWindow {
        // A practice window has no app that opens another.
        let tour = core.borrow().layout_tour.clone();
        if tour.is_some_and(|t| t.new_window()) {
            refresh(core);
            return Ok(());
        }
    }
    let c = &mut *core.borrow_mut();
    match does {
        Does::Run if commands::allowed() => {
            c.session.run = Some(RunCommand {
                error: None,
                history: commands::history(),
                completion: None,
            });
        }
        Does::Menu(menu) => {
            let count = c.session.open_menu.0.wrapping_add(1);
            c.session.open_menu = (count, Some(menu));
        }
        Does::Banner if c.session.banner.is_some() => {
            c.session.on_banner = true;
            // It stays for as long as the user is on it.
            keep_banner(core, c, None);
        }
        Does::Volume(change, quiet) => {
            let services = c.services.as_ref();
            if let Some(level) = services.and_then(|s| s.volume_key(change, quiet)) {
                show_level(core, c, &tr("Volume"), level);
            }
        }
        Does::Brightness(step, here) => {
            let pointer = c.control.as_ref().and_then(|c| c.pointer_output());
            let output = pointer.filter(|_| here).map(str::to_owned);
            if here && output.is_none() {
                return Ok(());
            }
            let shown = {
                let core = core.clone();
                move |percent| {
                    let level = brightness_level(percent);
                    show_level(&core, &mut core.borrow_mut(), &tr("Brightness"), level);
                    refresh(&core);
                }
            };
            let light = c.light.as_ref();
            let known = light.is_some_and(|l| l.step(output.as_deref(), step, shown));
            // A backlight that belongs to no known monitor isn't one monitor's either.
            if !known
                && !here
                && let Some(level) = c.services.as_ref().and_then(|s| s.brightness_key(step))
            {
                show_level(core, c, &tr("Brightness"), level);
            }
        }
        Does::Parts { backward, mods } => {
            let parts = Part::all(c.session.overview, c.session.dock.is_some());
            c.parts.iter().for_each(|p| p.press(parts, backward, mods));
        }
        Does::SwitchMonitor { mods } => c.monitors.iter().for_each(|m| m.press(mods)),
        Does::NewWindow => {
            let focused = c.session.windows.iter().find(|w| w.focused);
            let entry = focused
                .and_then(|w| w.app.as_ref())
                .and_then(|id| c.entries.iter().find(|e| e.app_id == *id))
                .filter(|e| e.can_open_new_window());
            if let Some(entry) = entry
                && let Err(e) = apps::open_new_window(entry)
            {
                eprintln!("runa-tuna: no new window of {}: {e}", entry.app_id);
                c.own.launch_failed(&entry.name, &e);
            }
        }
        Does::ShowAll => {
            c.session.shortcuts = match c.session.shortcuts {
                Some(_) => None,
                None => Some(all_shortcuts(&c.listed)),
            };
        }
        Does::MuteMicrophone => {
            c.services.iter().for_each(|s| s.toggle_microphone());
        }
        Does::Agent => default_agent::open(&c.own),
        Does::ReadAloud(command) => tuna_read_aloud::client::send(command),
        Does::Dictate => tuna_ibus::dictation::toggle(),
        Does::Accessibility(key) => shortcuts::flip(key),
        Does::Zoom(closer) => crate::magnifier_sync::zoom(closer),
        does => {
            let focused = c.session.windows.iter().find(|w| w.focused).map(|w| w.id);
            let Some(control) = c.control.as_mut() else {
                return Ok(());
            };
            let mut show = None;
            match does {
                // This one works without a window.
                Does::Window(what @ WindowAction::ToggleShowDesktop) => {
                    control.window_action(focused.unwrap_or(0), what)?;
                }
                Does::Window(what) => {
                    if let Some(window) = focused {
                        control.window_action(window, what)?;
                    }
                }
                Does::Workspace(target) => show = shortcuts::go(control, target, false)?,
                Does::MoveToWorkspace(target) => show = shortcuts::go(control, target, true)?,
                Does::RotateMonitor => {
                    control.rotate_monitor()?;
                }
                Does::PowerOffMonitors => {
                    control.power_off_monitors()?;
                }
                _ => {}
            }
            if let Some((index, count)) = show.filter(|_| !c.session.overview) {
                show_workspace(core, c, index, count);
            }
        }
    }
    Ok(())
}

/// Shows where the workspace just switched to is, for a moment.
fn show_workspace(core: &Shared, c: &mut Core, index: u32, count: u32) {
    c.session.workspace_popup = Some((index, count));
    rearm(core, &mut c.workspace_timer, WORKSPACE_TIMEOUT, |c| {
        c.workspace_timer = None;
        c.session.workspace_popup = None;
    });
}

/// Shows a slider's new value over everything for a moment.
fn show_level(core: &Shared, c: &mut Core, label: &str, level: Level) {
    let osd = Osd {
        icon: level.icon,
        label: String::new(),
        spoken: label.into(),
        level: Some((level.percent / 100.0) as f32),
        limit: (level.limit / 100.0) as f32,
        monitor: None,
    };
    show_osd(core, c, osd);
}

fn all_shortcuts(from: &shortcuts_overlay::Watched) -> Same<Vec<shortcuts_overlay::Entry>> {
    Same::new(shortcuts_overlay::entries(&from.read()))
}

fn start_read_aloud(core: &Shared) {
    let shared = core.clone();
    let watch = tuna_read_aloud::client::watch(move |state, sentence, show_sentence| {
        let reading = read_aloud::Reading {
            state,
            sentence: sentence.to_owned(),
            show_sentence,
        };
        show_reading(&shared, &mut shared.borrow_mut(), reading);
        refresh(&shared);
    });
    core.borrow_mut().read_aloud_watch = watch;
}

fn show_reading(core: &Shared, c: &mut Core, reading: read_aloud::Reading) {
    if reading.state != State::Idle {
        if let Some(timer) = c.read_aloud_timer.take() {
            timer.remove();
        }
        c.session.read_aloud = Some(reading);
        return;
    }
    rearm(
        core,
        &mut c.read_aloud_timer,
        read_aloud::HIDE_AFTER_IDLE,
        |c| {
            c.read_aloud_timer = None;
            c.session.read_aloud = None;
        },
    );
}

fn show_osd(core: &Shared, c: &mut Core, osd: Osd) {
    show_osd_for(core, c, osd, OSD_TIMEOUT);
}

fn show_osd_for(core: &Shared, c: &mut Core, osd: Osd, time: Duration) {
    c.session.osd = Some(osd);
    rearm(core, &mut c.osd_timer, time, |c| {
        c.osd_timer = None;
        c.session.osd = None;
    });
}

/// Has other programs reach the shell, and the shell its keys.
fn start_programs(core: &Shared) {
    // The calls come in the middle of other work, and in order.
    let ask = {
        let core = core.clone();
        move |asked| {
            let core = core.clone();
            glib::idle_add_local_once(move || {
                answer(&core, asked);
                pump(&core);
            });
        }
    };
    let overview = {
        let core = core.clone();
        move || {
            let c = core.borrow();
            c.control
                .as_ref()
                .is_some_and(|c| c.model().is_overview_open())
        }
    };
    let grab = {
        let core = core.clone();
        move |grabs| {
            let request = {
                let c = &mut *core.borrow_mut();
                let control = c.control.as_mut()?;
                let id = control.set_accelerator_grabs(grabs).ok()?;
                let generation = control.connection_generation();
                AcceleratorRequest { generation, id }
            };
            // The answer may be in the client's buffer, which the socket's watch would not see.
            let core = core.clone();
            glib::idle_add_local_once(move || {
                pump(&core);
            });
            Some(request)
        }
    };
    let programs = Programs {
        ask: Box::new(ask),
        overview: Box::new(overview),
        grab: Box::new(grab),
        token: Box::new(|| crate::tokens::mint(None)),
    };
    let lent = core.clone();
    let asked = core.clone();
    let windows = Windows {
        control: Box::new(move |f| match lent.try_borrow_mut() {
            Ok(mut c) => c.control.as_mut().map(f).is_some(),
            Err(_) => false,
        }),
        ask: Box::new(move |app| {
            let (core, app) = (asked.clone(), app.to_owned());
            glib::idle_add_local_once(move || {
                core.borrow_mut().permits.windows(app);
                refresh(&core);
            });
        }),
        names: compass::names(),
    };
    let programs = programs::start(programs, Some(Rc::new(windows)));
    core.borrow_mut().programs = Some(programs);
}

/// Does what another program asked for.
fn answer(core: &Shared, asked: Asked) {
    let (locked, open) = {
        let c = core.borrow();
        let control = c.control.as_ref();
        (control.is_some_and(|c| c.locked()), c.session.overview)
    };
    match asked {
        Asked::Osd(osd) => show_osd(core, &mut core.borrow_mut(), osd),
        Asked::Labels(labels) => core.borrow_mut().session.labels = labels,
        // They would be open once the session is unlocked.
        Asked::FocusSearch | Asked::ShowApplications if locked => {}
        Asked::FocusSearch if open => {
            let c = &mut *core.borrow_mut();
            set_app_grid(c, false);
            c.session.search_focus += 1;
        }
        Asked::FocusSearch => execute(core, Cmd::ToggleOverview),
        Asked::ShowApplications => {
            core.borrow_mut().session.search_clears += 1;
            execute(core, Cmd::AppGrid(true));
        }
    }
}

fn watched_with_dictation() -> shortcuts_overlay::Watched {
    let mut watched = shortcuts_overlay::Watched::new();
    watched.dictation = tuna_ibus::dictation::settings();
    watched
}

/// Asks the compositor for the shell's keys.
fn set_keys(core: &Shared) {
    let (programs, own, daemon, opens) = {
        let c = &mut *core.borrow_mut();
        if let Some(control) = c.control.as_mut()
            && let Err(e) = shortcuts::set_switcher_keys(control)
        {
            eprintln!("runa-tuna: no keys for the window switcher: {e}");
        }
        if c.session.shortcuts.is_some() {
            c.session.shortcuts = Some(all_shortcuts(&c.listed));
        }
        let own = c.listed.own_bindings();
        (c.programs.clone(), own, c.daemon, c.window_key)
    };
    // Nothing is taken from the daemon before it is known not to run.
    let (keys, does) = shortcuts::keys(daemon.unwrap_or(true), &own, opens);
    let pressed = core.clone();
    let run = Rc::new(move |i: usize, mode| match does.get(i) {
        Some(Does::InputSource { backward, mods }) => {
            let input = pressed.borrow().input.clone();
            input.iter().for_each(|i| i.switch(*backward, *mods, mode));
        }
        Some(does) => press(&pressed, does.clone()),
        None => {}
    });
    programs
        .iter()
        .for_each(|p| p.set_internal(&keys, run.clone()));
}

/// Asks for the keys now, and again whenever they change.
fn watch_shortcuts(core: &Shared) {
    let listed = core.borrow().listed.clone();
    let layout = shortcuts::layout();
    for s in listed.all().chain(&layout) {
        let core = core.clone();
        s.connect_changed(None, move |_, _| {
            let core = core.clone();
            glib::idle_add_local_once(move || {
                set_keys(&core);
                refresh(&core);
            });
        });
    }
    set_keys(core);
    // For its signal, as long as the shell runs.
    std::mem::forget(layout);
}

/// Follows who has the keys for sound and brightness, so that each is answered once.
fn watch_daemon(core: &Shared, running: bool) {
    if core.borrow_mut().daemon.replace(running) == Some(running) {
        return;
    }
    eprintln!(
        "runa-tuna: the keys for sound and brightness are {}",
        if running {
            "the settings daemon's"
        } else {
            "the shell's"
        }
    );
    set_keys(core);
}

/// Takes the shell's place on the session bus, for the session manager and for the services
/// that only answer the shell.
fn join_session_bus(core: &Shared) {
    let core = core.clone();
    glib::spawn_future_local(async move {
        let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
            eprintln!("runa-tuna: no session bus; the power menu stays empty");
            watch_daemon(&core, false);
            return;
        };
        if let Some(name) = bus.unique_name()
            && let Some(control) = core.borrow_mut().control.as_mut()
        {
            let _ = control.declare_bus_name(name.to_string());
        }
        let prompts = core.borrow().prompts.clone();
        if let Some(prompts) = prompts {
            prompts.serve_access(&bus);
            prompts.serve_matrix_setup(&bus);
        }
        // After the dialog: whoever finds the Tuna backend's name finds all that is behind it.
        serve_lockdown(&bus);
        let served = {
            let core = core.clone();
            EndSession::serve(&bus, move |wanted| end_session(&core, wanted))
        };
        match served {
            Ok(served) => core.borrow_mut().end_session = Some(served),
            Err(e) => eprintln!("runa-tuna: the end-session dialog: {e}"),
        }
        {
            let core = core.clone();
            bus_names::watch_name(&bus, keybindings::MEDIA_KEYS_DAEMON, move |running| {
                watch_daemon(&core, running);
            });
        }
        follow_smartcards(&core, &bus);
        let offered = power::offered(&bus).await;
        core.borrow_mut().power = offered;
        core.borrow_mut().launcher.connect(&bus);
        core.borrow_mut().session_bus = Some(bus);
        refresh(&core);
    });
}

/// The privacy switches for the portals, under the Tuna backend's name.
fn serve_lockdown(bus: &gio::DBusConnection) {
    match portal_lockdown::serve(bus, Rc::new(GioBackend)) {
        Ok(lockdown) => {
            if let Some(privacy) = settings(PRIVACY_SCHEMA) {
                lockdown.follow(privacy);
            }
        }
        Err(e) => eprintln!("runa-tuna: the portals' lockdown: {e}"),
    }
}

/// Shows the session manager's dialog and counts down, or takes it away.
fn end_session(core: &Shared, wanted: Option<Wanted>) {
    let c = &mut *core.borrow_mut();
    let Some(served) = c.end_session.clone() else {
        return;
    };
    served.stop();
    c.ending = wanted.map(|mut w| {
        // As in GNOME, the user has to want updates that the battery may not last for.
        w.install &= !c.battery_low;
        let core = core.clone();
        w.people = Some(People::find(w.content, move |picture| {
            if let Some(picture) = picture {
                core.borrow().pictures.forget(picture);
            }
            refresh(&core);
        }));
        let seconds = w.seconds;
        (w, seconds)
    });
    let restarts = |(w, _): &(Wanted, u32)| w.content.action == PowerAction::Restart;
    if c.ending.as_ref().is_some_and(restarts) {
        let core = core.clone();
        glib::spawn_future_local(async move {
            let boot_menu = power::has_boot_menu().await;
            // Whatever dialog is there by now: the computer is the same.
            if let Some((wanted, _)) = core.borrow_mut().ending.as_mut().filter(|e| restarts(e)) {
                wanted.boot_menu = boot_menu;
            }
            refresh(&core);
        });
    }
    if c.ending.is_some() {
        let (core, own) = (core.clone(), Rc::downgrade(&served));
        served.count_down(move || {
            let done = {
                let c = &mut *core.borrow_mut();
                // Nobody could cancel what doesn't show.
                let unseen = c.session.locked && c.session.lock.ending.is_none();
                match &mut c.ending {
                    Some(_) if unseen => None,
                    Some((_, left)) if *left > 1 => {
                        *left -= 1;
                        None
                    }
                    _ => c.ending.take().map(|(w, _)| w),
                }
            };
            let going = done.is_none() && core.borrow().ending.is_some();
            if !going && let Some(served) = own.upgrade() {
                served.forget();
                if let Some(wanted) = done {
                    served.answer(&wanted, Choice::Yes);
                }
            }
            refresh(&core);
            going
        });
    }
    let core = core.clone();
    glib::idle_add_local_once(move || refresh(&core));
}

/// Finds what Tab adds to a line in Run a Command.
fn complete(core: &Shared, line: String) {
    let core = core.clone();
    glib::spawn_future_local(async move {
        let word = completion_prefix(&line).to_owned();
        let more = if word.contains('/') {
            commands::complete_path(&word).await
        } else {
            let find = move || command_completion(&word, &completion_dirs());
            gio::spawn_blocking(find).await.ok().flatten()
        };
        if let (Some(run), Some(more)) = (&mut core.borrow_mut().session.run, more) {
            run.completion = Some(Same::new((line, more)));
        }
        refresh(&core);
    });
}

/// Asks for the frozen screen, and opens the tool on it.
/// GNOME opens the screenshot tool once the overview has hidden, so that it is not in the picture.
fn screenshot_after_overview(core: &Shared) {
    const POLL: Duration = Duration::from_millis(50);
    const GIVE_UP_AFTER_POLLS: u32 = 40;
    execute(core, Cmd::CloseOverview);
    let (core, polls) = (core.clone(), std::cell::Cell::new(0));
    glib::timeout_add_local(POLL, move || {
        polls.set(polls.get() + 1);
        if core.borrow().session.overview && polls.get() < GIVE_UP_AFTER_POLLS {
            return glib::ControlFlow::Continue;
        }
        let fade = Duration::from_secs_f32(adw::shell::time(adw::shell::FADE));
        let core = core.clone();
        glib::timeout_add_local_once(fade, move || open_screenshot(&core, Opens::Tool));
        glib::ControlFlow::Break
    });
}

/// What the screenshot tool is opened for.
#[derive(Clone, Copy, PartialEq)]
enum Opens {
    Tool,
    Recording,
    /// An app asked for a picture, so it doesn't record.
    Picture,
    Color,
}

/// Lets apps ask for a picture or a colour of the user's choice. The compositor has checked who asks,
/// and the user's own click is the consent.
fn serve_requests(core: &Shared) {
    let own = core.clone();
    let picture = ScreenshotUi(Box::new(move |done| {
        let (asked, open) = {
            let c = own.borrow();
            let picks = c.picking.is_some();
            (c.asked.clone(), !picks && !c.session.locked)
        };
        if !open {
            return done(None);
        }
        // One that is open already answers this too, as in GNOME.
        asked.add(done);
        pictures_only(&asked, &mut own.borrow_mut().session.shot);
        open_screenshot(&own, Opens::Picture);
        refresh(&own);
    }));
    let own = core.clone();
    let color = ColorPicker(Box::new(move |done| {
        {
            let c = &mut *own.borrow_mut();
            let taken = c.freezing || c.session.shot.open.is_some() || c.picking.is_some();
            if taken || c.session.locked || c.session_bus.is_none() {
                return done(None);
            }
            c.picking = Some(done);
        }
        open_screenshot(&own, Opens::Color);
    }));
    screenshot_request::serve(&Rc::new(picture), &Rc::new(color));
}

/// While an app waits for a picture, the tool doesn't record.
fn pictures_only(asked: &Requests, tool: &mut capture::Tool) {
    if !asked.0.borrow().is_empty() {
        (tool.records, tool.record) = (false, false);
    }
}

/// Tells the apps that still wait that there is nothing.
fn end_requests(core: &Shared) {
    let (asked, picking) = {
        let c = &mut *core.borrow_mut();
        (c.asked.take(), c.picking.take())
    };
    asked.finish(None);
    if let Some(done) = picking {
        done(None);
    }
}

fn open_screenshot(core: &Shared, opens: Opens) {
    let bus = {
        let c = &mut *core.borrow_mut();
        // The compositor refuses too.
        if c.session.locked || c.freezing || c.session.shot.open.is_some() {
            return;
        }
        let Some(bus) = c.session_bus.clone() else {
            c.asked.take().finish(None);
            return;
        };
        c.freezing = true;
        bus
    };
    let core = core.clone();
    glib::spawn_future_local(async move {
        let list = gio::spawn_blocking(discover_sources);
        let open = |frozen: Option<capture::Frozen>| {
            {
                let c = &mut *core.borrow_mut();
                c.freezing = false;
                let shot = &mut c.session.shot;
                shot.records = matches!(opens, Opens::Tool | Opens::Recording)
                    && screencast_recorder::supported();
                shot.record = opens == Opens::Recording && shot.records;
                // An app may have asked while the screen was being frozen.
                pictures_only(&c.asked, shot);
                shot.pick = (opens == Opens::Color).then(color_picker::pointer_size);
                shot.sources = ShotSources {
                    camera: shot_setting(screencast_sources::CAMERA_KEY),
                    microphone: shot_setting(screencast_sources::MICROPHONE_KEY),
                    ..Default::default()
                };
                // A lock ends what was asked for before it.
                let ended = opens == Opens::Color && c.picking.is_none();
                let locked = c.session.locked;
                c.session.shot.open = frozen.filter(|_| !locked && !ended).map(Same::new);
            }
            if core.borrow().session.shot.open.is_none() {
                end_requests(&core);
            }
            refresh(&core);
        };
        let listed = |found: Result<ShotSources, _>| {
            let Ok(found) = found else {
                return;
            };
            {
                let sources = &mut core.borrow_mut().session.shot.sources;
                sources.cameras = found.cameras;
                sources.microphones = found.microphones;
                sources.listed = true;
            }
            refresh(&core);
        };
        open_then_list(capture::freeze(bus), list, open, listed).await;
    });
}

fn screenshot(core: &Shared, shot: Shot) {
    match &shot {
        Shot::Pointer(x, y) => {
            if let Some(control) = &mut core.borrow_mut().control {
                let _ = control.move_screenshot_pointer(*x, *y);
            }
            return;
        }
        Shot::Camera(device) => {
            save_shot_setting(screencast_sources::CAMERA_KEY, device);
            core.borrow_mut().session.shot.sources.camera = device.clone();
            return refresh(core);
        }
        Shot::Microphone(device) => {
            save_shot_setting(screencast_sources::MICROPHONE_KEY, device);
            core.borrow_mut().session.shot.sources.microphone = device.clone();
            return refresh(core);
        }
        // Whatever is open by now is not what was copied: a recording finishes when it will.
        Shot::Copied => {
            copied(&mut core.borrow_mut().session);
            return refresh(core);
        }
        _ => {}
    }
    let (open, locked) = {
        let c = &mut *core.borrow_mut();
        c.session.shot.busy = false;
        (c.session.shot.open.take(), c.session.locked)
    };
    if let Shot::Color(color) = shot {
        let picking = core.borrow_mut().picking.take();
        if let Some(done) = picking.filter(|_| !locked) {
            done(Some(color));
        }
        return refresh(core);
    }
    if let Some(frozen) = open
        && !locked
        && shot != Shot::Close
    {
        if let Shot::Record(area, pointer, microphone, webcam) = shot {
            end_requests(core);
            let monitor = monitor_of(&frozen, area);
            refresh(core);
            return record(core, area, pointer, microphone, webcam, monitor);
        }
        hold(core);
        let waiting = core.borrow().asked.take();
        let core = core.clone();
        glib::spawn_future_local(async move {
            let shot = capture::take(frozen, shot).await;
            let file = shot.as_ref().and_then(|t| t.file.clone());
            taken(&core, shot);
            waiting.finish(file);
        });
    } else if shot == Shot::Close {
        end_requests(core);
    }
    refresh(core);
}

/// What `Shot::Copied` changes.
fn copied(session: &mut Session) {
    session.shot.busy = false;
}

/// Opens the tool as soon as the screen is frozen. The recording's sources follow when they are
/// listed: screenshots must not wait for the audio server.
async fn open_then_list<F, L>(
    freeze: impl Future<Output = F>,
    list: impl Future<Output = L>,
    open: impl FnOnce(F),
    listed: impl FnOnce(L),
) {
    open(freeze.await);
    listed(list.await);
}

/// The cameras and microphones plugged in.
fn discover_sources() -> ShotSources {
    let cameras = webcam_camera::cameras()
        .into_iter()
        .map(|(_, name)| (name.clone(), name))
        .collect();
    ShotSources {
        cameras,
        microphones: screencast_sources::list_microphones(),
        ..Default::default()
    }
}

fn monitor_of(frozen: &capture::Frozen, area: Area) -> (Option<String>, (i32, i32), (i32, i32)) {
    let found = frozen.screens.iter().find(|(o, _)| {
        let r = o.rect;
        let (x, y) = (r.x as i32, r.y as i32);
        (x..x + r.w as i32).contains(&area.0) && (y..y + r.h as i32).contains(&area.1)
    });
    found.map_or((None, (0, 0), (area.2, area.3)), |(o, _)| {
        (
            Some(o.name.clone()),
            (o.rect.x as i32, o.rect.y as i32),
            (o.rect.w as i32, o.rect.h as i32),
        )
    })
}

/// Records a part of the desktop, unless the session is locked first.
fn record(
    core: &Shared,
    area: Area,
    pointer: bool,
    microphone: bool,
    webcam: bool,
    monitor: (Option<String>, (i32, i32), (i32, i32)),
) {
    let (recording, mic) = {
        let c = core.borrow();
        (
            c.recording.clone(),
            microphone.then(|| chosen_microphone(&c.session.shot.sources)),
        )
    };
    let saves = crate::lockdown::read().entry_visibility().save_to_disk;
    let webcam_session =
        if webcam && saves && screencast_recorder::supported() && !webcam_bubble::camera_disabled()
        {
            let wanted = shot_setting(screencast_sources::CAMERA_KEY);
            let cameras = webcam_camera::cameras();
            webcam_camera::device(&cameras, &wanted).map(|device| {
                let mut c = core.borrow_mut();
                c.webcam_id = c.webcam_id.wrapping_add(1).max(1);
                SessionWebcam {
                    id: c.webcam_id,
                    device,
                    area,
                    monitor_name: monitor.0,
                    monitor_origin: monitor.1,
                    monitor_size: monitor.2,
                }
            })
        } else {
            None
        };
    if let Some(recording) = recording.filter(|r| !r.in_progress()) {
        core.borrow_mut().pending_webcam = webcam_session;
        recording.set_microphone(mic);
        let core = core.clone();
        recording.begin(area, pointer, move || locked(&core.borrow()) == Some(false));
    }
}

/// Shows the pending webcam bubble once its recording has its button, and drops it when the
/// recording is over or the session locks.
fn follow_webcam(session: &mut Session, pending: &mut Option<SessionWebcam>, live: bool) {
    if session.locked || !live {
        *pending = None;
    }
    session.webcam = pending.clone().filter(|_| session.recording.is_some());
}

/// Puts `path` onto `session.shot.copy` when the file is non-empty and the session is unlocked.
fn prepare_recording_copy(session: &mut Session, path: PathBuf) -> bool {
    if session.locked || !std::fs::metadata(&path).is_ok_and(|file| file.len() > 0) {
        return false;
    }
    let copy = &mut session.shot.copy;
    *copy = (copy.0.wrapping_add(1), Some(CopyShot::File(path)));
    true
}

/// Put a finished recording on the clipboard as a file, if it wrote anything and we are unlocked.
fn copy_recording(core: &Shared, path: PathBuf) {
    if !prepare_recording_copy(&mut core.borrow_mut().session, path) {
        return;
    }
    hold(core);
    refresh(core);
}

fn shot_settings() -> Option<gio::Settings> {
    settings(screencast_sources::SCHEMA).filter(|s| {
        s.settings_schema().is_some_and(|schema| {
            schema.has_key(screencast_sources::CAMERA_KEY)
                && schema.has_key(screencast_sources::MICROPHONE_KEY)
        })
    })
}

fn shot_setting(key: &str) -> String {
    shot_settings()
        .map(|s| s.string(key).into())
        .unwrap_or_default()
}

fn save_shot_setting(key: &str, value: &str) {
    if let Some(s) = shot_settings() {
        report(s.set_string(key, value));
    }
}

/// The source GNOME Settings' Screenshot page or the tool chose, empty when the default applies.
fn chosen_microphone(sources: &ShotSources) -> String {
    let saved = shot_setting(screencast_sources::MICROPHONE_KEY);
    ShotSources::chosen(&sources.microphone_choices(), &saved)
        .0
        .to_owned()
}

/// Keeps the keyboard for the clipboard, but not for long.
fn hold(core: &Shared) {
    core.borrow_mut().session.shot.busy = true;
    let core = core.clone();
    glib::timeout_add_local_once(Duration::from_secs(3), move || {
        core.borrow_mut().session.shot.busy = false;
        refresh(&core);
    });
}

/// Copies a screenshot where that is still to be done, and says that there is one.
fn taken(core: &Shared, taken: Option<Taken>) {
    let Some(Taken { image, file }) = taken else {
        eprintln!("runa-tuna: there is no screenshot");
        core.borrow_mut().session.shot.busy = false;
        return refresh(core);
    };
    {
        let c = &mut *core.borrow_mut();
        let name = match &image {
            Some(_) => None,
            None => file.as_ref().and_then(|f| f.file_name()),
        };
        let body = name.map_or_else(
            || {
                tr_or(
                    "You can paste the image from the clipboard",
                    "You can paste the image from the clipboard.",
                )
            },
            |name| name.to_string_lossy().into_owned(),
        );
        if let Some(image) = image {
            c.session.shot.busy = true;
            let copy = &mut c.session.shot.copy;
            *copy = (
                copy.0.wrapping_add(1),
                Some(CopyShot::Image(Same::new(image))),
            );
        }
        gradia::post_saved(
            &c.own,
            &tr_or("Screen Capture", "Screenshot"),
            &tr_or("Screenshot Captured", "Screenshot captured"),
            &body,
            file.as_deref(),
        );
    }
    refresh(core);
}

fn report(written: Result<(), glib::BoolError>) {
    if let Err(e) = written {
        eprintln!("runa-tuna: a setting was not saved: {e}");
    }
}

/// The windows of an app in the order they are raised in: those on this workspace first, as going to
/// another one switches there, and of each kind the last used first.
fn windows_of(c: &Core, id: &str) -> Vec<u64> {
    let model = c.control.as_ref().map(|c| c.model());
    in_order(model, &c.session.windows, id)
}

fn in_order(model: Option<&ShellModel>, windows: &[Window], app: &str) -> Vec<u64> {
    let own = windows.iter().filter(|w| w.app.as_deref() == Some(app));
    let own = own.map(|w| w.id).collect();
    match model {
        Some(model) => model.raise_order(own),
        None => own,
    }
}

/// Does what was asked for on the dock.
fn use_dock(c: &mut Core, what: dock::Do) {
    let Some(prefs) = c.dock.prefs() else {
        return;
    };
    let focused = c.dock.focused(focused_window(&c.session.windows));
    match what {
        dock::Do::Over(on, over) => c.dock.point(&on, over),
        dock::Do::AtEdge(on, over) => c.dock.point_at_edge(&on, over),
        dock::Do::Leave => c.dock.leave(),
        dock::Do::Open(uri) => {
            c.dock.leave();
            open_place(&uri);
            leave_overview(c);
        }
        dock::Do::Mount(id) => {
            c.dock.leave();
            // It may ask for a passphrase, which needs `core`.
            if let Some((media, volume)) = c.media.clone().zip(dock::volume(&id)) {
                glib::idle_add_local_once(move || media.open(&volume, open_place));
            }
            leave_overview(c);
        }
        dock::Do::Click {
            app,
            middle,
            shift,
            plain,
            at,
        } => {
            let action = match (middle, shift) {
                (false, false) => prefs.click,
                (false, true) => prefs.shift_click,
                (true, false) => prefs.middle_click,
                (true, true) => prefs.shift_middle_click,
            };
            let windows = windows_of(c, &app);
            let press = dock::Press {
                plain,
                overview: c.session.overview,
                urgent: c.dock.urgent(&windows),
            };
            let plan = dock::plan(action, &windows, focused, press);
            if !matches!(plan, Plan::Minimize(_) | Plan::Previews) {
                c.dock.minimized(&windows, false);
            }
            // The windows beside the icon get the keyboard from it, and give it back.
            if plan != Plan::Previews {
                c.dock.leave();
            }
            match plan {
                Plan::Default => open_app(c, &app, true),
                Plan::Launch => open_app(c, &app, false),
                Plan::Activate(window) => {
                    if let Some(control) = c.control.as_mut() {
                        let _ = control.activate_window(window);
                    }
                    leave_overview(c);
                }
                Plan::Minimize(all) => {
                    c.dock.minimized(&all, true);
                    for window in all {
                        if let Some(control) = c.control.as_mut() {
                            let _ = control.window_action(window, WindowAction::Minimize);
                        }
                    }
                }
                Plan::Close(all) => {
                    for window in all {
                        if let Some(control) = c.control.as_mut() {
                            let _ = control.close_window(window);
                        }
                    }
                }
                Plan::Overview => {
                    if !c.session.overview
                        && let Some(control) = c.control.as_mut()
                    {
                        let _ = control.toggle_overview();
                    }
                }
                Plan::Previews => {
                    c.previews = c.previews.wrapping_add(1);
                    let s = &mut c.session;
                    s.launcher.menu = None;
                    s.launcher.previews = Some(dock_previews::Open {
                        id: c.previews,
                        windows: dock_previews::windows(&app, &s.windows),
                        app,
                        at,
                        overview: s.overview,
                    });
                }
            }
        }
        dock::Do::Scroll {
            app: Some(app),
            down,
        } => {
            let windows = windows_of(c, &app);
            if let Some(window) = dock::cycle(&windows, focused, !down)
                && let Some(control) = c.control.as_mut()
            {
                c.dock.minimized(&windows, false);
                let _ = control.activate_window(window);
            }
        }
        dock::Do::Scroll { app: None, down } => {
            let all = &c.session.workspaces;
            let at = all.iter().position(|w| *w == c.session.active_workspace);
            let to = at.and_then(|at| match down {
                true => all.get(at + 1),
                false => all.get(at.checked_sub(1)?),
            });
            if let (Some(to), Some(control)) = (to, c.control.as_mut()) {
                let _ = control.focus_workspace(*to);
            }
        }
    }
}

/// Goes to a window of the app, or starts it. Closes the overview.
fn open_app(c: &mut Core, id: &str, focus: bool) {
    let windows = windows_of(c, id);
    if let Some(window) = windows.first().copied().filter(|_| focus) {
        if let Some(control) = c.control.as_mut() {
            let _ = control.activate_window(window);
        }
    } else if let Some(entry) = c.entries.iter().find(|e| e.app_id == id) {
        match apps::launch(entry) {
            // The pointer says that it is coming, until its window is there.
            Ok(_) => {
                let control = c.control.as_mut();
                _ = control.map(|control| control.begin_startup_sequence(id));
            }
            Err(e) => {
                eprintln!("runa-tuna: {id} did not start: {e}");
                c.own.launch_failed(&entry.name, &e);
            }
        }
    } else {
        eprintln!("runa-tuna: {id} is not installed");
    }
    leave_overview(c);
}

/// What follows an action or a reply of the notification `id`: an app that can't be told of it is
/// opened instead.
fn after_action(c: &mut Core, id: u64, invoked: Result<Invoked, NotificationError>) {
    match invoked {
        Ok(Invoked::Freedesktop) => {}
        Ok(Invoked::Gtk {
            app_id,
            open_app: true,
        }) => open_app(c, &app_id, true),
        Ok(Invoked::Gtk { .. }) => leave_overview(c),
        Err(e) => eprintln!("runa-tuna: notification {id}: {e:?}"),
    }
}

fn leave_overview(c: &mut Core) {
    if c.session.overview
        && let Some(control) = c.control.as_mut()
    {
        let _ = control.toggle_overview();
    }
}

/// The settings app of Tuna Desktop, and the one used where it isn't installed.
pub const TUNA_SETTINGS: &str = "org.tunaos.Settings";
pub const GNOME_SETTINGS: &str = "org.gnome.Settings";

/// Big enough for search results, and for the dash on a screen of twice the density.
fn app_icon(name: &str) -> Option<rune::Pixels> {
    app_icon_in(name, &app_icons::HicolorSizes::scan(&icon_data_dirs()))
}

fn icon_data_dirs() -> Vec<std::path::PathBuf> {
    let mut data_dirs = vec![glib::user_data_dir()];
    data_dirs.extend(glib::system_data_dirs());
    data_dirs
}

fn app_icon_in(name: &str, sizes: &app_icons::HicolorSizes) -> Option<rune::Pixels> {
    let load = |name: &str| adw::icon::picture(name, 96, 2, adw::shell::overview_text());
    app_icons::find(name, load, sizes).map(app_icons::with_mips)
}

/// Lists the applications now and whenever one is installed or removed.
fn watch_apps(core: &Shared) {
    let (found, list) = async_channel::unbounded();
    let load = move || {
        let found = found.clone();
        // Reading and rasterizing a few hundred icons takes a while.
        std::thread::spawn(move || {
            let provider = apps::AppProvider::system();
            let entries = provider.apps().to_vec();
            let sizes = app_icons::HicolorSizes::scan(&icon_data_dirs());
            let mut shown: Vec<App> = entries
                .iter()
                .map(|e| App {
                    id: e.app_id.clone(),
                    name: e.name.clone(),
                    keywords: e.keywords.iter().chain(&e.generic_name).cloned().collect(),
                    icon: e.icon.as_deref().and_then(|name| app_icon_in(name, &sizes)),
                })
                .collect();
            // One Settings is enough: the one the shell opens.
            if shown.iter().any(|a| a.id == TUNA_SETTINGS) {
                shown.retain(|a| a.id != GNOME_SETTINGS);
            }
            shown.sort_by_key(|a| a.name.to_lowercase());
            let classes = launcher::read_classes(&entries);
            let traits = app_filter::traits(&provider);
            let no_icon = app_icon_in("application-x-executable", &sizes);
            let _ = found.send_blocking((provider, entries, classes, traits, shown, no_icon));
        });
    };
    // The theme comes first, for the icons are its.
    let theme = crate::icon_theme::follow(load.clone());
    load();
    // `AppInfoMonitor` says it once, and then waits for GIO's own list to be read again.
    let later = Rc::new(Cell::new(false));
    let monitors: Vec<_> = apps::default_app_dirs()
        .into_iter()
        .map(|dir| {
            let (load, later) = (load.clone(), later.clone());
            PathWatch::new(dir, Interest::Directory, move || {
                if later.replace(true) {
                    return;
                }
                // Installing something changes many files.
                let (load, later) = (load.clone(), later.clone());
                glib::timeout_add_local_once(Duration::from_millis(500), move || {
                    later.set(false);
                    load();
                });
            })
        })
        .collect();
    let core = core.clone();
    glib::spawn_future_local(async move {
        let _keep = (monitors, theme);
        while let Ok((provider, entries, classes, traits, shown, no_icon)) = list.recv().await {
            let c = &mut *core.borrow_mut();
            c.app_traits = traits;
            c.session.blocked = Same::new(c.app_filter.blocked(&c.app_traits));
            let blocked = &c.session.blocked;
            c.launcher.set_apps(entries.clone(), classes, blocked);
            c.entries = entries;
            c.session.apps = Same::new(shown);
            if let Some(control) = c.control.as_mut() {
                control.set_app_resolver(launcher::resolver(provider));
            }
            c.session.no_icon = Same::new(no_icon);
            let core = core.clone();
            glib::idle_add_local_once(move || refresh(&core));
        }
    });
}

/// Leaves out the apps a parent has blocked, from now on and as soon as that changes.
fn watch_app_filter(core: &Shared) {
    let core = core.clone();
    app_filter::watch(move |filter| {
        {
            let c = &mut *core.borrow_mut();
            if c.app_filter == filter {
                return;
            }
            c.app_filter = filter;
            let blocked = Same::new(c.app_filter.blocked(&c.app_traits));
            c.launcher.offer(c.entries.clone(), &blocked);
            // Its rows may no longer be right.
            let menu = &mut c.session.launcher.menu;
            _ = menu.take_if(|menu| blocked.contains(&menu.app));
            c.session.blocked = blocked;
        }
        refresh(&core);
    });
}

/// UPower's aggregate battery. Nothing is shown on a machine without one.
/// The battery from UPower's properties; `None` without one.
fn read_battery(get: impl Fn(&str) -> Option<glib::Variant>) -> Option<Battery> {
    let is = |name| get(name).and_then(|v| v.get::<bool>()) == Some(true);
    let time = |name| get(name).and_then(|v| v.get::<i64>()).unwrap_or(0);
    let percentage = get("Percentage").and_then(|v| v.get::<f64>());
    let known = battery::Battery {
        percentage: percentage.unwrap_or(0.0),
        state: get("State").and_then(|v| v.get::<u32>()).unwrap_or(0),
        time_to_empty: time("TimeToEmpty"),
        time_to_full: time("TimeToFull"),
        charge_threshold: is("ChargeThresholdEnabled"),
    };
    is("IsPresent").then(|| Battery {
        percent: known.percentage.round() as u8,
        icon: known.icon(),
        title: known.title(),
        summary: known.summary(),
        look: Look::of(&known, false),
        gauge: false,
        in_bar: false,
    })
}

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
            let get = |name: &str| device.cached_property(name);
            {
                let c = &mut *core.borrow_mut();
                c.session.battery = read_battery(get);
                c.battery_low = end_session::battery_low(
                    get("IsPresent").and_then(|v| v.get()).unwrap_or(false),
                    get("State").and_then(|v| v.get()).unwrap_or(0),
                    get("Percentage").and_then(|v| v.get()).unwrap_or(100.0),
                );
            }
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

#[cfg(test)]
mod tests {
    use rune::SecretString;

    use super::*;

    fn labels(menu: &WindowMenu) -> Vec<&str> {
        let label = |row: &Option<WindowRow>| row.as_ref().map_or("", |r| r.label);
        menu.rows.iter().map(label).collect()
    }

    #[test]
    fn the_docks_placement_brings_the_dash_back_to_the_primary_monitor() {
        let output = |name: &str, primary| OutputInfo {
            name: name.into(),
            width: 1280,
            height: 800,
            primary,
        };
        let screen = |name: &str, id| Screen {
            name: name.into(),
            target: rune::DisplayTarget::Id(rune::DisplayId::from_raw(id)),
            at: [0.0, 0.0],
        };
        let both = [screen("HEADLESS-1", 1), screen("HEADLESS-2", 2)];
        let (mut dock, mut session) = (Dock::default(), Session::default());
        let mut place = |outputs: &[OutputInfo], screens: &[Screen]| {
            place_docks(&mut dock, &mut session, outputs, screens);
            session.dash_spot().target
        };
        let first = [output("HEADLESS-1", true), output("HEADLESS-2", false)];
        assert_eq!(place(&first, &both), rune::DisplayTarget::Primary);
        assert_eq!(
            place(&[output("HEADLESS-2", true)], &both[1..]),
            both[1].target
        );
        assert_eq!(place(&first, &both), both[0].target);
    }

    #[test]
    fn a_failed_frame_decode_and_an_immediate_redial_are_waits() {
        assert!(would_block(&ControlError::WouldBlock));
        let io = std::io::Error::from(std::io::ErrorKind::WouldBlock);
        assert!(would_block(&ControlError::Io(io)));
        let gone = std::io::Error::from(std::io::ErrorKind::UnexpectedEof);
        assert!(!would_block(&ControlError::Io(gone)));
    }

    #[test]
    fn only_a_hang_up_or_an_unredialable_frame_ends_the_session() {
        let decode = || {
            ControlError::Decode(tuna_shell_control::DecodeError::Truncated {
                expected: 4,
                actual: 0,
            })
        };
        // Closed by a bad frame, redial pending: stay and retry.
        assert!(!link_lost(&decode(), true, true));
        // A bad frame with no socket to redial.
        assert!(link_lost(&decode(), false, false));
        // A hang-up whose redial failed.
        let gone = ControlError::Io(std::io::ErrorKind::UnexpectedEof.into());
        assert!(link_lost(&gone, true, false));
        assert!(!link_lost(&gone, false, false));
    }

    #[test]
    fn a_closed_link_retries_and_a_new_one_is_watched() {
        // Closed wins, also over a changed generation: no watch on a dead fd.
        assert_eq!(link_step(Some(1), Some(1), true), LinkStep::Retry);
        assert_eq!(link_step(Some(1), Some(2), true), LinkStep::Retry);
        // The redial took: the next step watches the new connection.
        assert_eq!(link_step(Some(1), Some(2), false), LinkStep::Rewatch);
        assert_eq!(link_step(None, Some(1), false), LinkStep::Rewatch);
        assert_eq!(link_step(Some(2), Some(2), false), LinkStep::Steady);
        assert_eq!(link_step(Some(2), None, false), LinkStep::Steady);
    }

    #[test]
    fn an_apps_request_leaves_the_tool_without_its_video_switch() {
        let asked = Requests::default();
        let mut tool = capture::Tool {
            records: true,
            record: true,
            ..Default::default()
        };
        pictures_only(&asked, &mut tool);
        assert_eq!((tool.records, tool.record), (true, true), "nobody waits");
        asked.add(Box::new(|_| {}));
        pictures_only(&asked, &mut tool);
        assert_eq!((tool.records, tool.record), (false, false));
    }

    #[test]
    fn the_wallpaper_has_gnomes_menu_on_its_monitor() {
        let output = |name: &str, width, primary| OutputInfo {
            name: name.into(),
            width,
            height: 800,
            primary,
        };
        let outputs = [output("A", 1280, true), output("B", 1920, false)];
        let at = |connector: Option<&str>| {
            let request = BackgroundMenuRequest {
                connector: connector.map(Into::into),
                x: 300,
                y: 200,
            };
            wallpaper_menu(&request, &outputs)
        };
        let menu = at(Some("B"));
        let rows = ["Change Background…", "", "Display Settings", "Settings"];
        assert_eq!(labels(&menu), rows);
        assert_eq!(menu.at, (300.0, 200.0));
        assert_eq!(menu.monitor, Some(("B".into(), (1920.0, 800.0))));
        assert_eq!(at(None).monitor, None);
        let does = menu.rows.iter().flatten().map(|r| r.cmd.clone());
        let panels = ["background", "display", ""].map(Cmd::WallpaperSettings);
        assert_eq!(does.collect::<Vec<_>>(), panels);
    }

    #[test]
    fn a_window_can_float_over_the_strip_and_hide_from_screen_sharing() {
        let menu = |strip_floated, capture_excluded| {
            window_menu(&WindowMenuRequest {
                window: 1,
                x: 0,
                y: 0,
                maximized: false,
                above: false,
                sticky: false,
                workspace_left: false,
                workspace_right: false,
                mosaic_floated: None,
                mosaic_can_toggle: false,
                capture_excluded,
                strip_floated,
            })
        };
        let plain = menu(None, None);
        for own in ["Float", "Tile", "Hide from Screen Sharing"] {
            assert!(!labels(&plain).contains(&own));
        }
        assert!(labels(&menu(Some(false), None)).contains(&"Float"));
        assert!(labels(&menu(Some(true), None)).contains(&"Tile"));
        for excluded in [false, true] {
            let menu = menu(None, Some(excluded));
            let rows: Vec<_> = menu.rows.iter().flatten().collect();
            // Nobody takes a picture of a window that is left out of them.
            assert_eq!(rows[0].enabled, !excluded);
            let hide = rows
                .iter()
                .find(|r| r.label == "Hide from Screen Sharing")
                .unwrap();
            assert_eq!((hide.checked, hide.icon.is_some()), (excluded, excluded));
        }
    }

    /// Files has window 3 on another workspace, used last, and window 5 on this one.
    #[test]
    fn an_app_shows_a_window_on_this_workspace_first() {
        use tuna_shell_host::model::WindowEntry;
        let window = |id, app: &str| Window {
            id,
            title: String::new(),
            app: Some(app.into()),
            focused: false,
        };
        let windows = [window(3, "files"), window(4, "web"), window(5, "files")];
        let mut model = ShellModel::new();
        model.apply_window_list(
            vec![
                WindowEntry::new(3, "away", false).with_workspace(1),
                WindowEntry::new(4, "web", false),
                WindowEntry::new(5, "here", false),
            ],
            vec![0, 1],
        );
        assert_eq!(in_order(Some(&model), &windows, "files"), [5, 3]);
        assert_eq!(model.default_window(), Some(4));
        // With none here it goes to the last used one.
        model.set_active_workspace(2);
        assert_eq!(in_order(Some(&model), &windows, "files"), [3, 5]);
        assert_eq!(model.default_window(), None);
        assert_eq!(in_order(None, &windows, "files"), [3, 5]);
    }

    #[test]
    fn a_sandboxed_window_is_its_flatpaks_app_whatever_it_calls_itself() {
        use tuna_shell_host::model::WindowEntry;
        let mut model = ShellModel::new();
        model.set_app_resolver(|name, sandbox| sandbox.or(name).map(str::to_owned));
        model.apply_window_list(
            vec![
                WindowEntry::new(1, "Claude", false)
                    .with_app_id(Some("com.anthropic.Claude".into())),
            ],
            vec![0],
        );
        let ids = ["com.anthropic.ClaudeDesktop"];
        let shown =
            |model: &ShellModel| dock_app(model, 1, |name| crate::session::match_app(name, &ids));
        assert_eq!(shown(&model).as_deref(), Some("com.anthropic.Claude"));
        model.set_sandboxes([(1, ids[0].to_owned())].into());
        assert_eq!(shown(&model).as_deref(), Some(ids[0]));
    }

    #[test]
    fn an_app_icon_comes_with_its_smaller_sizes() {
        let bare = rune::Pixels::from_rgba(192, 192, vec![255; 192 * 192 * 4]);
        let icon = app_icons::with_mips(bare);
        assert_eq!(icon.size(), (192, 192));
        // A decoded image, which carries mips, keeps no bare bytes.
        assert!(icon.rgba().is_empty());
    }

    #[test]
    fn an_answer_does_not_overtake_commands() {
        let context = glib::MainContext::new();
        let heard = Rc::<RefCell<Vec<String>>>::default();
        let (commands, answers) = (async_channel::unbounded(), async_channel::unbounded());
        let settle = || while context.iteration(false) {};
        context
            .with_thread_default(|| {
                let (cmd, answer) = (heard.clone(), heard.clone());
                listen(
                    commands.1,
                    answers.1,
                    move |c| cmd.borrow_mut().push(format!("{c:?}")),
                    move |a| answer.borrow_mut().push(format!("{a:?}")),
                );
                // Both wait now.
                settle();
                let unlock = || Answer::Unlock(0, SecretString::from("hunter2").into());
                for cmd in [Cmd::ShowPrompt(true), Cmd::Displays, Cmd::LockAgain] {
                    commands.0.try_send(cmd).unwrap();
                }
                answers.0.try_send(unlock()).unwrap();
                settle();
                commands.0.try_send(Cmd::Refuse(3)).unwrap();
                settle();
                answers.0.try_send(unlock()).unwrap();
                settle();
            })
            .unwrap();
        let unlock = "Unlock(0, Typed(<redacted>))";
        assert_eq!(
            *heard.borrow(),
            [
                "ShowPrompt(true)",
                "Displays",
                "LockAgain",
                unlock,
                "Refuse(3)",
                unlock
            ]
        );
    }

    #[test]
    fn a_refresh_before_the_recording_starts_keeps_the_webcam_bubble() {
        let _one = crate::test_dispatch_guard();
        let recording = Recording::new(Rc::new(|_, _| {}), || {}, |_| {});
        let mut session = Session::default();
        let asked = SessionWebcam {
            id: 1,
            device: "/dev/video0".into(),
            area: (0, 0, 1280, 800),
            monitor_name: None,
            monitor_origin: (0, 0),
            monitor_size: (1280, 800),
        };
        let mut pending = Some(asked.clone());
        recording.begin((0, 0, 1280, 800), false, || true);

        // Anything may refresh while the tool is still going away.
        session.recording = recording.seconds();
        follow_webcam(&mut session, &mut pending, recording.live());
        assert_eq!(pending.as_ref(), Some(&asked));
        assert_eq!(session.webcam, None, "no bubble before the button");

        session.recording = Some(0);
        follow_webcam(&mut session, &mut pending, recording.live());
        assert_eq!(session.webcam, Some(asked));

        recording.stop();
        session.recording = recording.seconds();
        follow_webcam(&mut session, &mut pending, recording.live());
        assert_eq!((session.webcam, pending), (None, None));
    }

    /// A recording can finish while the tool is open for something else.
    #[test]
    fn a_finished_copy_leaves_an_open_tool_open() {
        let mut session = Session::default();
        session.shot.busy = true;
        session.shot.open = Some(Same::new(capture::Frozen {
            screens: Vec::new(),
            windows: Vec::new(),
        }));
        copied(&mut session);
        assert!(session.shot.open.is_some());
        assert!(!session.shot.busy);
    }

    /// A wedged audio server must not keep Print Screen from showing the tool.
    #[test]
    fn the_tool_opens_while_the_sources_are_still_being_listed() {
        let context = glib::MainContext::new();
        let opened = Rc::new(Cell::new(None));
        let seen = opened.clone();
        context.spawn_local(open_then_list(
            std::future::ready(7),
            std::future::pending::<()>(),
            move |frozen| seen.set(Some(frozen)),
            |()| {},
        ));
        while context.iteration(false) {}
        assert_eq!(opened.get(), Some(7));
    }

    #[test]
    fn recording_copy_requires_non_empty_file_and_unlocked_session() {
        let mut session = Session::default();
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.webm");
        assert!(!prepare_recording_copy(&mut session, missing));
        assert!(session.shot.copy.1.is_none());

        let empty = dir.path().join("empty.webm");
        std::fs::write(&empty, b"").unwrap();
        assert!(!prepare_recording_copy(&mut session, empty));
        assert!(session.shot.copy.1.is_none());

        let video = dir.path().join("recording.webm");
        std::fs::write(&video, b"webm-data").unwrap();
        session.locked = true;
        assert!(!prepare_recording_copy(&mut session, video.clone()));
        assert!(session.shot.copy.1.is_none());

        session.locked = false;
        assert!(prepare_recording_copy(&mut session, video.clone()));
        assert_eq!(session.shot.copy.1, Some(CopyShot::File(video)));
    }
}
