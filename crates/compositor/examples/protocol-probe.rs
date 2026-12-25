//! Proof client for the Mutter 51 protocols of #364/#588: each subcommand
//! drives one protocol as a real client of the running session
//! (`$WAYLAND_DISPLAY`) and exits nonzero with `FAIL <why>` on stderr
//! when the session does not behave as Mutter 51 does.
//!
//! - `xdg-wm-base-7 --state FILE`: a version 7 bind sees a maximized
//!   window tiled and constrained on every edge; a version 6 bind of the
//!   same request sees the tiled states only.
//! - `xdg-foreign-v1 --state FILE`: a zxdg_exporter_v1 handle (GTK 3)
//!   imports through zxdg_importer_v2 (the portal) and parents its dialog;
//!   revoking the export destroys the import and the parent; a v2 handle
//!   imports through v1; an unknown v1 handle is destroyed.
//! - `wl-fixes`: wl_fixes 1 destroys a second registry and the connection
//!   carries on.
//! - `wl-seat-10 --state FILE`: maps a window with a version 10 and a
//!   version 9 wl_keyboard and prints `ready` once focused; the proof holds
//!   a real letter key and lets go. The version 10 keyboard is told rate 0
//!   and hears `repeated` keys until the release and none after it; the
//!   version 9 one is told the seat's rate and hears the press and the
//!   release alone, as Mutter 51 sends them.
//! - `background-blur-clone --state FILE`: a clear window over a subsurface
//!   of bars, the window's left half a blur region, held for the overview.
//! - `background-blur --state FILE`: ext_background_effect_manager_v1
//!   offers blur; a maximized window of one-pixel stripes is mapped with a
//!   clear window above it whose whole surface is a blur region. Prints
//!   `ready` and keeps both open until killed; the proof samples pixels.
//! - `syncobj-unoffered`: without a timeline-syncobj renderer device no
//!   client finds wp_linux_drm_syncobj_manager_v1 (Mutter 51 creates the
//!   global only after its device checks pass).
//! - `xwayland-grab INSTANCE CLASS --state FILE` (an X11 client on
//!   `$DISPLAY`, the session's Xwayland): maps a window with that
//!   WM_CLASS, waits until the compositor focuses it, takes
//!   `XGrabKeyboard` (rootless Xwayland turns that into
//!   zwp_xwayland_keyboard_grab_v1), prints `grabbed WINDOW` and then one
//!   `press KEYCODE` / `release KEYCODE` line per key it receives until
//!   killed; the proof presses keys and reads the compositor's verdict.
//! - `xwayland-grab-lock INSTANCE CLASS --state FILE`: the same with an
//!   override-redirect window, which waits to be shown, not focused: it
//!   gets keys only while `xwayland-allow-grabs` locks focus on it.
//! - `text-input-v2 --state FILE`: with GNOME's on-screen keyboard enabled,
//!   a zwp_text_input_manager_v3 version 2 field enabled alone opens no
//!   keyboard; show_input_panel+commit opens the shell's keyboard,
//!   hide_input_panel+commit closes it while the field keeps focus, and
//!   show_input_panel opens it again; set_available_actions with 'none'
//!   raises invalid_action.
//! - `toplevel-drag --state FILE`: maps a window and prints `ready`; on
//!   the next real button press in it, starts a client drag-and-drop with
//!   a new toplevel attached through xdg_toplevel_drag_v1 at offset
//!   (30, 15) and prints `dragging`. The proof moves the pointer and reads
//!   the attached window's place; on release (no drop target) the source
//!   must hear `dnd_drop_performed` and then `cancelled`, as Mutter 51
//!   sends them. Prints `dropped` and keeps the window 5 s for the proof.
//!   With `--maximized` the pressed window itself, shown and maximized, is
//!   attached instead, at the offset of the press.
//! - `viewporter --state FILE`: wp_viewporter shows the green right half of
//!   a red and green buffer at another size; the window takes that size.
//!   Mutter's viewport_exists, bad_value and out_of_buffer errors are
//!   raised. Prints `ready` and keeps the window until killed; the proof
//!   samples pixels.
//! - `fractional-scale --expect N --state FILE`: a window is told the
//!   preferred scale N (120ths) and draws one-pixel stripes at that scale
//!   under a viewport of its logical size. Prints `ready` and keeps the
//!   window until killed; the proof checks that no stripe was resampled.
//! - `frame-pacing`: five updates committed at once behind wp_fifo_v1
//!   barriers are each presented, in order, on CLOCK_MONOTONIC; without
//!   barriers the last supersedes the others, whose feedback is discarded.
//! - `idle-inhibit --state FILE`: an inhibitor on a shown window keeps the
//!   session from going idle (ext-idle-notify, a one second timeout) while
//!   input-only idleness still passes; it lapses while its window is
//!   minimized and ends when destroyed.
//! - `xdg-dialog --state FILE`: a modal dialog keeps the focus its parent
//!   asks for and dims it, until it is no longer modal; a second
//!   xdg_dialog for a toplevel raises already_used.
//! - `activation --state FILE`: a token from the focused client with an
//!   input serial focuses another client's window, once; one without a
//!   serial, or from a client without focus, makes it demand attention.
//!
//! `--state` names the compositor state file (`TUNA_COMPOSITOR_STATE`),
//! read for window parents and mapping and the keyboard layer.
use std::{
    collections::HashMap,
    io::Write,
    os::fd::{AsFd, AsRawFd},
    path::{Path, PathBuf},
    process::exit,
    time::{Duration, Instant},
};

use wayland_client::{
    protocol::{
        wl_buffer::WlBuffer,
        wl_callback::{self, WlCallback},
        wl_compositor::WlCompositor,
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::{DndAction, WlDataDeviceManager},
        wl_data_offer::WlDataOffer,
        wl_data_source::{self, WlDataSource},
        wl_fixes::WlFixes,
        wl_keyboard::{self, WlKeyboard},
        wl_pointer::{self, WlPointer},
        wl_region::WlRegion,
        wl_registry::{self, WlRegistry},
        wl_seat::WlSeat,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_subcompositor::WlSubcompositor,
        wl_subsurface::WlSubsurface,
        wl_surface::WlSurface,
    },
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1::{self, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::ExtIdleNotifierV1,
};
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::ZwpTextInputManagerV3,
    zwp_text_input_v3::{self, ZwpTextInputV3},
};
use wayland_protocols::wp::{
    fifo::v1::client::{wp_fifo_manager_v1::WpFifoManagerV1, wp_fifo_v1::WpFifoV1},
    fractional_scale::v1::client::{
        wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        wp_fractional_scale_v1::{self, WpFractionalScaleV1},
    },
    idle_inhibit::zv1::client::{
        zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1,
        zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
    },
    presentation_time::client::{
        wp_presentation::{self, WpPresentation},
        wp_presentation_feedback::{self, WpPresentationFeedback},
    },
    viewporter::client::{
        wp_viewport::{self, WpViewport},
        wp_viewporter::{self, WpViewporter},
    },
};
use wayland_protocols::xdg::activation::v1::client::{
    xdg_activation_token_v1::{self, XdgActivationTokenV1},
    xdg_activation_v1::XdgActivationV1,
};
use wayland_protocols::xdg::dialog::v1::client::{
    xdg_dialog_v1::XdgDialogV1,
    xdg_wm_dialog_v1::{self, XdgWmDialogV1},
};
use wayland_protocols::xdg::foreign::{
    zv1::client::{
        zxdg_exported_v1::{self, ZxdgExportedV1},
        zxdg_exporter_v1::ZxdgExporterV1,
        zxdg_imported_v1::{self, ZxdgImportedV1},
        zxdg_importer_v1::ZxdgImporterV1,
    },
    zv2::client::{
        zxdg_exported_v2::{self, ZxdgExportedV2},
        zxdg_exporter_v2::ZxdgExporterV2,
        zxdg_imported_v2::{self, ZxdgImportedV2},
        zxdg_importer_v2::ZxdgImporterV2,
    },
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};
use wayland_protocols::xdg::toplevel_drag::v1::client::{
    xdg_toplevel_drag_manager_v1::XdgToplevelDragManagerV1, xdg_toplevel_drag_v1::XdgToplevelDragV1,
};

const DEADLINE: Duration = Duration::from_secs(10);
/// How long `hold` keeps its windows for a gate to look at and then kill.
const HOLD: Duration = Duration::from_secs(120);
const MAXIMIZED: u32 = 1;

fn fail(why: impl std::fmt::Display) -> ! {
    eprintln!("FAIL {why}");
    exit(1);
}

/// How a window's buffer is filled.
#[derive(Clone, Copy)]
enum Fill {
    Solid(u32),
    /// One-pixel black and white vertical stripes.
    Stripes,
    /// Eight-pixel black and white vertical bars, which still show as
    /// bars in a scaled window clone.
    Bars,
    /// Left half red, right half green.
    Halves,
    /// Fully transparent.
    Clear,
}

struct Window {
    surface: WlSurface,
    top: XdgToplevel,
    fill: Fill,
    default_size: (i32, i32),
    /// The buffer's own size where a viewport sets the window's.
    buffer_size: Option<(i32, i32)>,
    pending_size: (i32, i32),
    pending_states: Vec<u32>,
    /// Every configure as (states, size), in arrival order.
    configures: Vec<(Vec<u32>, (i32, i32))>,
}

#[derive(Default)]
struct Probe {
    globals: HashMap<String, (u32, u32)>,
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    windows: Vec<Window>,
    /// Export handles by export tag.
    handles: HashMap<u32, String>,
    /// Import tags the compositor destroyed.
    destroyed_imports: Vec<u32>,
    blur_capabilities: Option<u32>,
    /// The text input got `enter`, and `leave` after it.
    text_input_entered: bool,
    text_input_left: bool,
    synced: bool,
    /// wl_keyboard.repeat_info as (binding version, rate, delay).
    repeat_info: Vec<(u32, i32, i32)>,
    /// wl_keyboard.key as (binding version, key, state).
    keys: Vec<(u32, u32, wl_keyboard::KeyState)>,
    /// The pointer in the surface it is on.
    pointer: (f64, f64),
    /// The serial of the last pointer button press.
    press_serial: Option<u32>,
    /// The drag source's events, by name, in arrival order.
    source_events: Vec<&'static str>,
    /// The serial of the last keyboard enter.
    enter_serial: Option<u32>,
    /// The last activation token issued.
    token: Option<String>,
    /// wp_fractional_scale_v1's preferred scale, in 120ths.
    preferred_scale: Option<u32>,
    /// wp_presentation's clock id.
    clock_id: Option<u32>,
    /// Presentation feedback by tag, in arrival order: the presentation
    /// time, or `None` when discarded.
    feedback: Vec<(u32, Option<Duration>)>,
    /// Whether each idle notification, by tag, is idle now.
    idle: HashMap<u32, bool>,
}

impl Probe {
    fn global(&self, interface: &str, version: u32) -> u32 {
        match self.globals.get(interface) {
            Some(&(name, v)) if v >= version => name,
            Some(&(_, v)) => fail(format!("{interface} is version {v}, need {version}")),
            None => fail(format!("{interface} is not advertised")),
        }
    }
}

struct Client {
    conn: Connection,
    queue: EventQueue<Probe>,
    probe: Probe,
    registry: WlRegistry,
}

impl Client {
    fn connect() -> Self {
        let conn = Connection::connect_to_env().unwrap_or_else(|e| fail(e));
        let queue = conn.new_event_queue();
        let registry = conn.display().get_registry(&queue.handle(), ());
        let mut client = Client {
            conn,
            queue,
            probe: Probe::default(),
            registry,
        };
        client.roundtrip();
        let compositor = client.probe.global("wl_compositor", 4);
        let shm = client.probe.global("wl_shm", 1);
        let qh = client.queue.handle();
        client.probe.compositor = Some(client.registry.bind(compositor, 4, &qh, ()));
        client.probe.shm = Some(client.registry.bind(shm, 1, &qh, ()));
        client
    }

    fn qh(&self) -> QueueHandle<Probe> {
        self.queue.handle()
    }

    fn bind<I: Proxy + 'static>(&self, interface: &str, version: u32) -> I
    where
        Probe: Dispatch<I, ()>,
    {
        let name = self.probe.global(interface, version);
        self.registry.bind(name, version, &self.qh(), ())
    }

    fn roundtrip(&mut self) {
        self.queue
            .roundtrip(&mut self.probe)
            .unwrap_or_else(|e| fail(format!("protocol error: {e}")));
    }

    /// Dispatch until `done` holds or the deadline passes.
    fn until(&mut self, what: &str, done: impl FnMut(&Probe) -> bool) {
        self.until_within(DEADLINE, what, done);
    }

    fn until_within(&mut self, limit: Duration, what: &str, mut done: impl FnMut(&Probe) -> bool) {
        let end = Instant::now() + limit;
        loop {
            self.queue
                .dispatch_pending(&mut self.probe)
                .unwrap_or_else(|e| fail(format!("protocol error: {e}")));
            if done(&self.probe) {
                return;
            }
            if Instant::now() >= end {
                fail(format!("timed out waiting for {what}"));
            }
            let _ = self.queue.flush();
            if let Some(guard) = self.queue.prepare_read() {
                let mut fd = libc::pollfd {
                    fd: guard.connection_fd().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: one valid pollfd for the duration of the call.
                if unsafe { libc::poll(&mut fd, 1, 100) } > 0 {
                    let _ = guard.read();
                }
            }
        }
    }

    /// A toplevel bound through `wm`, drawn at each configure.
    fn window(&mut self, wm: &XdgWmBase, app_id: &str, fill: Fill, size: (i32, i32)) -> usize {
        let qh = self.qh();
        let index = self.probe.windows.len();
        let surface = self
            .probe
            .compositor
            .as_ref()
            .unwrap()
            .create_surface(&qh, ());
        let xdg = wm.get_xdg_surface(&surface, &qh, index);
        let top = xdg.get_toplevel(&qh, index);
        top.set_app_id(app_id.into());
        top.set_title(app_id.into());
        self.probe.windows.push(Window {
            surface: surface.clone(),
            top,
            fill,
            default_size: size,
            buffer_size: None,
            pending_size: (0, 0),
            pending_states: Vec::new(),
            configures: Vec::new(),
        });
        surface.commit();
        self.until("the first configure", |p| {
            !p.windows[index].configures.is_empty()
        });
        index
    }
}

fn sync(client: &mut Client) {
    client.probe.synced = false;
    client.conn.display().sync(&client.qh(), ());
    client.until("a sync", |p| p.synced);
}

fn buffer(probe: &Probe, qh: &QueueHandle<Probe>, fill: Fill, (w, h): (i32, i32)) -> WlBuffer {
    let mut file = tempfile::tempfile().unwrap_or_else(|e| fail(e));
    let mut row = Vec::with_capacity(w as usize * 4);
    for x in 0..w {
        let pixel: u32 = match fill {
            Fill::Solid(color) => color,
            Fill::Stripes if x % 2 == 0 => 0xff00_0000,
            Fill::Stripes => 0xffff_ffff,
            Fill::Bars if (x / 8) % 2 == 0 => 0xff00_0000,
            Fill::Bars => 0xffff_ffff,
            Fill::Halves if x < w / 2 => 0xffe0_1b24,
            Fill::Halves => 0xff33_d17a,
            Fill::Clear => 0,
        };
        row.extend_from_slice(&pixel.to_ne_bytes());
    }
    for _ in 0..h {
        file.write_all(&row).unwrap_or_else(|e| fail(e));
    }
    let pool = probe
        .shm
        .as_ref()
        .unwrap()
        .create_pool(file.as_fd(), w * h * 4, qh, ());
    let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, qh, ());
    pool.destroy();
    buffer
}

/// Draw and commit window `index` at `size`, or at its own buffer size.
fn draw(probe: &Probe, qh: &QueueHandle<Probe>, index: usize, size: (i32, i32)) {
    let window = &probe.windows[index];
    let size = window.buffer_size.unwrap_or(size);
    let buffer = buffer(probe, qh, window.fill, size);
    window.surface.attach(Some(&buffer), 0, 0);
    window.surface.damage_buffer(0, 0, size.0, size.1);
    window.surface.commit();
}

/// The compositor's state, once the file is readable.
fn session_state(state: &Path) -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(state).ok()?;
    serde_json::from_str(&text).ok()
}

/// `app_id`'s window record in `session`, once it is mapped.
fn window_of(session: &serde_json::Value, app_id: &str) -> Option<serde_json::Value> {
    session["windows"]
        .as_array()?
        .iter()
        .find(|w| w["app_id"] == app_id)
        .cloned()
}

/// Wait until `check` accepts the state file, dispatching `clients`
/// meanwhile; on timeout fail with `check`'s last complaint.
fn await_session(
    clients: &mut [&mut Client],
    state: &Path,
    what: &str,
    check: impl Fn(&serde_json::Value) -> Result<(), String>,
) -> serde_json::Value {
    let end = Instant::now() + DEADLINE;
    loop {
        for client in clients.iter_mut() {
            let _ = client.queue.flush();
            if let Some(guard) = client.queue.prepare_read() {
                let mut fd = libc::pollfd {
                    fd: guard.connection_fd().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: one valid pollfd for the duration of the call.
                if unsafe { libc::poll(&mut fd, 1, 0) } > 0 {
                    let _ = guard.read();
                }
            }
            client
                .queue
                .dispatch_pending(&mut client.probe)
                .unwrap_or_else(|e| fail(format!("protocol error: {e}")));
        }
        let complaint = match session_state(state) {
            Some(session) => match check(&session) {
                Ok(()) => return session,
                Err(complaint) => complaint,
            },
            None => "the state file is unreadable".to_owned(),
        };
        if Instant::now() >= end {
            fail(format!("timed out waiting for {what}; {complaint}"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Wait until the state file says `check` of `app_id`'s window record,
/// dispatching `clients` meanwhile.
fn await_state(
    clients: &mut [&mut Client],
    state: &Path,
    app_id: &str,
    what: &str,
    check: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    let session = await_session(clients, state, what, |session| {
        match window_of(session, app_id) {
            Some(window) if check(&window) => Ok(()),
            window => Err(format!("{app_id} is {window:?}")),
        }
    });
    window_of(&session, app_id).unwrap()
}

/// The edge states of a configure: tiled 5-8 and constrained 10-13.
fn edges(states: &[u32]) -> Vec<u32> {
    let mut edges: Vec<u32> = states
        .iter()
        .copied()
        .filter(|s| (5..=13).contains(s) && *s != 9)
        .collect();
    edges.sort_unstable();
    edges
}

fn maximized_edges(version: u32, app_id: &str) -> Vec<u32> {
    let mut client = Client::connect();
    let wm: XdgWmBase = client.bind("xdg_wm_base", version);
    let index = client.window(&wm, app_id, Fill::Solid(0xff25_3040), (320, 200));
    client.probe.windows[index].top.set_maximized();
    client.until("the maximized configure", |p| {
        p.windows[index]
            .configures
            .iter()
            .any(|(states, _)| states.contains(&MAXIMIZED))
    });
    let (states, _) = client.probe.windows[index]
        .configures
        .iter()
        .rev()
        .find(|(states, _)| states.contains(&MAXIMIZED))
        .unwrap()
        .clone();
    client.probe.windows[index].top.destroy();
    client.roundtrip();
    edges(&states)
}

fn xdg_wm_base_7() {
    // Mutter 51: META_XDG_WM_BASE_VERSION 7; fill_states sends the
    // constrained states only to version 7 resources.
    let seven = maximized_edges(7, "tuna-probe-wm-base-7");
    if seven != [5, 6, 7, 8, 10, 11, 12, 13] {
        fail(format!(
            "a version 7 maximized window's edge states are {seven:?}, want tiled and constrained on all four edges"
        ));
    }
    println!("ok version 7: maximized is tiled and constrained on every edge {seven:?}");
    let six = maximized_edges(6, "tuna-probe-wm-base-6");
    if six != [5, 6, 7, 8] {
        fail(format!(
            "a version 6 maximized window's edge states are {six:?}, want the tiled states alone"
        ));
    }
    println!("ok version 6: maximized is tiled on every edge, with no constrained state {six:?}");
}

fn parent_is(window: &serde_json::Value, parent: Option<&serde_json::Value>) -> bool {
    match parent {
        Some(parent) => window["parent_window_id"] == parent["id"],
        None => window["parent_window_id"].is_null(),
    }
}

fn xdg_foreign_v1(state: &Path) {
    // Mutter 51 (meta-wayland-legacy-xdg-foreign.c) shares v2's handle
    // table: GTK 3 exports with v1, the portal imports with v2.
    let mut gtk3 = Client::connect();
    let mut portal = Client::connect();
    let exporter_v1: ZxdgExporterV1 = gtk3.bind("zxdg_exporter_v1", 1);
    let importer_v1: ZxdgImporterV1 = gtk3.bind("zxdg_importer_v1", 1);
    let exporter_v2: ZxdgExporterV2 = portal.bind("zxdg_exporter_v2", 1);
    let importer_v2: ZxdgImporterV2 = portal.bind("zxdg_importer_v2", 1);
    let wm_app: XdgWmBase = gtk3.bind("xdg_wm_base", 1);
    let wm_dialog: XdgWmBase = portal.bind("xdg_wm_base", 1);
    let app_id = "tuna-probe-foreign-app";
    let dialog_id = "tuna-probe-foreign-dialog";
    let app = gtk3.window(&wm_app, app_id, Fill::Solid(0xff35_84e4), (360, 240));
    let dialog = portal.window(&wm_dialog, dialog_id, Fill::Solid(0xffe0_1b24), (240, 160));
    let app_record = await_state(
        &mut [&mut gtk3, &mut portal],
        state,
        app_id,
        "the app to map",
        |_| true,
    );
    let dialog_record = await_state(
        &mut [&mut gtk3, &mut portal],
        state,
        dialog_id,
        "the dialog to map",
        |_| true,
    );

    // v1 export, v2 import.
    let app_surface = gtk3.probe.windows[app].surface.clone();
    let exported = exporter_v1.export(&app_surface, &gtk3.qh(), 1);
    gtk3.until("the v1 export handle", |p| p.handles.contains_key(&1));
    let handle = gtk3.probe.handles[&1].clone();
    let dialog_surface = portal.probe.windows[dialog].surface.clone();
    let imported = importer_v2.import_toplevel(handle.clone(), &portal.qh(), 1);
    imported.set_parent_of(&dialog_surface);
    await_state(
        &mut [&mut gtk3, &mut portal],
        state,
        dialog_id,
        "the v2 import of a v1 handle to parent the dialog",
        |w| parent_is(w, Some(&app_record)),
    );
    if !portal.probe.destroyed_imports.is_empty() {
        fail("the v2 import of a live v1 handle was destroyed");
    }
    println!("ok a zxdg_exporter_v1 handle imported through zxdg_importer_v2 parents the dialog");

    // Revoking the export destroys the import and its parent
    // (meta_wayland_xdg_exported_destroy).
    exported.destroy();
    gtk3.roundtrip();
    portal.until("the revoked import's destroyed", |p| {
        p.destroyed_imports.contains(&1)
    });
    await_state(
        &mut [&mut gtk3, &mut portal],
        state,
        dialog_id,
        "the revoked import to unparent the dialog",
        |w| parent_is(w, None),
    );
    println!("ok revoking the v1 export destroys the v2 import and unparents the dialog");

    // v2 export, v1 import; destroying the import unparents.
    let _exported = exporter_v2.export_toplevel(&dialog_surface, &portal.qh(), 2);
    portal.until("the v2 export handle", |p| p.handles.contains_key(&2));
    let handle = portal.probe.handles[&2].clone();
    let imported = importer_v1.import(handle, &gtk3.qh(), 2);
    imported.set_parent_of(&app_surface);
    await_state(
        &mut [&mut gtk3, &mut portal],
        state,
        app_id,
        "the v1 import of a v2 handle to parent the app",
        |w| parent_is(w, Some(&dialog_record)),
    );
    imported.destroy();
    await_state(
        &mut [&mut gtk3, &mut portal],
        state,
        app_id,
        "the destroyed v1 import to unparent the app",
        |w| parent_is(w, None),
    );
    println!("ok a zxdg_exporter_v2 handle imported through zxdg_importer_v1 parents, and its destruction unparents");

    // An unknown handle is destroyed at once.
    let _unknown = importer_v1.import("not-a-handle".into(), &gtk3.qh(), 3);
    gtk3.until("the unknown v1 import's destroyed", |p| {
        p.destroyed_imports.contains(&3)
    });
    println!("ok an unknown v1 handle's import is destroyed");
}

fn wl_fixes() {
    // Mutter 51 (meta-wayland-fixes.c): destroy_registry destroys the
    // registry resource.
    let mut client = Client::connect();
    let fixes: WlFixes = client.bind("wl_fixes", 1);
    let doomed = client.conn.display().get_registry(&client.qh(), ());
    sync(&mut client);
    fixes.destroy_registry(&doomed);
    sync(&mut client);
    sync(&mut client);
    fixes.destroy();
    client.roundtrip();
    // The surviving registry still binds.
    let _wm: XdgWmBase = client.bind("xdg_wm_base", 1);
    client.roundtrip();
    println!("ok wl_fixes 1 destroyed a registry and the connection carries on");
}

fn wl_seat_10(state: &Path) {
    // Mutter 51 (meta-wayland-keyboard.c): notify_key_repeat_for_resource
    // tells a version 10 keyboard rate 0, and broadcast_key sends it the
    // seat's repeats as `repeated`, skipping older keyboards.
    use wl_keyboard::KeyState::{Pressed, Released, Repeated};
    let mut client = Client::connect();
    let ten: WlSeat = client.bind("wl_seat", 10);
    let name = client.probe.global("wl_seat", 10);
    let nine: WlSeat = client.registry.bind(name, 9, &client.qh(), ());
    let _ten = ten.get_keyboard(&client.qh(), ());
    let _nine = nine.get_keyboard(&client.qh(), ());
    let wm: XdgWmBase = client.bind("xdg_wm_base", 1);
    let app_id = "tuna-probe-wl-seat";
    let index = client.window(&wm, app_id, Fill::Solid(0xff25_3040), (320, 200));
    let window = await_state(
        &mut [&mut client],
        state,
        app_id,
        "the window to map",
        |_| true,
    )["id"]
        .clone();
    await_session(&mut [&mut client], state, "the window to focus", |s| {
        if s["focused"] == window {
            Ok(())
        } else {
            Err(format!("focus is {}", s["focused"]))
        }
    });
    let told = |p: &Probe, version: u32| -> Option<(i32, i32)> {
        p.repeat_info
            .iter()
            .rev()
            .find(|(v, ..)| *v == version)
            .map(|(_, rate, delay)| (*rate, *delay))
    };
    if told(&client.probe, 10) != Some((0, 0)) {
        fail(format!(
            "a version 10 keyboard's repeat_info is {:?}, want rate 0 and delay 0",
            told(&client.probe, 10)
        ));
    }
    let rate = match told(&client.probe, 9) {
        Some((rate, _)) if rate > 0 => rate,
        info => fail(format!(
            "a version 9 keyboard's repeat_info is {info:?}, want the seat's rate"
        )),
    };
    client.probe.keys.clear();
    println!("ready");
    let _ = std::io::stdout().flush();
    client.until("a held key's release", |p| {
        p.keys
            .iter()
            .any(|(version, _, state)| *version == 10 && *state == Released)
    });
    // A repeat after the release would be a stuck key.
    pause(&mut client, Duration::from_secs(1));
    let heard = |version: u32| -> Vec<(u32, wl_keyboard::KeyState)> {
        client
            .probe
            .keys
            .iter()
            .filter(|(v, ..)| *v == version)
            .map(|(_, key, state)| (*key, *state))
            .collect()
    };
    let old = heard(9);
    let key = match old[..] {
        [(down, Pressed), (up, Released)] if down == up => down,
        _ => fail(format!(
            "a version 9 keyboard heard {old:?}, want one press and one release"
        )),
    };
    let new = heard(10);
    let repeats = new.len().saturating_sub(2);
    if repeats < 3
        || new[0] != (key, Pressed)
        || new[new.len() - 1] != (key, Released)
        || new[1..new.len() - 1].iter().any(|k| *k != (key, Repeated))
    {
        fail(format!(
            "a version 10 keyboard heard {new:?}, want the press, three or more repeats and the release"
        ));
    }
    println!(
        "ok wl_seat 10: rate 0 and {repeats} repeats of the held key; version 9 is told rate {rate} and hears none"
    );
    client.probe.windows[index].top.destroy();
    client.roundtrip();
}

fn background_blur(state: &Path) {
    let mut client = Client::connect();
    let manager: ExtBackgroundEffectManagerV1 = client.bind("ext_background_effect_manager_v1", 1);
    client.until("the background effect capabilities", |p| {
        p.blur_capabilities.is_some()
    });
    let caps = client.probe.blur_capabilities.unwrap();
    if caps & u32::from(ext_background_effect_manager_v1::Capability::Blur) == 0 {
        fail(format!("capabilities {caps:#x} do not offer blur"));
    }
    println!("ok ext_background_effect_manager_v1 offers blur");
    let wm: XdgWmBase = client.bind("xdg_wm_base", 1);
    let stripes = client.window(&wm, "tuna-probe-blur-stripes", Fill::Stripes, (640, 480));
    client.probe.windows[stripes].top.set_maximized();
    client.until("the stripes to maximize", |p| {
        p.windows[stripes]
            .configures
            .iter()
            .any(|(states, _)| states.contains(&MAXIMIZED))
    });
    await_state(
        &mut [&mut client],
        state,
        "tuna-probe-blur-stripes",
        "the stripes to map",
        |_| true,
    );
    let qh = client.qh();
    let surface = client
        .probe
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let effect = manager.get_background_effect(&surface, &qh, ());
    let region: WlRegion = client
        .probe
        .compositor
        .as_ref()
        .unwrap()
        .create_region(&qh, ());
    region.add(0, 0, i32::MAX, i32::MAX);
    effect.set_blur_region(Some(&region));
    region.destroy();
    let index = client.probe.windows.len();
    let xdg = wm.get_xdg_surface(&surface, &qh, index);
    let top = xdg.get_toplevel(&qh, index);
    top.set_app_id("tuna-probe-blur-frost".into());
    top.set_title("tuna-probe-blur-frost".into());
    client.probe.windows.push(Window {
        surface: surface.clone(),
        top,
        fill: Fill::Clear,
        default_size: (240, 160),
        buffer_size: None,
        pending_size: (0, 0),
        pending_states: Vec::new(),
        configures: Vec::new(),
    });
    surface.commit();
    await_state(
        &mut [&mut client],
        state,
        "tuna-probe-blur-frost",
        "the frost window to map",
        |_| true,
    );
    hold(&mut client)
}

/// A clear window over a subsurface of bars below it, the left half of the
/// window a blur region: overview previews never overlap, so what a clone
/// blurs has to be in the window itself.
fn background_blur_clone(state: &Path) {
    const SIZE: (i32, i32) = (480, 320);
    let mut client = Client::connect();
    let manager: ExtBackgroundEffectManagerV1 = client.bind("ext_background_effect_manager_v1", 1);
    let subcompositor: WlSubcompositor = client.bind("wl_subcompositor", 1);
    client.until("the background effect capabilities", |p| {
        p.blur_capabilities.is_some()
    });
    let wm: XdgWmBase = client.bind("xdg_wm_base", 1);
    let index = client.window(&wm, "tuna-probe-blur-clone", Fill::Clear, SIZE);
    let surface = client.probe.windows[index].surface.clone();
    let qh = client.qh();
    let compositor = client.probe.compositor.clone().unwrap();
    let below = compositor.create_surface(&qh, ());
    let subsurface = subcompositor.get_subsurface(&below, &surface, &qh, ());
    subsurface.place_below(&surface);
    below.attach(Some(&buffer(&client.probe, &qh, Fill::Bars, SIZE)), 0, 0);
    below.commit();
    let effect = manager.get_background_effect(&surface, &qh, ());
    let region: WlRegion = compositor.create_region(&qh, ());
    region.add(0, 0, SIZE.0 / 2, SIZE.1);
    effect.set_blur_region(Some(&region));
    region.destroy();
    surface.commit();
    await_state(
        &mut [&mut client],
        state,
        "tuna-probe-blur-clone",
        "the window to map",
        |_| true,
    );
    hold(&mut client)
}

fn syncobj_unoffered() {
    let client = Client::connect();
    if let Some((_, version)) = client.probe.globals.get("wp_linux_drm_syncobj_manager_v1") {
        fail(format!(
            "wp_linux_drm_syncobj_manager_v1 v{version} is offered on a renderer without timeline syncobjs"
        ));
    }
    println!("ok wp_linux_drm_syncobj_manager_v1 is not offered");
}

/// The compositor's state file as JSON.
#[cfg(feature = "xwayland")]
fn state_json(state: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&std::fs::read_to_string(state).ok()?).ok()
}

/// An X11 client grabbing the keyboard as a remote viewer does:
/// `XGrabKeyboard` on its focused window. Whether the grab holds the
/// compositor's shortcuts is the compositor's decision; this reports the
/// keys the window receives.
#[cfg(feature = "xwayland")]
fn xwayland_grab(state: &Path, instance: &str, class: &str, unmanaged: bool) {
    use smithay::reexports::x11rb::{
        connection::Connection,
        protocol::{
            xproto::{
                AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, GrabMode, GrabStatus,
                PropMode, WindowClass,
            },
            Event,
        },
        wrapper::ConnectionExt as _,
        CURRENT_TIME,
    };
    let (conn, screen) = smithay::reexports::x11rb::connect(None)
        .unwrap_or_else(|e| fail(format!("cannot reach the session's Xwayland: {e}")));
    fn x(what: &str, e: &dyn std::fmt::Display) -> ! {
        fail(format!("X11 {what}: {e}"))
    }
    let root = &conn.setup().roots[screen];
    let window = conn.generate_id().unwrap_or_else(|e| x("id", &e));
    conn.create_window(
        root.root_depth,
        window,
        root.root,
        0,
        0,
        320,
        200,
        0,
        WindowClass::INPUT_OUTPUT,
        root.root_visual,
        &CreateWindowAux::new()
            .background_pixel(0x253040)
            .override_redirect(u32::from(unmanaged))
            .event_mask(EventMask::KEY_PRESS | EventMask::KEY_RELEASE),
    )
    .unwrap_or_else(|e| x("create_window", &e));
    conn.change_property8(
        PropMode::REPLACE,
        window,
        AtomEnum::WM_CLASS,
        AtomEnum::STRING,
        format!("{instance}\0{class}\0").as_bytes(),
    )
    .unwrap_or_else(|e| x("WM_CLASS", &e));
    conn.change_property8(
        PropMode::REPLACE,
        window,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        format!("Tuna Grab Probe {class}").as_bytes(),
    )
    .unwrap_or_else(|e| x("WM_NAME", &e));
    conn.map_window(window)
        .unwrap_or_else(|e| x("map_window", &e));
    conn.flush().unwrap_or_else(|e| x("flush", &e));
    // Xwayland asks for the grab only for the surface holding keyboard
    // focus, as a viewer grabs once the user clicked into it. An
    // override-redirect window never takes focus; it grabs once shown.
    let end = Instant::now() + DEADLINE;
    loop {
        let ready = state_json(state).is_some_and(|json| {
            if unmanaged {
                return json["x11_unmanaged"].as_array().is_some_and(|windows| {
                    windows
                        .iter()
                        .any(|w| w["x11_window_id"] == window && w["shown"] == true)
                });
            }
            json["windows"].as_array().is_some_and(|windows| {
                windows
                    .iter()
                    .any(|w| w["app_id"] == class && json["focused"] == w["id"])
            })
        });
        if ready {
            break;
        }
        if Instant::now() >= end {
            fail(format!("{class}'s X11 window never took focus or showed"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let grab = conn
        .grab_keyboard(
            false,
            window,
            CURRENT_TIME,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
        )
        .unwrap_or_else(|e| x("grab_keyboard", &e))
        .reply()
        .unwrap_or_else(|e| x("grab_keyboard reply", &e));
    if grab.status != GrabStatus::SUCCESS {
        fail(format!("XGrabKeyboard answered {:?}", grab.status));
    }
    println!("grabbed {window}");
    let _ = std::io::stdout().flush();
    loop {
        match conn.wait_for_event() {
            Ok(Event::KeyPress(key)) => println!("press {}", key.detail),
            Ok(Event::KeyRelease(key)) => println!("release {}", key.detail),
            Ok(_) => continue,
            Err(e) => x("connection", &e),
        }
        let _ = std::io::stdout().flush();
    }
}

/// The shell's on-screen keyboard layer (`tuna-osk`): its rectangle while
/// mapped.
fn osk_rect(session: &serde_json::Value) -> Option<serde_json::Value> {
    session["layers"]
        .as_array()?
        .iter()
        .find(|layer| layer["namespace"] == "tuna-osk")
        .map(|layer| layer["rect"].clone())
}

/// The field's window still holds keyboard and input-method focus.
fn field_focused(session: &serde_json::Value, window: &serde_json::Value) -> Result<(), String> {
    if session["focused"] != *window {
        return Err(format!(
            "focus is {}, not the field's window {window}",
            session["focused"]
        ));
    }
    if session["text_input"].is_null() {
        return Err("the field has no input-method focus".into());
    }
    Ok(())
}

/// Dispatch `client` for `period`.
fn pause(client: &mut Client, period: Duration) {
    let end = Instant::now() + period;
    client.until("a pause", move |_| Instant::now() >= end);
}

/// Wait until the shell's keyboard is `shown` (slid in: one rectangle for
/// half a second) or gone, the field keeping its focus throughout; the
/// seconds it took from `since`, at most two as in G-OSK-SHOW.
fn await_keyboard(
    client: &mut Client,
    state: &Path,
    field: &serde_json::Value,
    shown: bool,
    since: Instant,
) -> f64 {
    let what = if shown {
        "the keyboard to show"
    } else {
        "the keyboard to hide"
    };
    await_session(&mut [&mut *client], state, what, |session| {
        field_focused(session, field)?;
        match osk_rect(session) {
            Some(rect) if shown && rect[3].as_i64() >= Some(100) => Ok(()),
            None if !shown => Ok(()),
            rect => Err(format!("the keyboard layer is {rect:?}")),
        }
    });
    let took = since.elapsed().as_secs_f64();
    if took > 2.0 {
        fail(format!("{what} took {took:.3}s"));
    }
    if shown {
        let mut last = session_state(state).and_then(|s| osk_rect(&s));
        for _ in 0..20 {
            pause(client, Duration::from_millis(500));
            let session = session_state(state).unwrap_or_default();
            field_focused(&session, field).unwrap_or_else(|why| fail(why));
            let rect = osk_rect(&session);
            if rect.is_some() && rect == last {
                return took;
            }
            last = rect;
        }
        fail(format!("the keyboard never settled (last {last:?})"));
    }
    took
}

fn text_input_v2(state: &Path) {
    // Mutter 51: META_ZWP_TEXT_INPUT_V3_VERSION 2; text_input_commit_state
    // sets the input panel ON or OFF from the show_input_panel or
    // hide_input_panel before commit, and GNOME's keyboard opens or closes
    // (keyboard.js `_onKeyboardStateChanged`) while the field keeps focus.
    let mut client = Client::connect();
    let seat: WlSeat = client.bind("wl_seat", 1);
    let manager: ZwpTextInputManagerV3 = client.bind("zwp_text_input_manager_v3", 2);
    let wm: XdgWmBase = client.bind("xdg_wm_base", 1);
    let app_id = "tuna-probe-text-input";
    let index = client.window(&wm, app_id, Fill::Solid(0xffff_ffff), (480, 240));
    let field = await_state(
        &mut [&mut client],
        state,
        app_id,
        "the field to map",
        |_| true,
    )["id"]
        .clone();
    await_session(&mut [&mut client], state, "the field to take focus", |s| {
        if s["focused"] == field {
            Ok(())
        } else {
            Err(format!("focus is {}", s["focused"]))
        }
    });
    let text_input: ZwpTextInputV3 = manager.get_text_input(&seat, &client.qh(), ());
    client.until("text-input enter", |p| p.text_input_entered);

    // Focusing the field (GTK's enable) gives it input-method focus and
    // asks for no panel.
    text_input.enable();
    text_input.set_content_type(
        zwp_text_input_v3::ContentHint::None,
        zwp_text_input_v3::ContentPurpose::Normal,
    );
    text_input.commit();
    await_session(&mut [&mut client], state, "input-method focus", |s| {
        field_focused(s, &field)
    });
    pause(&mut client, Duration::from_millis(1500));
    if let Some(rect) = session_state(state).and_then(|s| osk_rect(&s)) {
        fail(format!(
            "focusing the field alone opened the keyboard at {rect}"
        ));
    }

    // show_input_panel: input-panel ON at commit, the keyboard opens.
    text_input.show_input_panel();
    text_input.commit();
    let opened = await_keyboard(&mut client, state, &field, true, Instant::now());
    // hide_input_panel: input-panel OFF at commit, the keyboard closes at
    // once and the field keeps its focus.
    text_input.hide_input_panel();
    text_input.commit();
    let closed = await_keyboard(&mut client, state, &field, false, Instant::now());
    if client.probe.text_input_left {
        fail("hiding the input panel took the field's text-input focus");
    }
    // A valid action set is taken; show_input_panel opens it again.
    text_input.set_available_actions(
        u32::from(zwp_text_input_v3::Action::Submit)
            .to_ne_bytes()
            .to_vec(),
    );
    text_input.show_input_panel();
    text_input.commit();
    let reopened = await_keyboard(&mut client, state, &field, true, Instant::now());
    println!(
        "ok zwp_text_input_manager_v3 2: show_input_panel opened the keyboard in {opened:.3}s, hide_input_panel closed it in {closed:.3}s with the field focused, show_input_panel opened it again in {reopened:.3}s"
    );

    // Mutter's text_input_set_available_actions: 'none' is invalid.
    let mut actions = Client::connect();
    let seat: WlSeat = actions.bind("wl_seat", 1);
    let manager: ZwpTextInputManagerV3 = actions.bind("zwp_text_input_manager_v3", 2);
    let bad: ZwpTextInputV3 = manager.get_text_input(&seat, &actions.qh(), ());
    bad.set_available_actions(
        u32::from(zwp_text_input_v3::Action::None)
            .to_ne_bytes()
            .to_vec(),
    );
    let _ = actions.queue.roundtrip(&mut actions.probe);
    match actions.conn.protocol_error() {
        Some(error)
            if error.object_interface == "zwp_text_input_v3"
                && error.code == u32::from(zwp_text_input_v3::Error::InvalidAction) =>
        {
            println!("ok set_available_actions([none]) raised zwp_text_input_v3.invalid_action");
        }
        raised => fail(format!(
            "set_available_actions([none]) raised {raised:?}, not zwp_text_input_v3.invalid_action"
        )),
    }

    text_input.destroy();
    client.probe.windows[index].top.destroy();
    client.roundtrip();
}

fn toplevel_drag(state: &Path) {
    // Mutter 51 (meta-wayland-toplevel-drag.c): a toplevel attached to a
    // client drag follows the pointer at its offset, shown under it when
    // attached before it maps; release without a target sends
    // dnd_drop_performed, then cancelled.
    let mut client = Client::connect();
    let manager: XdgToplevelDragManagerV1 = client.bind("xdg_toplevel_drag_manager_v1", 1);
    let seat: WlSeat = client.bind("wl_seat", 5);
    let devices: WlDataDeviceManager = client.bind("wl_data_device_manager", 3);
    let wm: XdgWmBase = client.bind("xdg_wm_base", 1);
    let qh = client.qh();
    let _pointer = seat.get_pointer(&qh, ());
    let device = devices.get_data_device(&seat, &qh, ());
    let tabs = client.window(
        &wm,
        "tuna-probe-drag-tabs",
        Fill::Solid(0xff35_84e4),
        (480, 320),
    );
    await_state(
        &mut [&mut client],
        state,
        "tuna-probe-drag-tabs",
        "the tab strip to map",
        |_| true,
    );
    println!("ready");
    client.until("a button press in the tab strip", |p| {
        p.press_serial.is_some()
    });
    let serial = client.probe.press_serial.unwrap();
    let source = devices.create_data_source(&qh, ());
    source.offer("application/x-tuna-probe-tab".into());
    source.set_actions(DndAction::Move);
    let drag = manager.get_xdg_toplevel_drag(&source, &qh, ());
    // The detached tab: attached before it maps, as browsers do.
    let surface = client
        .probe
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let index = client.probe.windows.len();
    let xdg = wm.get_xdg_surface(&surface, &qh, index);
    let top = xdg.get_toplevel(&qh, index);
    top.set_app_id("tuna-probe-drag-tab".into());
    top.set_title("tuna-probe-drag-tab".into());
    client.probe.windows.push(Window {
        surface: surface.clone(),
        top: top.clone(),
        fill: Fill::Solid(0xffe0_1b24),
        default_size: (240, 160),
        buffer_size: None,
        pending_size: (0, 0),
        pending_states: Vec::new(),
        configures: Vec::new(),
    });
    drag.attach(&top, 30, 15);
    let origin = client.probe.windows[tabs].surface.clone();
    device.start_drag(Some(&source), &origin, None, serial);
    surface.commit();
    await_state(
        &mut [&mut client],
        state,
        "tuna-probe-drag-tab",
        "the attached tab to map",
        |_| true,
    );
    finish_toplevel_drag(&mut client, &drag);
}

fn toplevel_drag_maximized(state: &Path) {
    // Mutter 51 (meta-window-drag.c, update_move): a maximized window
    // attached to a client drag stays put until the pointer has gone six
    // drag thresholds vertically from the attach offset.
    const APP_ID: &str = "tuna-probe-drag-shake";
    let mut client = Client::connect();
    let manager: XdgToplevelDragManagerV1 = client.bind("xdg_toplevel_drag_manager_v1", 1);
    let seat: WlSeat = client.bind("wl_seat", 5);
    let devices: WlDataDeviceManager = client.bind("wl_data_device_manager", 3);
    let wm: XdgWmBase = client.bind("xdg_wm_base", 1);
    let qh = client.qh();
    let _pointer = seat.get_pointer(&qh, ());
    let device = devices.get_data_device(&seat, &qh, ());
    let index = client.window(&wm, APP_ID, Fill::Solid(0xff35_84e4), (480, 320));
    await_state(
        &mut [&mut client],
        state,
        APP_ID,
        "the window to map at its own size",
        |w| w["layout"] == "Floating" && w["rect"][2] == 480 && w["rect"][3] == 320,
    );
    let top = client.probe.windows[index].top.clone();
    top.set_maximized();
    client.until("the maximized configure", |p| {
        p.windows[index]
            .configures
            .iter()
            .any(|(states, _)| states.contains(&MAXIMIZED))
    });
    // Drawn at the size it was told, so the press lands on it anywhere.
    await_state(
        &mut [&mut client],
        state,
        APP_ID,
        "the window to be shown maximized",
        |w| {
            w["layout"] == "Maximized"
                && w["buffer_rect"].is_array()
                && w["buffer_rect"] == w["rect"]
        },
    );
    println!("ready");
    client.until("a button press in the window", |p| p.press_serial.is_some());
    let serial = client.probe.press_serial.unwrap();
    let (x, y) = client.probe.pointer;
    let source = devices.create_data_source(&qh, ());
    source.offer("application/x-tuna-probe-tab".into());
    source.set_actions(DndAction::Move);
    let drag = manager.get_xdg_toplevel_drag(&source, &qh, ());
    let origin = client.probe.windows[index].surface.clone();
    device.start_drag(Some(&source), &origin, None, serial);
    // Shown already: attached once its drag has started.
    drag.attach(&top, x as i32, y as i32);
    client.roundtrip();
    finish_toplevel_drag(&mut client, &drag);
}

/// Print `dragging`, wait for the release over nothing and what the source
/// hears of it, print `dropped` and keep the windows 5 s for the proof.
fn finish_toplevel_drag(client: &mut Client, drag: &XdgToplevelDragV1) {
    println!("dragging");
    let _ = std::io::stdout().flush();
    let end = Instant::now() + Duration::from_secs(60);
    while !client.probe.source_events.contains(&"cancelled")
        && !client.probe.source_events.contains(&"dnd_finished")
    {
        if Instant::now() >= end {
            fail(format!(
                "the drag never ended; source heard {:?}",
                client.probe.source_events
            ));
        }
        let _ = client.queue.flush();
        if let Some(guard) = client.queue.prepare_read() {
            let mut fd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid pollfd for the duration of the call.
            if unsafe { libc::poll(&mut fd, 1, 100) } > 0 {
                let _ = guard.read();
            }
        }
        client
            .queue
            .dispatch_pending(&mut client.probe)
            .unwrap_or_else(|e| fail(format!("protocol error: {e}")));
    }
    if client.probe.source_events != ["dnd_drop_performed", "cancelled"] {
        fail(format!(
            "a release without a target sent {:?}, want dnd_drop_performed then cancelled",
            client.probe.source_events
        ));
    }
    println!("ok release without a target: dnd_drop_performed, then cancelled");
    println!("dropped");
    let _ = std::io::stdout().flush();
    let hold = Instant::now() + Duration::from_secs(5);
    while Instant::now() < hold {
        let _ = client.queue.flush();
        let _ = client.queue.dispatch_pending(&mut client.probe);
        std::thread::sleep(Duration::from_millis(50));
    }
    drag.destroy();
    client.roundtrip();
}

/// `client` must have been disconnected with `interface`'s error `code`.
fn expect_error(mut client: Client, interface: &str, code: u32, what: &str) {
    let _ = client.queue.roundtrip(&mut client.probe);
    match client.conn.protocol_error() {
        Some(error) if error.object_interface == interface && error.code == code => {
            println!("ok {what} raised {interface} error {code}");
        }
        raised => fail(format!(
            "{what} raised {raised:?}, not {interface} error {code}"
        )),
    }
}

/// Print `ready` and keep the windows open until killed, `HOLD` at most.
fn hold(client: &mut Client) -> ! {
    println!("ready");
    let _ = std::io::stdout().flush();
    client.until_within(HOLD, "the gate to kill this client", |_| false);
    unreachable!("until_within fails at its limit")
}

/// Wait until `app_id`'s window is `size` in the session.
fn await_size(client: &mut Client, state: &Path, app_id: &str, (w, h): (i32, i32)) {
    await_state(
        &mut [client],
        state,
        app_id,
        &format!("the window to be its viewport's {w}x{h}"),
        |window| window["rect"][2] == w && window["rect"][3] == h,
    );
}

fn viewporter(state: &Path) {
    // Mutter 51 (meta-wayland-viewporter.c).
    let bare = || {
        let client = Client::connect();
        let viewporter: WpViewporter = client.bind("wp_viewporter", 1);
        let surface = client
            .probe
            .compositor
            .as_ref()
            .unwrap()
            .create_surface(&client.qh(), ());
        let viewport = viewporter.get_viewport(&surface, &client.qh(), ());
        (client, viewporter, surface, viewport)
    };
    let (client, viewporter, surface, _viewport) = bare();
    viewporter.get_viewport(&surface, &client.qh(), ());
    expect_error(
        client,
        "wp_viewporter",
        wp_viewporter::Error::ViewportExists.into(),
        "a second viewport",
    );
    let (client, _viewporter, _surface, viewport) = bare();
    viewport.set_destination(0, 100);
    expect_error(
        client,
        "wp_viewport",
        wp_viewport::Error::BadValue.into(),
        "a zero destination",
    );

    let app_id = "tuna-probe-viewport";
    let map = || {
        let mut client = Client::connect();
        let viewporter: WpViewporter = client.bind("wp_viewporter", 1);
        let wm: XdgWmBase = client.bind("xdg_wm_base", 1);
        let index = client.window(&wm, app_id, Fill::Halves, (320, 200));
        let surface = client.probe.windows[index].surface.clone();
        let viewport = viewporter.get_viewport(&surface, &client.qh(), ());
        client.probe.windows[index].buffer_size = Some((320, 200));
        (client, index, viewport)
    };
    let (client, index, viewport) = map();
    viewport.set_source(200.0, 0.0, 200.0, 200.0);
    viewport.set_destination(480, 300);
    draw(&client.probe, &client.qh(), index, (0, 0));
    expect_error(
        client,
        "wp_viewport",
        wp_viewport::Error::OutOfBuffer.into(),
        "a source past the buffer's edge",
    );

    let (mut client, index, viewport) = map();
    viewport.set_source(160.0, 0.0, 160.0, 200.0);
    viewport.set_destination(480, 300);
    draw(&client.probe, &client.qh(), index, (0, 0));
    await_size(&mut client, state, app_id, (480, 300));
    println!("ok a 160x200 source of a 320x200 buffer makes a 480x300 window");
    hold(&mut client);
}

fn fractional_scale(state: &Path, expect: u32) {
    let mut client = Client::connect();
    let viewporter: WpViewporter = client.bind("wp_viewporter", 1);
    let scales: WpFractionalScaleManagerV1 = client.bind("wp_fractional_scale_manager_v1", 1);
    let wm: XdgWmBase = client.bind("xdg_wm_base", 1);
    let app_id = "tuna-probe-fractional";
    // A multiple of 8 each way is a whole number of pixels at every
    // scale GNOME offers in quarters.
    let size = (400, 240);
    let index = client.window(&wm, app_id, Fill::Stripes, size);
    let surface = client.probe.windows[index].surface.clone();
    let _scale = scales.get_fractional_scale(&surface, &client.qh(), ());
    client.until("the preferred scale", |p| p.preferred_scale == Some(expect));
    println!("ok wp_fractional_scale_v1 prefers {expect}/120");
    let scaled = |v: i32| v * expect as i32 / 120;
    let viewport = viewporter.get_viewport(&surface, &client.qh(), ());
    viewport.set_destination(size.0, size.1);
    client.probe.windows[index].buffer_size = Some((scaled(size.0), scaled(size.1)));
    draw(&client.probe, &client.qh(), index, size);
    await_state(
        &mut [&mut client],
        state,
        app_id,
        "the scaled buffer",
        |window| window["rect"][2] == size.0 && window["rect"][3] == size.1,
    );
    hold(&mut client);
}

/// The compositor's presentation clock now.
fn monotonic() -> Duration {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `now` is a valid timespec to write to.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
}

fn frame_pacing() {
    const UPDATES: u32 = 5;
    let mut client = Client::connect();
    let presentation: WpPresentation = client.bind("wp_presentation", 2);
    let fifos: WpFifoManagerV1 = client.bind("wp_fifo_manager_v1", 1);
    let wm: XdgWmBase = client.bind("xdg_wm_base", 1);
    let size = (320, 200);
    let index = client.window(&wm, "tuna-probe-pacing", Fill::Solid(0xff35_84e4), size);
    client.until("the presentation clock", |p| p.clock_id.is_some());
    if client.probe.clock_id != Some(libc::CLOCK_MONOTONIC as u32) {
        fail(format!(
            "the presentation clock is {:?}, not CLOCK_MONOTONIC",
            client.probe.clock_id
        ));
    }
    let surface = client.probe.windows[index].surface.clone();
    // Focus and the map animation settle before frames are counted.
    pause(&mut client, Duration::from_secs(1));

    // Several updates in one flush: `barrier` paces them.
    let burst = |client: &mut Client, barrier: Option<&WpFifoV1>| {
        client.probe.feedback.clear();
        let start = monotonic();
        for tag in 0..UPDATES {
            presentation.feedback(&surface, &client.qh(), tag);
            if let Some(fifo) = barrier {
                fifo.wait_barrier();
                fifo.set_barrier();
            }
            draw(&client.probe, &client.qh(), index, size);
        }
        client.until("feedback for every update", |p| {
            p.feedback.len() == UPDATES as usize
        });
        (start, std::mem::take(&mut client.probe.feedback))
    };

    let (_, free) = burst(&mut client, None);
    let shown: Vec<u32> = free
        .iter()
        .filter(|(_, at)| at.is_some())
        .map(|(tag, _)| *tag)
        .collect();
    if shown != [UPDATES - 1] {
        fail(format!(
            "without fifo, updates {shown:?} of {UPDATES} committed at once were presented, want the last alone"
        ));
    }
    println!("ok without fifo the last update supersedes the others, whose feedback is discarded");

    let fifo = fifos.get_fifo(&surface, &client.qh(), ());
    let (start, paced) = burst(&mut client, Some(&fifo));
    let end = monotonic();
    let mut last = start;
    for (want, (tag, at)) in paced.iter().enumerate() {
        match at {
            Some(at) if *tag == want as u32 && *at > last && *at <= end => last = *at,
            _ => fail(format!(
                "behind fifo barriers the feedback was {paced:?} between {start:?} and {end:?}, want every update presented in order, each later than the one before"
            )),
        }
    }
    println!(
        "ok behind fifo barriers each of {UPDATES} updates is presented in turn on CLOCK_MONOTONIC"
    );
}

fn idle_inhibit(state: &Path) {
    const ORDINARY: u32 = 0;
    const INPUT_ONLY: u32 = 1;
    let is_idle = |p: &Probe, tag| p.idle.get(&tag) == Some(&true);
    let mut client = Client::connect();
    let seat: WlSeat = client.bind("wl_seat", 1);
    let notifier: ExtIdleNotifierV1 = client.bind("ext_idle_notifier_v1", 2);
    let inhibitors: ZwpIdleInhibitManagerV1 = client.bind("zwp_idle_inhibit_manager_v1", 1);
    let wm: XdgWmBase = client.bind("xdg_wm_base", 1);
    let app_id = "tuna-probe-idle";
    let index = client.window(&wm, app_id, Fill::Solid(0xff25_3040), (320, 200));
    await_state(
        &mut [&mut client],
        state,
        app_id,
        "the window to map",
        |_| true,
    );
    let _ordinary = notifier.get_idle_notification(1000, &seat, &client.qh(), ORDINARY);
    client.until("the untouched session to go idle", |p| is_idle(p, ORDINARY));

    let surface = client.probe.windows[index].surface.clone();
    let inhibitor = inhibitors.create_inhibitor(&surface, &client.qh(), ());
    client.until("the inhibitor to end idleness", |p| !is_idle(p, ORDINARY));
    let _input = notifier.get_input_idle_notification(1000, &seat, &client.qh(), INPUT_ONLY);
    client.until("input-only idleness", |p| is_idle(p, INPUT_ONLY));
    pause(&mut client, Duration::from_secs(2));
    if is_idle(&client.probe, ORDINARY) {
        fail("the session went idle under a shown window's inhibitor");
    }
    println!("ok a shown window's inhibitor keeps the session from going idle");

    // The inhibitor lapses while its surface is not shown.
    client.probe.windows[index].top.set_minimized();
    client.until("a minimized window's inhibitor to lapse", |p| {
        is_idle(p, ORDINARY)
    });
    println!("ok a minimized window's inhibitor lapses");

    // Another window's inhibitor holds, and its destruction ends it.
    inhibitor.destroy();
    let other = client.window(
        &wm,
        "tuna-probe-idle-other",
        Fill::Solid(0xff25_3040),
        (320, 200),
    );
    let surface = client.probe.windows[other].surface.clone();
    let inhibitor = inhibitors.create_inhibitor(&surface, &client.qh(), ());
    client.until("the second inhibitor to end idleness", |p| {
        !is_idle(p, ORDINARY)
    });
    inhibitor.destroy();
    client.until("the session to go idle without inhibitors", |p| {
        is_idle(p, ORDINARY)
    });
    println!("ok destroying the inhibitor lets the session go idle");
}

/// An activation token from `client`, with its keyboard-enter serial when
/// `serial`.
fn mint(client: &mut Client, seat: &WlSeat, activation: &XdgActivationV1, serial: bool) -> String {
    client.probe.token = None;
    let token = activation.get_activation_token(&client.qh(), ());
    if serial {
        let serial = client
            .probe
            .enter_serial
            .unwrap_or_else(|| fail("the client never got keyboard focus"));
        token.set_serial(serial, seat);
    }
    token.commit();
    client.until("an activation token", |p| p.token.is_some());
    token.destroy();
    client.probe.token.take().unwrap()
}

/// Wait until the window `id` has focus.
fn await_focus(clients: &mut [&mut Client], state: &Path, id: &serde_json::Value, what: &str) {
    await_session(clients, state, what, |session| {
        if session["focused"] == *id {
            Ok(())
        } else {
            Err(format!("focus is {}, not {id}", session["focused"]))
        }
    });
}

/// `id` must keep focus for a second.
fn focus_stays(clients: &mut [&mut Client], state: &Path, id: &serde_json::Value, what: &str) {
    for _ in 0..10 {
        for client in clients.iter_mut() {
            pause(client, Duration::from_millis(100));
        }
        let focused = session_state(state).map(|s| s["focused"].clone());
        if focused.as_ref().is_some_and(|f| f != id) {
            fail(format!("{what}: focus went to {focused:?} from {id}"));
        }
    }
}

fn xdg_dialog(state: &Path) {
    let mut twice = Client::connect();
    let wm: XdgWmBase = twice.bind("xdg_wm_base", 1);
    let dialogs: XdgWmDialogV1 = twice.bind("xdg_wm_dialog_v1", 1);
    let index = twice.window(&wm, "tuna-probe-dialog-twice", Fill::Clear, (240, 160));
    let top = twice.probe.windows[index].top.clone();
    dialogs.get_xdg_dialog(&top, &twice.qh(), ());
    dialogs.get_xdg_dialog(&top, &twice.qh(), ());
    expect_error(
        twice,
        "xdg_wm_dialog_v1",
        xdg_wm_dialog_v1::Error::AlreadyUsed.into(),
        "a second xdg_dialog",
    );

    let mut client = Client::connect();
    let seat: WlSeat = client.bind("wl_seat", 1);
    let _keyboard = seat.get_keyboard(&client.qh(), ());
    let activation: XdgActivationV1 = client.bind("xdg_activation_v1", 1);
    let dialogs: XdgWmDialogV1 = client.bind("xdg_wm_dialog_v1", 1);
    let wm: XdgWmBase = client.bind("xdg_wm_base", 1);
    let parent_id = "tuna-probe-dialog-parent";
    let child_id = "tuna-probe-dialog-child";
    let parent = client.window(&wm, parent_id, Fill::Solid(0xff35_84e4), (480, 320));
    let parent_record = await_state(&mut [&mut client], state, parent_id, "the parent", |_| true);
    let child = client.window(&wm, child_id, Fill::Solid(0xffe0_1b24), (240, 160));
    let child_top = client.probe.windows[child].top.clone();
    child_top.set_parent(Some(&client.probe.windows[parent].top));
    let dialog = dialogs.get_xdg_dialog(&child_top, &client.qh(), ());
    dialog.set_modal();
    client.probe.windows[child].surface.commit();
    let child_record = await_state(&mut [&mut client], state, child_id, "the dialog", |w| {
        parent_is(w, Some(&parent_record))
    });
    let dimmed = |session: &serde_json::Value| {
        session["modal_dim"]["parents"]
            .as_array()
            .is_some_and(|parents| {
                parents
                    .iter()
                    .any(|p| p["parent"] == parent_record["id"] && p["dimmed"] == true)
            })
    };
    await_session(&mut [&mut client], state, "the parent to dim", |session| {
        if dimmed(session) {
            Ok(())
        } else {
            Err(format!("modal_dim is {}", session["modal_dim"]))
        }
    });
    await_focus(
        &mut [&mut client],
        state,
        &child_record["id"],
        "the dialog's focus",
    );
    client.until("the dialog's keyboard enter", |p| p.enter_serial.is_some());

    let parent_surface = client.probe.windows[parent].surface.clone();
    let token = mint(&mut client, &seat, &activation, true);
    activation.activate(token, &parent_surface);
    focus_stays(
        &mut [&mut client],
        state,
        &child_record["id"],
        "activating a modal dialog's parent",
    );
    println!("ok a modal dialog dims its parent and keeps the focus the parent asks for");

    dialog.unset_modal();
    client.probe.windows[child].surface.commit();
    await_session(
        &mut [&mut client],
        state,
        "the parent to undim",
        |session| {
            if dimmed(session) {
                Err(format!("modal_dim is {}", session["modal_dim"]))
            } else {
                Ok(())
            }
        },
    );
    let token = mint(&mut client, &seat, &activation, true);
    activation.activate(token, &parent_surface);
    await_focus(
        &mut [&mut client],
        state,
        &parent_record["id"],
        "the parent of a dialog no longer modal to take focus",
    );
    println!("ok once the dialog is not modal its parent undims and takes focus");
}

fn activation(state: &Path) {
    // Mutter 51 (meta-wayland-activation.c): token_can_activate.
    let app_id = "tuna-probe-activation-app";
    let launcher_id = "tuna-probe-activation-launcher";
    let mut app = Client::connect();
    let mut launcher = Client::connect();
    let bind = |client: &Client| {
        let seat: WlSeat = client.bind("wl_seat", 1);
        let keyboard = seat.get_keyboard(&client.qh(), ());
        let activation: XdgActivationV1 = client.bind("xdg_activation_v1", 1);
        let wm: XdgWmBase = client.bind("xdg_wm_base", 1);
        (seat, keyboard, activation, wm)
    };
    let (app_seat, _app_keyboard, app_activation, app_wm) = bind(&app);
    let (seat, _keyboard, activation, wm) = bind(&launcher);
    let window = app.window(&app_wm, app_id, Fill::Solid(0xff35_84e4), (480, 320));
    let app_surface = app.probe.windows[window].surface.clone();
    let app_window = await_state(
        &mut [&mut app, &mut launcher],
        state,
        app_id,
        "the app to map",
        |_| true,
    )["id"]
        .clone();
    await_focus(
        &mut [&mut app, &mut launcher],
        state,
        &app_window,
        "the app's focus",
    );
    app.until("the app's keyboard enter", |p| p.enter_serial.is_some());
    launcher.window(&wm, launcher_id, Fill::Solid(0xffe0_1b24), (480, 320));
    let launcher_window = await_state(
        &mut [&mut app, &mut launcher],
        state,
        launcher_id,
        "the launcher to map",
        |_| true,
    )["id"]
        .clone();
    await_focus(
        &mut [&mut app, &mut launcher],
        state,
        &launcher_window,
        "the launcher's focus",
    );
    launcher.until("the launcher's keyboard enter", |p| {
        p.enter_serial.is_some()
    });

    let demands = |app: &mut Client, launcher: &mut Client, wanted: bool, what: &str| {
        await_state(&mut [app, launcher], state, app_id, what, |w| {
            w["demands_attention"] == wanted
        });
    };
    let take_focus = |app: &mut Client, launcher: &mut Client| {
        let token = mint(launcher, &seat, &activation, true);
        app_activation.activate(token.clone(), &app_surface);
        await_focus(
            &mut [app, launcher],
            state,
            &app_window,
            "the focused client's token to focus the app",
        );
        token
    };

    // A focused client without an input serial: attention, not focus.
    let token = mint(&mut launcher, &seat, &activation, false);
    app_activation.activate(token, &app_surface);
    demands(
        &mut app,
        &mut launcher,
        true,
        "a token without a serial to demand attention",
    );
    focus_stays(
        &mut [&mut app, &mut launcher],
        state,
        &launcher_window,
        "a token without a serial",
    );
    println!("ok a token without an input serial demands attention and takes no focus");

    app.probe.enter_serial = None;
    let used = take_focus(&mut app, &mut launcher);
    demands(
        &mut app,
        &mut launcher,
        false,
        "focus to end the demand for attention",
    );
    println!("ok the focused client's token focuses another client's window");

    // Back to the launcher, then the spent token again.
    let launcher_surface = launcher.probe.windows[0].surface.clone();
    app.until("the app's new keyboard enter", |p| p.enter_serial.is_some());
    let token = mint(&mut app, &app_seat, &app_activation, true);
    activation.activate(token, &launcher_surface);
    await_focus(
        &mut [&mut app, &mut launcher],
        state,
        &launcher_window,
        "the app to hand focus back",
    );
    app_activation.activate(used, &app_surface);
    focus_stays(
        &mut [&mut app, &mut launcher],
        state,
        &launcher_window,
        "a spent token",
    );
    println!("ok a token works once");

    // The app still has a serial, but no focus.
    let token = mint(&mut app, &app_seat, &app_activation, true);
    app_activation.activate(token, &app_surface);
    demands(
        &mut app,
        &mut launcher,
        true,
        "an unfocused client's token to demand attention",
    );
    focus_stays(
        &mut [&mut app, &mut launcher],
        state,
        &launcher_window,
        "an unfocused client's token",
    );
    println!("ok an unfocused client's token demands attention and takes no focus");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let state = args
        .iter()
        .position(|a| a == "--state")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);
    let need_state = || {
        state
            .clone()
            .unwrap_or_else(|| fail("--state FILE is required"))
    };
    match args.first().map(String::as_str) {
        Some("xdg-wm-base-7") => xdg_wm_base_7(),
        Some("xdg-foreign-v1") => xdg_foreign_v1(&need_state()),
        Some("wl-fixes") => wl_fixes(),
        Some("wl-seat-10") => wl_seat_10(&need_state()),
        Some("background-blur") => background_blur(&need_state()),
        Some("background-blur-clone") => background_blur_clone(&need_state()),
        Some("syncobj-unoffered") => syncobj_unoffered(),
        #[cfg(feature = "xwayland")]
        Some(mode @ ("xwayland-grab" | "xwayland-grab-lock")) => match (args.get(1), args.get(2)) {
            (Some(instance), Some(class)) => xwayland_grab(
                &need_state(),
                instance,
                class,
                mode == "xwayland-grab-lock",
            ),
            _ => fail(format!("{mode} needs INSTANCE CLASS")),
        },
        Some("text-input-v2") => text_input_v2(&need_state()),
        Some("toplevel-drag") if args.iter().any(|a| a == "--maximized") => {
            toplevel_drag_maximized(&need_state());
        }
        Some("toplevel-drag") => toplevel_drag(&need_state()),
        Some("viewporter") => viewporter(&need_state()),
        Some("fractional-scale") => {
            let expect = args
                .iter()
                .position(|a| a == "--expect")
                .and_then(|i| args.get(i + 1)?.parse().ok())
                .unwrap_or_else(|| fail("fractional-scale needs --expect 120THS"));
            fractional_scale(&need_state(), expect);
        }
        Some("frame-pacing") => frame_pacing(),
        Some("idle-inhibit") => idle_inhibit(&need_state()),
        Some("xdg-dialog") => xdg_dialog(&need_state()),
        Some("activation") => activation(&need_state()),
        other => fail(format!(
            "unknown check {other:?}: xdg-wm-base-7, xdg-foreign-v1, wl-fixes, wl-seat-10, background-blur, syncobj-unoffered, xwayland-grab, xwayland-grab-lock, text-input-v2, toplevel-drag, viewporter, fractional-scale, frame-pacing, idle-inhibit, xdg-dialog, activation"
        )),
    }
}

impl Dispatch<WlRegistry, ()> for Probe {
    fn event(
        probe: &mut Self,
        _: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            probe.globals.insert(interface, (name, version));
        }
    }
}

impl Dispatch<WlCallback, ()> for Probe {
    fn event(
        probe: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            probe.synced = true;
        }
    }
}

impl Dispatch<XdgWmBase, ()> for Probe {
    fn event(
        _: &mut Self,
        wm: &XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, usize> for Probe {
    fn event(
        probe: &mut Self,
        xdg: &XdgSurface,
        event: xdg_surface::Event,
        &index: &usize,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            let window = &mut probe.windows[index];
            let (w, h) = window.pending_size;
            let size = if w > 0 && h > 0 {
                (w, h)
            } else {
                window.default_size
            };
            let states = std::mem::take(&mut window.pending_states);
            window.configures.push((states, size));
            draw(probe, qh, index, size);
        }
    }
}

impl Dispatch<XdgToplevel, usize> for Probe {
    fn event(
        probe: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        &index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure {
            width,
            height,
            states,
        } = event
        {
            let window = &mut probe.windows[index];
            window.pending_size = (width, height);
            window.pending_states = states
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| u32::from_ne_bytes(*c))
                .collect();
        }
    }
}

impl Dispatch<ZxdgExportedV1, u32> for Probe {
    fn event(
        probe: &mut Self,
        _: &ZxdgExportedV1,
        event: zxdg_exported_v1::Event,
        &tag: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_exported_v1::Event::Handle { handle } = event {
            probe.handles.insert(tag, handle);
        }
    }
}

impl Dispatch<ZxdgExportedV2, u32> for Probe {
    fn event(
        probe: &mut Self,
        _: &ZxdgExportedV2,
        event: zxdg_exported_v2::Event,
        &tag: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_exported_v2::Event::Handle { handle } = event {
            probe.handles.insert(tag, handle);
        }
    }
}

impl Dispatch<ZxdgImportedV1, u32> for Probe {
    fn event(
        probe: &mut Self,
        _: &ZxdgImportedV1,
        event: zxdg_imported_v1::Event,
        &tag: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_imported_v1::Event::Destroyed = event {
            probe.destroyed_imports.push(tag);
        }
    }
}

impl Dispatch<ZxdgImportedV2, u32> for Probe {
    fn event(
        probe: &mut Self,
        _: &ZxdgImportedV2,
        event: zxdg_imported_v2::Event,
        &tag: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_imported_v2::Event::Destroyed = event {
            probe.destroyed_imports.push(tag);
        }
    }
}

impl Dispatch<ExtBackgroundEffectManagerV1, ()> for Probe {
    fn event(
        probe: &mut Self,
        _: &ExtBackgroundEffectManagerV1,
        event: ext_background_effect_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_background_effect_manager_v1::Event::Capabilities { flags } = event {
            probe.blur_capabilities = Some(flags.into());
        }
    }
}

wayland_client::delegate_noop!(Probe: ignore WlCompositor);
wayland_client::delegate_noop!(Probe: ignore WlShm);
wayland_client::delegate_noop!(Probe: ignore WlShmPool);
wayland_client::delegate_noop!(Probe: ignore WlBuffer);
wayland_client::delegate_noop!(Probe: ignore WlSurface);
wayland_client::delegate_noop!(Probe: ignore WlRegion);
wayland_client::delegate_noop!(Probe: WlSubcompositor);
wayland_client::delegate_noop!(Probe: WlSubsurface);
wayland_client::delegate_noop!(Probe: WlFixes);
wayland_client::delegate_noop!(Probe: ZxdgExporterV1);
wayland_client::delegate_noop!(Probe: ZxdgImporterV1);
wayland_client::delegate_noop!(Probe: ZxdgExporterV2);
wayland_client::delegate_noop!(Probe: ZxdgImporterV2);
wayland_client::delegate_noop!(Probe: ignore ExtBackgroundEffectSurfaceV1);
wayland_client::delegate_noop!(Probe: ignore WlSeat);
wayland_client::delegate_noop!(Probe: ZwpTextInputManagerV3);

impl Dispatch<ZwpTextInputV3, ()> for Probe {
    fn event(
        probe: &mut Self,
        _: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { .. } => probe.text_input_entered = true,
            zwp_text_input_v3::Event::Leave { .. } => probe.text_input_left = true,
            _ => {}
        }
    }
}
wayland_client::delegate_noop!(Probe: XdgToplevelDragManagerV1);
wayland_client::delegate_noop!(Probe: ignore XdgToplevelDragV1);
wayland_client::delegate_noop!(Probe: ignore WlDataDeviceManager);
wayland_client::delegate_noop!(Probe: ignore WlDataOffer);

impl Dispatch<WlKeyboard, ()> for Probe {
    fn event(
        probe: &mut Self,
        keyboard: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { serial, .. } => probe.enter_serial = Some(serial),
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                probe.repeat_info.push((keyboard.version(), rate, delay));
            }
            wl_keyboard::Event::Key {
                key,
                state: wayland_client::WEnum::Value(state),
                ..
            } => probe.keys.push((keyboard.version(), key, state)),
            _ => {}
        }
    }
}

impl Dispatch<WlPointer, ()> for Probe {
    fn event(
        probe: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            }
            | wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => probe.pointer = (surface_x, surface_y),
            wl_pointer::Event::Button {
                serial,
                state: wayland_client::WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } => probe.press_serial = Some(serial),
            _ => {}
        }
    }
}

impl Dispatch<WlDataDevice, ()> for Probe {
    fn event(
        _: &mut Self,
        _: &WlDataDevice,
        _: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    wayland_client::event_created_child!(Probe, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl Dispatch<WlDataSource, ()> for Probe {
    fn event(
        probe: &mut Self,
        _: &WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        probe.source_events.push(match event {
            wl_data_source::Event::Cancelled => "cancelled",
            wl_data_source::Event::DndDropPerformed => "dnd_drop_performed",
            wl_data_source::Event::DndFinished => "dnd_finished",
            _ => return,
        });
    }
}

wayland_client::delegate_noop!(Probe: WpViewporter);
wayland_client::delegate_noop!(Probe: WpViewport);
wayland_client::delegate_noop!(Probe: WpFractionalScaleManagerV1);
wayland_client::delegate_noop!(Probe: WpFifoManagerV1);
wayland_client::delegate_noop!(Probe: WpFifoV1);
wayland_client::delegate_noop!(Probe: ZwpIdleInhibitManagerV1);
wayland_client::delegate_noop!(Probe: ZwpIdleInhibitorV1);
wayland_client::delegate_noop!(Probe: ExtIdleNotifierV1);
wayland_client::delegate_noop!(Probe: XdgWmDialogV1);
wayland_client::delegate_noop!(Probe: XdgDialogV1);
wayland_client::delegate_noop!(Probe: XdgActivationV1);

impl Dispatch<XdgActivationTokenV1, ()> for Probe {
    fn event(
        probe: &mut Self,
        _: &XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            probe.token = Some(token);
        }
    }
}

impl Dispatch<WpFractionalScaleV1, ()> for Probe {
    fn event(
        probe: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            probe.preferred_scale = Some(scale);
        }
    }
}

impl Dispatch<WpPresentation, ()> for Probe {
    fn event(
        probe: &mut Self,
        _: &WpPresentation,
        event: wp_presentation::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_presentation::Event::ClockId { clk_id } = event {
            probe.clock_id = Some(clk_id);
        }
    }
}

impl Dispatch<WpPresentationFeedback, u32> for Probe {
    fn event(
        probe: &mut Self,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        &tag: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let at = match event {
            wp_presentation_feedback::Event::Presented {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
                ..
            } => Some(Duration::new(
                (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo),
                tv_nsec,
            )),
            wp_presentation_feedback::Event::Discarded => None,
            _ => return,
        };
        probe.feedback.push((tag, at));
    }
}

impl Dispatch<ExtIdleNotificationV1, u32> for Probe {
    fn event(
        probe: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        &tag: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => probe.idle.insert(tag, true),
            ext_idle_notification_v1::Event::Resumed => probe.idle.insert(tag, false),
            _ => None,
        };
    }
}
