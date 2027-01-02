//! Headless compositor core for the 001 nested slice.
//!
//! This crate owns the Smithay `Display` plus the protocol states the
//! slice needs first (compositor, shm, xdg-shell, layer-shell,
//! data-device). Rendering
//! backends, seats, and the shell control channel arrive in later steps;
//! the [`TestCompositor`] helper drives the display manually so
//! integration tests stay deterministic without an event loop or GPU.
//!
//! Stability: internal. This crate is not published and makes no SemVer
//! promise; see `docs/api-stability.md` in the repository.

// The compositor state snapshot is one large `serde_json::json!` object,
// which outgrows the default macro recursion limit.
#![recursion_limit = "512"]

use std::os::unix::net::UnixStream;
use std::sync::Arc;

#[cfg(feature = "xwayland")]
use smithay::delegate_xwayland_shell;
use smithay::{
    backend::renderer::utils::on_commit_buffer_handler,
    delegate_compositor, delegate_data_device, delegate_output, delegate_primary_selection,
    delegate_seat, delegate_shm, delegate_xdg_shell,
    input::{Seat, SeatHandler, SeatState},
    output::Output,
    reexports::wayland_server::{
        backend::{ClientData, ClientId, DisconnectReason, GlobalId, ObjectId},
        protocol::{wl_buffer, wl_output, wl_seat, wl_surface},
        Client, Display, DisplayHandle, Resource,
    },
    utils::Serial,
    wayland::{
        buffer::BufferHandler,
        compositor::{CompositorClientState, CompositorHandler, CompositorState},
        output::{OutputHandler, OutputManagerState},
        selection::{
            data_device::{
                set_data_device_focus, ClientDndGrabHandler, DataDeviceHandler, DataDeviceState,
                ServerDndGrabHandler,
            },
            primary_selection::{
                set_primary_focus, PrimarySelectionHandler, PrimarySelectionState,
            },
            SelectionHandler,
        },
        shell::{
            wlr_layer::WlrLayerShellState,
            xdg::{
                PopupSurface, PositionerState, ShellClient, ToplevelSurface, XdgShellHandler,
                XdgShellState,
            },
        },
        shm::{ShmHandler, ShmState},
    },
};

/// Writes a complete, newline-terminated stderr record with one `write_all`.
///
/// The nested proofs parse one log shared by the compositor, the shell, the
/// IBus bridge and their helpers. `std::eprintln!` writes formatted pieces
/// separately, so another process's piece can land inside a record (#922,
/// G-LOCK-CURTAIN-CLOCK). Whole records up to `PIPE_BUF` bytes cannot split.
#[doc(hidden)]
pub fn stderr_record(record: &str) -> std::io::Result<()> {
    std::io::Write::write_all(&mut std::io::stderr().lock(), record.as_bytes())
}

/// Shadows `std::eprintln!` here and in importing binaries: format one String
/// including the newline, then write it whole. Ignore closed-stderr errors;
/// diagnostics must not abort the session.
#[macro_export]
macro_rules! eprintln {
    () => {
        $crate::eprintln!("")
    };
    ($($arg:tt)*) => {{
        let record = ::std::format!("{}\n", ::std::format_args!($($arg)*));
        let _ = $crate::stderr_record(&record);
    }};
}

pub mod a11y_keyboard;
mod a11y_shadow;
pub mod animation;
pub mod animation_clock;
pub mod animation_settings;
pub mod app_restore;
mod auth_owner;
mod background_blur;
pub mod background_effect;
pub mod background_menu;
mod bell;
mod blur_beneath;
pub mod buffer_upload;
pub mod capture_security;
mod cast_gate;
mod client_listener;
pub mod clipboard_dbus;
pub mod clipboard_history;
pub mod clipboard_manager;
pub mod color_filter;
pub mod color_management;
pub mod color_manager;
#[cfg(feature = "drm")]
pub(crate) mod color_output;
pub(crate) mod color_render;
pub mod color_state;
mod constraint_motion;
pub mod control;
mod control_readiness;
pub mod corner_pressure;
pub mod cursor;
mod cursor_svg;
pub(crate) mod dark_style;
mod dbus_signals;
pub mod display_config;
pub mod dnd_overview;
pub mod dock_pressure;
pub mod dock_startup;
#[cfg(feature = "drm")]
pub mod drm;
pub mod edge_resistance;
pub mod edid;
#[cfg(feature = "drm")]
pub mod explicit_sync;
pub mod extension_broker;
pub(crate) mod focus_caret;
pub mod focus_policy;
mod focus_selection;
pub mod fprintd;
pub mod frame_timing;
pub mod gdm_reauth;
pub(crate) mod glob_match;
pub mod gpu_reset;
mod grid_trace;
mod hdr_brightness;
mod hold_report;
pub mod icc;
pub mod idle_monitor;
mod idle_notify;
pub mod ime;
mod ime_returns;
pub mod input_aids;
pub mod input_mapper;
pub mod introspect;
pub mod keyboard_leds;
pub mod layer;
pub mod layout_events;
pub mod lock;
pub(crate) mod lock_shortcut;
pub mod lockdown;
pub(crate) mod lockdown_settings;
mod login_screen_saver;
pub mod login_services;
mod logind_session;
pub mod magnifier;
pub mod malloc;
pub mod menu_close;
pub mod minimize;
pub mod modal_dim;
pub mod monitors;
pub mod mosaic_events;
pub mod mosaic_layout;
pub mod motion_coalesce;
pub mod mutter;
pub mod native_output;
mod native_repaint;
pub mod night_light;
pub(crate) mod night_light_geoclue;
pub(crate) mod night_light_settings;
pub mod nofile;
pub mod numlock;
mod occlusion;
pub mod orca;
pub mod orientation;
pub mod osk;
mod osk_ime;
#[cfg(test)]
mod osk_ime_tests;
pub mod osk_text;
mod output_constraints;
pub mod overlay;
pub mod overview;
mod overview_card;
pub mod pam;
pub mod pam_backend;
pub mod pam_cancel;
pub mod pam_conversation;
pub mod pam_helper;
#[cfg(feature = "drm")]
mod performance_trace;
mod placed_cache;
pub mod pointer_aids;
mod pointer_grab;
pub mod popup;
pub mod popup_focus;
pub mod power_save;
pub mod privacy_screen;
#[cfg(feature = "drm")]
pub(crate) mod privacy_screen_settings;
pub mod protocols;
mod redraw_stats;
pub mod runtime;
mod runtime_signal;
mod sandbox_identity;
mod scaled_surface;
pub mod scratch;
pub mod screencast;
pub mod screenshot;
pub mod screenshot_flash;
pub mod security_listener;
pub mod session_lock;
pub mod session_manager;
pub mod session_services;
pub mod session_system_inhibitor;
mod settings_backend;
pub mod shake;
pub(crate) mod shell_identity_dbus;
mod shell_turn;
pub mod size_change;
#[cfg(feature = "drm")]
pub mod sleep;
pub mod slideshow;
pub mod spring;
mod st_corner;
pub mod startup;
pub mod state;
mod state_snapshot;
pub(crate) mod strip_dbus;
pub mod strip_swipe;
pub mod strip_view;
pub mod supervise;
mod suspend;
pub mod tablet;
pub mod tablet_actions;
pub(crate) mod tablet_settings;
pub mod tearing_control;
pub(crate) mod toplevel_drag;
pub mod touch_gesture;
mod touch_grab;
pub mod touchpad_swipe;
mod transient_family;
pub mod transitions;
mod typed_ahead;
pub mod unlock;
pub mod unresponsive;
pub mod user_upgrade;
mod wake;
pub mod wallpaper;
pub mod wellbeing_effects;
mod width_memory;
pub mod window_icons;
pub mod window_lifecycle;
mod window_memory;
pub mod window_rules;
pub mod windows;
pub(crate) mod wm_preferences;
pub mod workspace_policy;
pub mod workspace_slide;
pub mod workspace_tracker;
#[cfg(feature = "xwayland")]
pub mod x11_frames;
#[cfg(feature = "xwayland")]
mod x11_icons;
#[cfg(feature = "xwayland")]
pub mod x11_interop;
#[cfg(feature = "xwayland")]
pub(crate) mod x11_selection;
pub mod xdg_session;
pub mod xwayland;
#[cfg(feature = "xwayland")]
pub mod xwayland_grab;

/// One compositor-tracked output: protocol handle plus geometry.
/// The first entry is the primary output; single-output sessions hold
/// exactly one entry, which is today's path generalized, not a fork.
#[derive(Debug, Clone)]
pub(crate) struct OutputEntry {
    /// Protocol handle; `None` for virtual entries in tests (no
    /// display exists there to advertise a global on).
    pub output: Option<Output>,
    /// Registry global id from `create_global`; `None` for virtual
    /// entries. Removal un-advertises it so clients see the hotplug.
    pub global: Option<GlobalId>,
    /// Output name, e.g. `tuna-0`.
    pub name: String,
    /// Output geometry layer surfaces and windows arrange against.
    pub size: smithay::utils::Size<i32, smithay::utils::Logical>,
    /// Top-left corner in the global compositor space: entries tile
    /// left to right, so a second output starts where the first ends.
    pub loc: (i32, i32),
    /// Whether the dock anchors here.
    pub primary: bool,
}

/// Compositor dispatch state: protocol states plus their handlers.
pub struct State {
    /// Surface commits/destruction invalidate the pointer's scene pick.
    pub(crate) pointer_scene_dirty: bool,
    /// The last pointer position sent to the seat in place of the real
    /// one, and the real one.
    pub(crate) pointer_reported_away: Option<(
        smithay::utils::Point<f64, smithay::utils::Logical>,
        smithay::utils::Point<f64, smithay::utils::Logical>,
    )>,
    /// Surface commits applied so far, whatever applied them: a client
    /// request, or a refresh cycle releasing a held-back one.
    pub(crate) commit_count: u64,
    /// Who of the shell was just asked for a frame.
    pub(crate) shell_turn: shell_turn::ShellTurn,
    pub(crate) window_icons: window_icons::WindowIcons,
    compositor_state: CompositorState,
    shm_state: ShmState,
    xdg_shell_state: XdgShellState,
    // Held alive for the output globals; never read directly.
    _output_manager_state: OutputManagerState,
    seat_state: SeatState<State>,
    /// The one seat: input routing and focus go through it.
    seat: Seat<State>,
    /// Display handle for client lookups that need no round-trip
    /// (clipboard focus follows keyboard focus by resolving the
    /// focused surface to its client).
    dh: DisplayHandle,
    pub(crate) layer_shell_state: WlrLayerShellState,
    /// Clipboard/drag-and-drop manager (toolkit clients such as GTK
    /// and Chromium refuse a display without this global).
    data_device_state: DataDeviceState,
    /// The icon a client's drag-and-drop carries, drawn at the pointer
    /// until the drop.
    dnd_icon: Option<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
    /// Whether the drag in progress is the supervised shell's own (its
    /// dash and app grid), not an application's (#1189).
    client_dnd_shell: bool,
    /// What the client under the pointer asked the cursor to be: a
    /// `wp_cursor_shape_v1` shape, its own surface, or hidden (#342).
    pub(crate) cursor_image: smithay::input::pointer::CursorImageStatus,
    /// The tablet tool in proximity and where it is: its cursor replaces
    /// the pointer's while it hovers, as Mutter draws the tool's sprite.
    pub(crate) tablet_cursor: Option<(
        smithay::backend::input::TabletToolDescriptor,
        smithay::utils::Point<f64, smithay::utils::Logical>,
    )>,
    /// Each tablet tool's cursor, as its client last set it.
    pub(crate) tablet_cursor_images: std::collections::HashMap<
        smithay::backend::input::TabletToolDescriptor,
        smithay::input::pointer::CursorImageStatus,
    >,
    /// Connected pads and the tablet each is paired with.
    pub(crate) tablet_pads: Vec<(
        smithay::wayland::tablet_manager::TabletPadDescriptor,
        Option<smithay::wayland::tablet_manager::TabletDescriptor>,
    )>,
    /// Middle-click primary selection beside the clipboard.
    primary_selection_state: PrimarySelectionState,
    /// RemoteDesktop sessions with the clipboard enabled, and who owns
    /// the clipboard as they see it (mutter's MetaClipboardSession).
    pub(crate) remote_clipboard: crate::mutter::remote_clipboard::Registry,
    /// The saved copy of the clipboard, served once its owner is gone
    /// (mutter's MetaClipboardManager).
    pub(crate) clipboard_manager: clipboard_manager::ClipboardManager,
    /// The clipboard history (#1556); off until the shell turns it on.
    pub(crate) clipboard_history: clipboard_history::ClipboardHistory,
    pub(crate) panel_surfaces: Vec<layer::PanelSurface>,
    /// Outputs a fullscreen window covers: their top bar is not drawn or
    /// hit (#1894, [`State::set_fullscreen_outputs`]).
    pub(crate) fullscreen_outputs: Vec<String>,
    /// The top bar is to be hidden on every output while not in use
    /// ([`State::set_top_bar_hidden`], [`State::top_bar_out_of_view`]).
    pub(crate) top_bar_hidden: bool,
    /// Ids of `wl_surface`s whose layer-shell role was destroyed.
    /// Smithay 0.7 keeps validating them on commit against reset
    /// (unanchored, zero size) state and kills the client; see
    /// [`State::new_surface`]. Only the id is kept: retaining the
    /// `WlSurface` itself would also retain its last committed buffer
    /// (and through it the SHM pool mapping and fd) for every banner,
    /// overview toggle and other short-lived layer surface (#307).
    pub(crate) dead_layer_surfaces: std::collections::HashSet<ObjectId>,
    /// Surfaces whose commits await their upload ([`buffer_upload`]).
    pub(crate) committed: buffer_upload::Committed,
    /// Popup trees per parent surface (#88).
    pub(crate) popups: smithay::desktop::PopupManager,
    /// Popups holding an explicit grab, oldest first: an outside click
    /// dismisses all of them; keyboard focus sits on the newest.
    pub(crate) popup_grab: Vec<PopupSurface>,
    /// The surface holding keyboard focus for the lock, recorded by
    /// `hold_lock_focus` and cleared at unlock: while locked, keys the
    /// IBus bridge returns go only there.
    pub(crate) lock_focus_surface: Option<wl_surface::WlSurface>,
    /// Set when the last grabbed popup went away, so the manager hands
    /// keyboard focus back to the focused window on its next reconcile.
    pub(crate) popup_refocus: bool,
    /// Leaves owed to the panel after its menus closed ([`popup_focus`]).
    panel_leaves: popup_focus::PanelLeaves,
    /// Touch points delivered to a client and still down, by slot: the
    /// `wl_touch.down` serial, its surface and where it touched, so a
    /// header-bar drag begun by touch can start a move (Mutter's
    /// `meta_wayland_seat_get_grab_info` takes touch sequences too).
    pub(crate) touch_presses: std::collections::HashMap<u32, TouchPress>,
    /// The surface a button or finger is held on and the origin it has
    /// now, for the implicit grab to deliver the next motion by
    /// ([`pointer_grab`], [`touch_grab`]).
    pub(crate) held_focus: Option<(
        wl_surface::WlSurface,
        smithay::utils::Point<f64, smithay::utils::Logical>,
    )>,
    /// Global origin of each mapped toplevel's surface, published by the
    /// window manager every reconcile, so popups can be constrained to
    /// the output under their parent before their first configure.
    pub(crate) window_origins: std::collections::HashMap<
        wl_surface::WlSurface,
        smithay::utils::Point<i32, smithay::utils::Logical>,
    >,
    /// Toplevels of strip columns and their dialogs, whose popups are
    /// constrained to their strip's output.
    pub(crate) strip_popup_parents: std::collections::HashSet<wl_surface::WlSurface>,
    /// Output inventory: one entry per connected output, fed by the
    /// standard global add/remove flow. Empty until the runtime (or a
    /// test) registers the first entry; readers fall back to zero
    /// sizes, which configure zero sizes.
    pub(crate) outputs: Vec<OutputEntry>,
    /// wl_output globals of removed outputs: withdrawn from the registry
    /// but still bindable until the runtime destroys them
    /// ([`take_retired_output_globals`](Self::take_retired_output_globals)).
    retired_output_globals: Vec<GlobalId>,
    /// Target remembered when the first preferred scale is sent, before mapping.
    pub(crate) initial_outputs: std::collections::HashMap<wl_surface::WlSurface, String>,
    /// Scroll mode's focused output, where new windows open; `None` in
    /// other modes. The window manager keeps it.
    pub(crate) strip_focused_output: Option<String>,
    /// Client window-state requests awaiting the manager's next
    /// `reconcile` drain (002 window actions).
    pub(crate) window_requests: Vec<(wl_surface::WlSurface, WindowRequest)>,
    /// Serial of the latest pointer button press sent to a client: Mutter's
    /// `grab_serial`, which xdg_toplevel.show_window_menu must name.
    pub(crate) pointer_press_serial: Option<Serial>,
    /// Pending app launches' startup sequences: the busy cursor (#1193).
    pub startup: startup::StartupNotification,
    /// Exact native parent at role destruction, consumed on the next reconcile.
    /// Smithay clears role data immediately after `toplevel_destroyed` returns.
    pub(crate) closed_toplevel_parents:
        std::collections::HashMap<wl_surface::WlSurface, wl_surface::WlSurface>,
    /// xdg_wm_base clients whose pong answered their pending ping, for
    /// the window manager's alive checks (mutter's
    /// `meta_display_pong_for_serial`, see [`unresponsive`]).
    pub(crate) pongs: Vec<ShellClient>,
    /// dmabuf, activation, viewporter and the other #89 protocols.
    pub(crate) protocols: protocols::Protocols,
    /// presentation-time, fifo and commit-timing (#89).
    pub(crate) frame_timing: frame_timing::FrameTiming,
    /// ext-session-lock-v1: the shell's lock screen surfaces.
    pub(crate) lock_protocol: session_lock::LockProtocol,
    /// xdg-session-management v1: window sessions (P-SY-08, #338).
    pub(crate) window_sessions: xdg_session::WindowSessions,
    /// Running X11 window manager, once the compatibility server is
    /// up (xwayland feature only).
    #[cfg(feature = "xwayland")]
    pub(crate) xwm: Option<smithay::xwayland::X11Wm>,
    /// X11 manager events queued by the WM handlers for the next
    /// `reconcile` drain (xwayland feature only).
    #[cfg(feature = "xwayland")]
    pub(crate) x11_events: Vec<crate::xwayland::X11ManagerEvent>,
    /// The selections shared with X11 clients (xwayland feature only).
    #[cfg(feature = "xwayland")]
    pub(crate) x11_selections: x11_selection::X11Selections,
    /// XWayland shell global backing X11 surface association
    /// (xwayland feature only; kept alive for the global).
    #[cfg(feature = "xwayland")]
    pub(crate) xwayland_shell_state: smithay::wayland::xwayland_shell::XWaylandShellState,
}

/// Per-client data: the compositor state slice each client sees.
#[derive(Default)]
pub(crate) struct ClientState {
    compositor_state: CompositorClientState,
    /// The IBus bridge the compositor spawned on a private socket: the
    /// one client allowed a virtual keyboard (to hand back the keys
    /// IBus does not take).
    pub(crate) ime_bridge: bool,
    /// The supervised shell's own connection: the one client offered
    /// `zwlr_layer_shell_v1` (#1048) and the only one whose session lock
    /// is considered. Set at accept time only when the `SO_PEERPIDFD`-pinned
    /// peer is the shell child the runtime holds (`layer::is_shell_peer`).
    pub(crate) supervised_shell: bool,
    /// Optional tag applied to windows of a D-Bus-created ordinary client.
    pub(crate) connection_window_tag: Option<String>,
    /// Optional liveness marker for an ordinary service-channel connection.
    service_alive: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Granted only by authenticated typed service admission, never ordinary clients.
    pub(crate) x11_interop: bool,
    /// Original bus or accepted-socket peer credentials, with a process pin.
    original_credentials: Option<Arc<zbus::fdo::ConnectionCredentials>>,
    sandboxed_app_id: Arc<std::sync::OnceLock<Option<String>>>,
    /// The `wp_security_context_v1` this client connected through, when it
    /// came in on a sandbox engine's listener rather than the session
    /// socket (#1046). Such a client passes no privileged global's filter
    /// ([`ClientState::privileged`]) and cannot create a nested context.
    /// The context's app id is the creator's claim and stays here; the
    /// published `sandboxed-app-id` remains the one discovered from the
    /// live peer (`sandbox_identity.rs`).
    security_context: Option<smithay::wayland::security_context::SecurityContext>,
}

impl ClientState {
    pub(crate) fn native_connection(socket: &UnixStream) -> Self {
        let credentials = crate::capture_security::socket_credentials(socket);
        Self {
            sandboxed_app_id: credentials
                .clone()
                .map(crate::sandbox_identity::discover_async)
                .unwrap_or_default(),
            original_credentials: credentials,
            ..Self::default()
        }
    }
    pub(crate) fn service_connection(
        alive: Arc<std::sync::atomic::AtomicBool>,
        window_tag: Option<String>,
    ) -> Self {
        Self {
            service_alive: Some(alive),
            connection_window_tag: window_tag,
            ..Self::default()
        }
    }
    /// State for the compositor's own IBus bridge.
    pub(crate) fn ime_bridge() -> Self {
        Self {
            ime_bridge: true,
            ..Self::default()
        }
    }
    /// State for the supervised shell's connection (layer-shell admitted),
    /// pinned to the process at the other end of `socket`.
    pub(crate) fn supervised_shell(socket: &UnixStream) -> Self {
        Self {
            supervised_shell: true,
            original_credentials: crate::capture_security::socket_credentials(socket),
            ..Self::default()
        }
    }
    /// Admit an accepted native connection as the supervised shell when its
    /// peer, pinned by `SO_PEERPIDFD` at accept, is the shell child
    /// `shell_pid` the runtime still holds. Without a pin (a kernel before
    /// 6.5, or a peer that already exited) there is no identity and the
    /// connection stays ordinary: a numeric `SO_PEERCRED` PID was recorded
    /// at connect time and may since have been recycled onto the shell.
    pub(crate) fn admit_supervised_shell(&mut self, shell_pid: Option<u32>) {
        let peer = self
            .original_credentials
            .as_deref()
            .and_then(crate::capture_security::pinned_process_id);
        self.supervised_shell = crate::layer::is_shell_peer(peer, shell_pid);
    }
    /// The live pinned PID of `client` when it holds the supervised-shell
    /// flag outside any security context; `None` for every other client,
    /// and for the shell's connection once the process that opened it exited.
    pub(crate) fn pinned_shell_pid(client: &Client) -> Option<u32> {
        client.get_data::<ClientState>()?.shell_pid()
    }
    /// [`ClientState::pinned_shell_pid`] of this client's state.
    pub(crate) fn shell_pid(&self) -> Option<u32> {
        if !self.supervised_shell || self.security_context.is_some() {
            return None;
        }
        crate::capture_security::pinned_process_id(self.original_credentials.as_deref()?)
    }
    /// State for a client accepted on a security-context listener: an
    /// ordinary native connection (peer credentials, sandbox discovery)
    /// tagged with the context, and no capability flag.
    pub(crate) fn security_context(
        socket: &UnixStream,
        context: smithay::wayland::security_context::SecurityContext,
    ) -> Self {
        Self {
            security_context: Some(context),
            ..Self::native_connection(socket)
        }
    }
    /// The `wp_security_context_v1` context `client` connected through,
    /// if any.
    pub(crate) fn security_context_of(
        client: &Client,
    ) -> Option<smithay::wayland::security_context::SecurityContext> {
        client.get_data::<ClientState>()?.security_context.clone()
    }
    /// Whether `client` connected through a `wp_security_context_v1`
    /// listener.
    pub(crate) fn sandboxed(client: &Client) -> bool {
        client
            .get_data::<ClientState>()
            .is_some_and(|data| data.security_context.is_some())
    }
    fn is_privileged(&self, capability: impl FnOnce(&Self) -> bool) -> bool {
        self.security_context.is_none() && capability(self)
    }
    /// The filter of every privileged global: `capability` of a client
    /// outside any security context. A client inside one fails whatever
    /// its other state says, as `wp_security_context_v1` asks of
    /// privileged protocols (sway's `filter_global` is the same shape).
    pub(crate) fn privileged(client: &Client, capability: impl FnOnce(&Self) -> bool) -> bool {
        client
            .get_data::<ClientState>()
            .is_some_and(|data| data.is_privileged(capability))
    }
    /// [`Self::privileged`] for a backend [`ClientId`].
    pub(crate) fn privileged_id(
        dh: &DisplayHandle,
        id: ClientId,
        capability: impl FnOnce(&Self) -> bool,
    ) -> bool {
        dh.backend_handle()
            .get_client_data(id)
            .ok()
            .and_then(|data| {
                (*data)
                    .downcast_ref::<Self>()
                    .map(|data| data.is_privileged(capability))
            })
            .unwrap_or(false)
    }
}

/// Client-initiated window state request (002 window actions).
/// The xdg-shell handlers only queue these on [`State`]; the window
/// manager drains and applies them once per tick in `reconcile`, so
/// protocol input and scene mutation stay on one call path for live
/// events and tests.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum WindowRequest {
    /// Client asked to be maximized.
    Maximize,
    /// Client asked to leave maximized.
    Unmaximize,
    /// Client asked to cover an output: the named one it passed to
    /// `xdg_toplevel.set_fullscreen`, else the one it is on.
    Fullscreen(Option<String>),
    /// Client asked to leave fullscreen.
    Unfullscreen,
    /// Client started an interactive move (header-bar drag, #58).
    Move(Serial, smithay::utils::Point<f64, smithay::utils::Logical>),
    /// Client started an interactive resize from these xdg edges.
    Resize(
        u32,
        Serial,
        smithay::utils::Point<f64, smithay::utils::Logical>,
    ),
    /// A valid xdg-activation request: focus and raise (#89). Carries
    /// when its token was made.
    Activate(std::time::Instant),
    /// An xdg-activation request with a token that may not activate:
    /// demand attention instead (mutter's `maybe_activate`).
    DemandAttention,
    /// Client asked to be minimized (GNOME's Hide).
    Minimize,
    /// Client asked for the window menu at this point of its window
    /// geometry (a right click on a header bar).
    Menu(i32, i32),
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {
        if let Some(alive) = &self.service_alive {
            alive.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, buffer: &wl_buffer::WlBuffer) {
        self.window_icons.buffer_destroyed(buffer);
    }
}

impl State {
    /// Original caller PID when a live bus- or kernel-supplied process
    /// descriptor pins it. Missing pins and exited peers yield no identity;
    /// this metadata never authorizes input, provider roles or capture.
    pub fn authenticated_client_pid(&self, surface: &wl_surface::WlSurface) -> Option<u32> {
        let client = surface.client()?;
        let data = client.get_data::<ClientState>()?;
        let credentials = data.original_credentials.as_ref()?;
        crate::capture_security::pinned_process_id(credentials)
    }

    /// Optional sandbox metadata captured from the original connecting peer.
    /// Cached once at admission; publication still requires the same live pin.
    pub fn authenticated_sandboxed_app_id(
        &self,
        surface: &wl_surface::WlSurface,
    ) -> Option<String> {
        self.authenticated_client_pid(surface)?;
        surface
            .client()?
            .get_data::<ClientState>()?
            .sandboxed_app_id
            .get()?
            .clone()
    }

    /// Service-channel-only form retained for callers that need that origin.
    pub fn authenticated_service_client_pid(&self, surface: &wl_surface::WlSurface) -> Option<u32> {
        let client = surface.client()?;
        let data = client.get_data::<ClientState>()?;
        data.service_alive.as_ref()?;
        self.authenticated_client_pid(surface)
    }

    /// A CSD move/resize must use this seat's live press on this surface:
    /// the pointer's implicit grab, or a touch point still down on it
    /// (`meta_wayland_seat_get_grab_info`). Preserve its coordinates
    /// through the request queue: client dispatch can happen after later
    /// motion (GNOME 51 grab semantics).
    fn interactive_press(
        &self,
        surface: &wl_surface::WlSurface,
        seat: &wl_seat::WlSeat,
        serial: Serial,
    ) -> Option<smithay::utils::Point<f64, smithay::utils::Logical>> {
        if !self.seat.owns(seat) {
            return None;
        }
        if let Some(press) = self.touch_press(serial) {
            return (press.surface == *surface).then_some(press.location);
        }
        let pointer = self.seat.get_pointer()?;
        if !pointer.has_grab(serial) {
            return None;
        }
        let start = pointer.grab_start_data()?;
        let (mut focus, _) = start.focus?;
        // The press may have landed on one of the toplevel's subsurfaces,
        // which take pointer input of their own (Mutter checks the focus
        // surface's toplevel, meta_wayland_seat_get_grab_info).
        while focus != *surface {
            focus = smithay::wayland::compositor::get_parent(&focus)?;
        }
        Some(start.location)
    }

    /// The touch point still down whose `wl_touch.down` carried `serial`.
    pub(crate) fn touch_press(&self, serial: Serial) -> Option<&TouchPress> {
        self.touch_presses
            .values()
            .find(|press| press.serial == serial)
    }

    /// Whether `client` earned a popup grab carrying `serial`: it owns
    /// the keyboard focus (a menu opened from the keyboard, or a nested
    /// popup of a chain already holding the grab), or the serial is the
    /// seat's latest pointer press with the pointer on its surface, or
    /// a touch point still down on its surface.
    fn grab_earned(
        &self,
        surface: &wl_surface::WlSurface,
        client: Option<&smithay::reexports::wayland_server::backend::ClientId>,
        serial: Serial,
    ) -> bool {
        // The supervised shell opens its menus from compositor
        // shortcuts (Super+V) with no input of its own; it is trusted.
        if surface
            .client()
            .is_some_and(|c| ClientState::privileged(&c, |data| data.supervised_shell))
        {
            return true;
        }
        let owns = |surface: Option<wl_surface::WlSurface>| {
            client.is_some() && surface.and_then(|s| s.client()).map(|c| c.id()).as_ref() == client
        };
        if owns(self.seat.get_keyboard().and_then(|k| k.current_focus())) {
            return true;
        }
        if self
            .popup_grab
            .iter()
            .any(|p| owns(Some(p.wl_surface().clone())))
        {
            return true;
        }
        if self.pointer_press_serial == Some(serial) {
            let pointer = self.seat.get_pointer();
            if owns(pointer.as_ref().and_then(|p| p.current_focus()))
                || owns(
                    pointer
                        .and_then(|p| p.grab_start_data())
                        .and_then(|start| start.focus)
                        .map(|(surface, _)| surface),
                )
            {
                return true;
            }
        }
        self.touch_press(serial)
            .is_some_and(|press| owns(Some(press.surface.clone())))
    }
}

/// A touch point delivered to a client, while it is down.
#[derive(Debug, Clone)]
pub(crate) struct TouchPress {
    pub slot: u32,
    pub serial: Serial,
    pub surface: wl_surface::WlSurface,
    /// Where it touched down, in global logical coordinates.
    pub location: smithay::utils::Point<f64, smithay::utils::Logical>,
    /// Where its client was last told the finger is.
    pub told: smithay::utils::Point<f64, smithay::utils::Logical>,
}

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        xdg_session::track_initial_commit(surface.wl_surface());
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.window_sessions.toplevel_closed(surface.wl_surface());
        let parent = smithay::wayland::compositor::with_states(surface.wl_surface(), |states| {
            states
                .data_map
                .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
                .and_then(|data| data.lock().unwrap().parent.clone())
        });
        if let Some(parent) = parent {
            self.closed_toplevel_parents
                .insert(surface.wl_surface().clone(), parent);
        }
    }

    /// A pong matching the client's pending ping (Smithay checks the
    /// serial): the manager's next alive check marks its windows alive.
    fn client_pong(&mut self, client: ShellClient) {
        self.pongs.push(client);
    }

    fn parent_changed(&mut self, surface: ToplevelSurface) {
        self.refresh_initial_surface_scale(surface.wl_surface());
    }

    /// Track the popup and place it where its positioner asks; the
    /// initial configure goes out on its first commit.
    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        let wl_surface = surface.wl_surface().clone();
        let _ = self
            .popups
            .track_popup(smithay::desktop::PopupKind::Xdg(surface));
        self.refresh_initial_surface_scale(&wl_surface);
    }

    /// Explicit grab (menus): keyboard focus moves to the popup and an
    /// outside click dismisses the whole grabbed chain.
    fn grab(&mut self, surface: PopupSurface, seat: wl_seat::WlSeat, serial: Serial) {
        // A grab the seat did not earn is dismissed, never focused, as
        // in Mutter (`meta_wayland_seat_can_popup`): while locked only
        // the lock client's own popups may grab (GNOME's modal stage
        // grab keeps menus behind the lock closed); unlocked, the
        // requesting client must hold input focus or present the
        // serial of a press delivered to it.
        if self.popup_unseen(&surface) {
            return; // its first commit dismisses it
        }
        let client = surface.wl_surface().client().map(|c| c.id());
        let admitted = if self.protocols.shortcut_locked {
            client.is_some() && client == self.lock_protocol.owner
        } else {
            self.seat.owns(&seat) && self.grab_earned(surface.wl_surface(), client.as_ref(), serial)
        };
        if !admitted {
            surface.send_popup_done();
            return;
        }
        let target = surface.wl_surface().clone();
        self.popup_grab.push(surface);
        self.note_popup_grab_layer();
        // A new grab supersedes a pending hand-back from a popup that
        // closed earlier in the same tick (menu to menu on the panel).
        self.popup_refocus = false;
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.set_focus(self, Some(target), serial);
        }
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
        let _ = surface.send_configure();
    }

    fn popup_destroyed(&mut self, surface: PopupSurface) {
        self.pointer_scene_dirty = true;
        let before = self.popup_grab.len();
        self.popup_grab
            .retain(|p| p.wl_surface() != surface.wl_surface());
        if before > 0 && self.popup_grab.is_empty() {
            self.popup_refocus = true;
        }
    }

    /// Queue an interactive move (CSD header-bar drag) for the manager.
    fn move_request(&mut self, surface: ToplevelSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let Some(origin) = self.interactive_press(surface.wl_surface(), &seat, serial) else {
            return;
        };
        self.window_requests.push((
            surface.wl_surface().clone(),
            WindowRequest::Move(serial, origin),
        ));
    }

    /// Queue an interactive resize from `edges` for the manager.
    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        seat: wl_seat::WlSeat,
        serial: Serial,
        edges: smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::ResizeEdge,
    ) {
        let Some(origin) = self.interactive_press(surface.wl_surface(), &seat, serial) else {
            return;
        };
        self.window_requests.push((
            surface.wl_surface().clone(),
            WindowRequest::Resize(edges as u32, serial, origin),
        ));
    }

    /// Queue a client maximize request for the manager drain. The
    /// bare `send_configure` default would leave the client hanging
    /// in a state the scene never applies.
    fn maximize_request(&mut self, surface: ToplevelSurface) {
        self.window_requests
            .push((surface.wl_surface().clone(), WindowRequest::Maximize));
    }

    /// Queue a client unmaximize request for the manager drain.
    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        self.window_requests
            .push((surface.wl_surface().clone(), WindowRequest::Unmaximize));
    }

    /// Queue a client fullscreen request, with the output it named, for
    /// the manager drain.
    fn fullscreen_request(
        &mut self,
        surface: ToplevelSurface,
        output: Option<wl_output::WlOutput>,
    ) {
        let output = output
            .as_ref()
            .and_then(Output::from_resource)
            .map(|output| output.name());
        self.window_requests.push((
            surface.wl_surface().clone(),
            WindowRequest::Fullscreen(output),
        ));
    }

    /// Queue a client unfullscreen request for the manager drain.
    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        self.window_requests
            .push((surface.wl_surface().clone(), WindowRequest::Unfullscreen));
    }

    /// Queue a client minimize request for the manager drain.
    fn minimize_request(&mut self, surface: ToplevelSurface) {
        self.window_requests
            .push((surface.wl_surface().clone(), WindowRequest::Minimize));
    }

    /// Queue a window-menu request (header-bar right click) for the
    /// manager drain; the shell draws GNOME's window menu there.
    ///
    /// Mutter (xdg_toplevel_show_window_menu) shows the menu only for the
    /// serial of the latest press, with the pointer still on this surface
    /// or one of its subsurfaces (meta_wayland_pointer_get_grab_info, not
    /// requiring the button to be held: GTK asks on press and the release
    /// may already be in). Anything else, such as a client with no input
    /// at all, is ignored instead of opening a modal menu.
    fn show_window_menu(
        &mut self,
        surface: ToplevelSurface,
        seat: wl_seat::WlSeat,
        serial: Serial,
        location: smithay::utils::Point<i32, smithay::utils::Logical>,
    ) {
        if !self.seat.owns(&seat) || self.pointer_press_serial != Some(serial) {
            return;
        }
        let Some(mut focus) = self.seat.get_pointer().and_then(|p| p.current_focus()) else {
            return;
        };
        while focus != *surface.wl_surface() {
            let Some(parent) = smithay::wayland::compositor::get_parent(&focus) else {
                return;
            };
            focus = parent;
        }
        self.window_requests.push((
            surface.wl_surface().clone(),
            WindowRequest::Menu(location.x, location.y),
        ));
    }
}

impl State {
    /// Drain queued client window-state requests (the manager calls
    /// this from `reconcile`).
    pub(crate) fn take_window_requests(&mut self) -> Vec<(wl_surface::WlSurface, WindowRequest)> {
        std::mem::take(&mut self.window_requests)
    }

    /// Drain queued X11 manager events (the manager calls this from
    /// `reconcile`; xwayland feature only).
    #[cfg(feature = "xwayland")]
    pub(crate) fn take_x11_events(&mut self) -> Vec<crate::xwayland::X11ManagerEvent> {
        std::mem::take(&mut self.x11_events)
    }
}

impl CompositorHandler for State {
    fn destroyed(&mut self, surface: &wl_surface::WlSurface) {
        self.pointer_scene_dirty = true;
        self.initial_outputs.remove(surface);
        self.window_icons.remove(surface);
        self.protocols.color.surface_destroyed(surface);
    }

    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        // Normal clients carry our `ClientState`. With the xwayland
        // feature the XWayland server client instead carries
        // Smithay's `XWaylandClientData`, which holds the same
        // compositor state under its own field.
        if let Some(data) = client.get_data::<ClientState>() {
            return &data.compositor_state;
        }
        #[cfg(feature = "xwayland")]
        if let Some(data) = client.get_data::<smithay::xwayland::XWaylandClientData>() {
            return &data.compositor_state;
        }
        panic!("client without compositor state");
    }

    /// Work around a Smithay 0.7 layer-shell bug. When a client destroys
    /// a `zwlr_layer_surface_v1`, Smithay resets the surface's layer
    /// state to defaults (no anchors, zero size) but leaves its commit
    /// validator registered; the next commit on that `wl_surface` (GTK
    /// commits a null buffer right after destroying the role) then posts
    /// "width 0 requested without setting left and right anchors" and
    /// disconnects the client. This hook is registered when the surface
    /// is created, so it runs before Smithay's: for a surface whose layer
    /// role is gone it marks the meaningless pending state as anchored on
    /// every edge, which the validator accepts.
    ///
    /// The same hook holds a commit until its explicit-sync acquire point
    /// signals ([`explicit_sync`]).
    fn new_surface(&mut self, surface: &wl_surface::WlSurface) {
        self.protocols.color.track(surface);
        smithay::wayland::compositor::add_pre_commit_hook::<State, _>(
            surface,
            |state, _dh, surface| {
                crate::grid_trace::commit(state, surface, true);
                if state.dead_layer_surfaces.contains(&surface.id()) {
                    smithay::wayland::compositor::with_states(surface, |states| {
                        let mut cached = states
                            .cached_state
                            .get::<smithay::wayland::shell::wlr_layer::LayerSurfaceCachedState>();
                        cached.pending().anchor = smithay::wayland::shell::wlr_layer::Anchor::all();
                    });
                }
                #[cfg(feature = "drm")]
                explicit_sync::hold_until_acquired(state, surface);
            },
        );
    }

    fn commit(&mut self, surface: &wl_surface::WlSurface) {
        crate::grid_trace::commit(self, surface, false);
        crate::redraw_stats::commit(&self.panel_surfaces, surface);
        self.pointer_scene_dirty = true;
        self.commit_count = self.commit_count.wrapping_add(1);
        self.shell_turn.committed(surface);
        on_commit_buffer_handler::<State>(surface);
        crate::color_management::damage_changed(surface);
        self.check_color_representation_tree(surface);
        self.committed.push(surface);
        self.window_icons.commit(surface);
        self.popups.commit(surface);
        if let Some(smithay::desktop::PopupKind::Xdg(popup)) = self.popups.find_popup(surface) {
            if !popup.is_initial_configure_sent() {
                self.unconstrain_popup(&popup);
                let _ = popup.send_configure();
                // Only now: GTK keeps a popover open that is dismissed
                // before it has its place.
                if self.popup_unseen(&popup) {
                    popup.send_popup_done();
                }
            }
        }
        crate::layer::arrange_after_commit(self);
    }
}

impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl OutputHandler for State {}

/// Clipboard/drag-and-drop: advertised so toolkit clients accept the
/// display. Client copy/paste and primary selection round-trip
/// through the smithay selection state; both focuses mirror keyboard
/// focus (see [`State::sync_selection_focus`]). Compositor-provided
/// clipboard selections are a RemoteDesktop session's (SetSelection)
/// and the clipboard manager's retained copy of a gone client's
/// selection, and either selection may be an X11 client's
/// (`x11_selection`); [`clipboard_manager::CompositorSelection`] tells
/// them apart. Drag-and-drop pointer grabs are not served yet.
impl SelectionHandler for State {
    type SelectionUserData = clipboard_manager::CompositorSelection;

    fn new_selection(
        &mut self,
        ty: smithay::wayland::selection::SelectionTarget,
        source: Option<smithay::wayland::selection::SelectionSource>,
        _seat: Seat<Self>,
    ) {
        // A cleared clipboard reaches X11 from `retain_clipboard`.
        #[cfg(feature = "xwayland")]
        if source.is_some() || ty == smithay::wayland::selection::SelectionTarget::Primary {
            self.offer_selection_to_x11(ty, source.as_ref().map(|source| source.mime_types()));
        }
        if ty == smithay::wayland::selection::SelectionTarget::Clipboard {
            // A cleared clipboard reaches the remote sessions from
            // `retain_clipboard`, which may take it over first.
            if let Some(source) = &source {
                self.remote_clipboard
                    .client_selection(Some(source.mime_types()));
            }
            let offered = source.as_ref().map(|source| source.mime_types());
            self.clipboard_manager.client_selection(source);
            // A cleared clipboard reaches the history from
            // `retain_clipboard` too: the retained copy may take over.
            if let Some(offered) = offered {
                let generation = self.clipboard_manager.generation();
                self.clipboard_history
                    .client_selection(generation, Some(&offered));
            }
        }
    }

    /// A client pastes a remote session's selection (mutter's
    /// `meta_selection_source_remote_read_async`) or the retained copy
    /// (`meta_selection_source_memory_read_async`).
    fn send_selection(
        &mut self,
        ty: smithay::wayland::selection::SelectionTarget,
        mime_type: String,
        fd: std::os::fd::OwnedFd,
        _seat: Seat<Self>,
        user_data: &clipboard_manager::CompositorSelection,
    ) {
        #[cfg(feature = "xwayland")]
        if *user_data == clipboard_manager::CompositorSelection::X11 {
            self.read_x11_selection(ty, mime_type, fd);
            return;
        }
        if ty != smithay::wayland::selection::SelectionTarget::Clipboard {
            return;
        }
        match *user_data {
            clipboard_manager::CompositorSelection::Remote(session_id) => {
                self.remote_clipboard.transfer(session_id, &mime_type, fd)
            }
            clipboard_manager::CompositorSelection::Retained(generation) => {
                self.clipboard_manager.serve(generation, &mime_type, fd);
            }
            clipboard_manager::CompositorSelection::History(id) => {
                self.serve_clipboard_history(id, &mime_type, fd);
            }
            // Read above; never set without the xwayland feature.
            clipboard_manager::CompositorSelection::X11 => {}
        }
    }
}

impl ClientDndGrabHandler for State {
    fn started(
        &mut self,
        source: Option<smithay::reexports::wayland_server::protocol::wl_data_source::WlDataSource>,
        icon: Option<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
        seat: Seat<Self>,
    ) {
        use smithay::reexports::wayland_server::Resource;
        self.dnd_icon = icon;
        let source_id = source.as_ref().map(|s| s.id());
        self.protocols.toplevel_drag.drag_started(source);
        // The surface the drag was pressed on belongs to the client that
        // started it; the grab is not installed yet, the press's is.
        let starter_id = source_id.or_else(|| {
            seat.get_pointer()
                .and_then(|pointer| pointer.grab_start_data())
                .and_then(|start| start.focus)
                .or_else(|| {
                    seat.get_touch()
                        .and_then(|touch| touch.grab_start_data())
                        .and_then(|start| start.focus)
                })
                .map(|(surface, _)| surface.id())
        });
        self.client_dnd_shell = starter_id
            .and_then(|id| self.dh.get_client(id).ok())
            .is_some_and(|client| ClientState::privileged(&client, |data| data.supervised_shell));
    }

    fn dropped(
        &mut self,
        _target: Option<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
        _validated: bool,
        _seat: Seat<Self>,
    ) {
        self.dnd_icon = None;
        self.client_dnd_shell = false;
        self.protocols.toplevel_drag.drag_ended();
    }

    fn drop_performed_without_target(
        &mut self,
        source: &smithay::reexports::wayland_server::protocol::wl_data_source::WlDataSource,
        _seat: Seat<Self>,
    ) -> bool {
        self.protocols.toplevel_drag.performs_drop(source)
    }
}

impl State {
    /// The icon of the drag in progress, if any (and still alive).
    pub fn dnd_icon(
        &self,
    ) -> Option<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface> {
        use smithay::reexports::wayland_server::Resource;
        self.dnd_icon.clone().filter(|s| s.is_alive())
    }

    /// Whether a drag a client started is under way that the overview
    /// answers (#1189): not the supervised shell's own, whose dash and
    /// app-grid drags happen inside the overview and are the shell's.
    pub fn client_dnd_overview_active(&self) -> bool {
        !self.client_dnd_shell && self.client_dnd_active()
    }
}
impl ServerDndGrabHandler for State {}

impl DataDeviceHandler for State {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl PrimarySelectionHandler for State {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.primary_selection_state
    }
}

impl SeatHandler for State {
    type KeyboardFocus = wl_surface::WlSurface;
    type PointerFocus = wl_surface::WlSurface;
    type TouchFocus = wl_surface::WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    /// Keyboard focus moved: a shortcuts inhibitor suspended with
    /// Super+Escape applies again once its surface is focused anew, as
    /// in Mutter (#89).
    fn focus_changed(&mut self, _seat: &Seat<Self>, focused: Option<&wl_surface::WlSurface>) {
        osk::trace_keyboard_focus(focused);
        if let Some(surface) = focused {
            self.reactivate_inhibitor(surface);
        }
        // Text inputs must be enabled anew after `enter` (#349).
        self.protocols.text_inputs.focus_changed();
        // Pads follow keyboard focus (meta_wayland_tablet_seat_set_pad_focus).
        // The keyboard is still locked here, so pass the new focus on.
        self.focus_tablet_pads(focused);
    }

    /// A client set the cursor (wl_pointer.set_cursor or a
    /// `wp_cursor_shape_v1` shape); drawn by `cursor.rs` (#342).
    fn cursor_image(
        &mut self,
        _seat: &Seat<Self>,
        image: smithay::input::pointer::CursorImageStatus,
    ) {
        self.cursor_image = image;
    }
}

impl State {
    /// Give every pad the keyboard focus, paired with its tablet; a pad
    /// without a connected tablet has no focus (Mutter's
    /// `meta_wayland_tablet_pad_set_focus`).
    pub(crate) fn sync_tablet_pads(&mut self) {
        let focus = self.seat.get_keyboard().and_then(|k| k.current_focus());
        self.focus_tablet_pads(focus.as_ref());
    }

    /// Never call `KeyboardHandle::current_focus` from here: inside
    /// `SeatHandler::focus_changed` the keyboard's lock is held.
    fn focus_tablet_pads(&mut self, focus: Option<&wl_surface::WlSurface>) {
        use smithay::wayland::tablet_manager::TabletSeatTrait;
        let tablets = self.seat.tablet_seat();
        // libinput's clock: the mode switch time on a focus change.
        let time = smithay::utils::Clock::<smithay::utils::Monotonic>::new()
            .now()
            .as_millis();
        for (pad, tablet) in &self.tablet_pads {
            let Some(handle) = tablets.get_pad(pad) else {
                continue;
            };
            let tablet = tablet.as_ref().and_then(|t| tablets.get_tablet(t));
            handle.set_focus(
                focus,
                tablet.as_ref(),
                smithay::utils::SERIAL_COUNTER.next_serial(),
                time,
            );
        }
    }
}

/// Wayland seat name shared by the protocol state, the token store's
/// seat binding, and the control hub.
pub const SEAT_NAME: &str = "tuna-seat";

impl State {
    /// Fit a popup onto the output under its parent using the client's
    /// positioner constraint adjustments (flip, slide, resize in protocol
    /// order). Parents are toplevels (positioned relative to their window
    /// geometry) or layer surfaces (relative to the surface). Nested
    /// popups keep their positioner geometry, except a strip window's:
    /// those are fitted to the primary too, measured from the toplevel.
    pub(crate) fn unconstrain_popup(&self, popup: &PopupSurface) {
        use smithay::utils::{Logical, Point, Rectangle};
        let Some(parent) = popup.get_parent_surface() else {
            return;
        };
        // A submenu of a strip window is clipped with it, so it is
        // constrained from the toplevel its menus hang off.
        let (root, offset) = self.popup_root(parent.clone());
        let strip = self.strip_popup_parents.contains(&root);
        let (parent, offset) = if strip {
            (root, offset)
        } else {
            (parent, Point::default())
        };
        let base: Point<i32, Logical> = if let Some(window_loc) = self.window_origins.get(&parent) {
            // Positioners are relative to the parent's window geometry,
            // which is exactly the window rect the manager tracks.
            *window_loc
        } else if let Some(origin) = crate::layer::layer_origin(self, &parent) {
            origin.into()
        } else {
            return;
        };
        let output = self
            .outputs
            .iter()
            .map(|e| Rectangle::<i32, Logical>::new(e.loc.into(), e.size))
            .find(|r| !strip && r.contains(base))
            .or_else(|| {
                self.outputs
                    .iter()
                    .find(|e| e.primary)
                    .map(|e| Rectangle::new(e.loc.into(), e.size))
            });
        let Some(output) = output else {
            return;
        };
        let target = Rectangle::new(output.loc - base - offset, output.size);
        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }

    /// The surface the popups above `surface` hang off, and where
    /// `surface` is from its window geometry.
    fn popup_root(
        &self,
        mut surface: wl_surface::WlSurface,
    ) -> (
        wl_surface::WlSurface,
        smithay::utils::Point<i32, smithay::utils::Logical>,
    ) {
        let mut offset = smithay::utils::Point::default();
        while let Some(smithay::desktop::PopupKind::Xdg(popup)) = self.popups.find_popup(&surface) {
            let Some(parent) = popup.get_parent_surface() else {
                break;
            };
            offset += popup.with_pending_state(|state| state.geometry.loc);
            surface = parent;
        }
        (surface, offset)
    }

    /// Dismiss every grabbed popup (outside click): `popup_done` to each,
    /// newest first. Returns whether anything was dismissed.
    pub(crate) fn dismiss_popup_grab(&mut self) -> bool {
        if self.popup_grab.is_empty() {
            return false;
        }
        for popup in self.popup_grab.drain(..).rev() {
            popup.send_popup_done();
        }
        self.popup_refocus = true;
        true
    }

    /// The session locks: GNOME closes its own shell menus (the date
    /// menu, quick settings), so `popup_done` goes to each grabbed popup
    /// of the supervised shell, newest first (a GTK popover holding its
    /// toolkit grab would otherwise keep the lock screen's keys in the
    /// same client). An application's grab is kept: GNOME's modal stage
    /// grab revokes Mutter's Wayland popup grab without dismissing it,
    /// so the lock holds the keyboard meanwhile and `unlock_input`
    /// hands it back to that popup. Nothing is handed the keyboard back
    /// here. Returns whether a shell grab was dismissed.
    pub fn dismiss_shell_popup_grab_for_lock(&mut self) -> bool {
        let (shell, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.popup_grab)
            .into_iter()
            .partition(|popup| {
                popup.wl_surface().client().is_some_and(|client| {
                    ClientState::privileged(&client, |data| data.supervised_shell)
                })
            });
        self.popup_grab = kept;
        for popup in shell.iter().rev() {
            popup.send_popup_done();
        }
        self.popup_refocus = false;
        !shell.is_empty()
    }

    /// Take the "hand keyboard focus back" flag (see `popup_refocus`).
    pub(crate) fn take_popup_refocus(&mut self) -> bool {
        std::mem::take(&mut self.popup_refocus)
    }

    /// Client that owns the active popup grab, if any.
    pub(crate) fn popup_grab_owner(
        &self,
    ) -> Option<smithay::reexports::wayland_server::backend::ClientId> {
        self.popup_grab
            .first()
            .and_then(|p| p.wl_surface().client())
            .map(|c| c.id())
    }

    /// Whether an explicit popup grab is active.
    pub fn popup_grab_active(&self) -> bool {
        !self.popup_grab.is_empty()
    }

    /// Keyboard owner at the deepest surviving level of an explicit grab.
    pub(crate) fn popup_grab_surface(&self) -> Option<&wl_surface::WlSurface> {
        self.popup_grab.last().map(|popup| popup.wl_surface())
    }

    /// The toplevel or layer surface the explicit grab's popup chain
    /// hangs off, if a grab is active and its root is still alive.
    pub(crate) fn popup_grab_root(&self) -> Option<wl_surface::WlSurface> {
        let popup = self.popup_grab.first()?;
        smithay::desktop::find_popup_root_surface(&smithay::desktop::PopupKind::Xdg(popup.clone()))
            .ok()
    }

    /// Whether a grabbed popup of the layer surface that holds the
    /// keyboard exclusively is open: a shell menu, such as the dock's
    /// window previews.
    pub(crate) fn shell_menu_open(&self) -> bool {
        self.popup_grab_root()
            .is_some_and(|root| crate::layer::exclusive_keyboard_layer(self) == Some(root))
    }

    /// Whether `surface` is a popup holding (part of) the explicit grab.
    pub(crate) fn popup_grabbed(&self, surface: &wl_surface::WlSurface) -> bool {
        self.popup_grab.iter().any(|p| p.wl_surface() == surface)
    }

    /// The window-level surface holding the keyboard: the focused
    /// surface, or for a popup (a grabbed menu, a GtkPopover's entry)
    /// the toplevel or layer surface its chain hangs off. Mutter's popup
    /// grab steers wl_keyboard to the topmost popup
    /// (meta-wayland-popup.c popup_grab_get_focus_surface) while the
    /// focus window, the one meta_window_has_focus names and the
    /// activated toplevel, stays the popup's parent.
    pub(crate) fn keyboard_focus_root(&self) -> Option<wl_surface::WlSurface> {
        let focus = self.seat.get_keyboard()?.current_focus()?;
        Some(
            self.popups
                .find_popup(&focus)
                .and_then(|popup| smithay::desktop::find_popup_root_surface(&popup).ok())
                .unwrap_or(focus),
        )
    }

    /// Number of physically held keys, without exposing their identities.
    /// Whether a client surface holds pointer focus: only then does its
    /// cursor request apply; elsewhere the compositor shows its arrow.
    pub fn pointer_focused(&self) -> bool {
        self.seat
            .get_pointer()
            .is_some_and(|pointer| pointer.current_focus().is_some())
    }

    pub fn pressed_key_count(&self) -> usize {
        self.seat
            .get_keyboard()
            .map_or(0, |keyboard| keyboard.pressed_keys().len())
    }

    /// Query real client DnD ownership, independently of optional icon lifetime.
    pub(crate) fn client_dnd_active(&self) -> bool {
        smithay::wayland::selection::data_device::client_dnd_active(&self.seat)
    }

    /// Whether a client pointer drag owns the seat's pointer grab.
    pub fn client_dnd_pointer(&self) -> bool {
        self.seat.get_pointer().is_some_and(|pointer| {
            pointer
                .with_grab(|_, grab| {
                    grab.is::<smithay::wayland::selection::data_device::DnDGrab<Self>>()
                })
                .unwrap_or(false)
        })
    }

    /// If a client touch drag owns the seat's touch grab, return its slot
    /// and starting location.
    pub fn client_dnd_touch(
        &self,
    ) -> Option<(
        smithay::backend::input::TouchSlot,
        smithay::utils::Point<f64, smithay::utils::Logical>,
    )> {
        let touch = self.seat.get_touch()?;
        let is_dnd = touch
            .with_grab(|_, grab| {
                grab.is::<smithay::wayland::selection::data_device::DnDGrab<Self>>()
            })
            .unwrap_or(false);
        is_dnd
            .then(|| touch.grab_start_data())
            .flatten()
            .map(|start| (start.slot, start.location))
    }

    pub(crate) fn cancel_client_dnd(&mut self, time: u32) -> bool {
        let seat = self.seat.clone();
        // Mutter's Escape: the toplevel drag's window returns to its start.
        self.protocols.toplevel_drag.set_cancelling(true);
        let cancelled = smithay::wayland::selection::data_device::cancel_client_dnd(
            &seat,
            self,
            smithay::utils::SERIAL_COUNTER.next_serial(),
            time,
        );
        self.protocols.toplevel_drag.set_cancelling(false);
        cancelled
    }

    /// Seat for capability attachment and input routing.
    pub(crate) fn seat_mut(&mut self) -> &mut Seat<State> {
        &mut self.seat
    }

    /// Mirror keyboard focus into selection focus: the newly focused
    /// client's data device and primary device receive the current
    /// offers, if any. `None` clears both. Surfaces from gone clients
    /// resolve to no client, which also clears.
    pub(crate) fn sync_selection_focus(&mut self, surface: Option<&wl_surface::WlSurface>) {
        let client = surface.and_then(|s| self.dh.get_client(s.id()).ok());
        set_data_device_focus(&self.dh, &self.seat, client.clone());
        set_primary_focus(&self.dh, &self.seat, client);
    }

    /// Number of currently mapped toplevel surfaces.
    pub fn toplevel_count(&self) -> usize {
        self.xdg_shell_state.toplevel_surfaces().len()
    }

    /// Currently mapped toplevel surfaces, for frame production.
    pub fn toplevels(&self) -> Vec<ToplevelSurface> {
        self.xdg_shell_state.toplevel_surfaces().to_vec()
    }

    /// The first mapped toplevel's Wayland surface, if any.
    pub fn first_toplevel_surface(
        &self,
    ) -> smithay::reexports::wayland_server::protocol::wl_surface::WlSurface {
        self.xdg_shell_state.toplevel_surfaces()[0]
            .wl_surface()
            .clone()
    }

    /// Window sessions (xdg-session-management): the store and the
    /// sessions clients hold.
    pub fn window_sessions(&self) -> &xdg_session::WindowSessions {
        &self.window_sessions
    }

    /// Window sessions, to attach the store or save it.
    pub fn window_sessions_mut(&mut self) -> &mut xdg_session::WindowSessions {
        &mut self.window_sessions
    }
}

delegate_xdg_shell!(State);
#[cfg(feature = "xwayland")]
delegate_xwayland_shell!(State);
delegate_data_device!(State);
delegate_primary_selection!(State);
delegate_compositor!(State);
delegate_shm!(State);
delegate_seat!(State);
delegate_output!(State);

/// A manually-driven compositor for tests: no backend, and no event loop
/// beyond the one holding security-context listeners, which [`pump`]
/// polls without blocking.
///
/// [`pump`]: TestCompositor::pump
pub struct TestCompositor {
    pub display: Display<State>,
    pub state: State,
    security_listeners: calloop::EventLoop<'static, SecurityListenerData>,
    /// Clients accepted on security-context listeners, in accept order.
    security_clients: Vec<Client>,
    /// Accept attempts on security-context listeners that failed.
    security_accept_failures: u32,
}

/// What a test's security-context listener needs to admit a client, and
/// its count of failed accepts.
type SecurityListenerData = (DisplayHandle, Vec<Client>, u32);

impl Default for TestCompositor {
    fn default() -> Self {
        Self::new()
    }
}

impl State {
    /// Protocol state shared by the headless test helper and the nested
    /// runtime: compositor, shm, xdg-shell, layer-shell, seat, and output
    /// globals.
    pub fn new(dh: &DisplayHandle) -> Self {
        let mut seat_state = SeatState::new();
        let seat = seat_state.new_wl_seat(dh, SEAT_NAME);
        State {
            window_icons: window_icons::WindowIcons::new(dh),
            // v6 (GNOME 51's): preferred buffer scale goes out per surface
            // (`send_surface_scales` in the runtime).
            compositor_state: CompositorState::new_v6::<State>(dh),
            shm_state: ShmState::new::<State>(dh, vec![]),
            xdg_shell_state: XdgShellState::new::<State>(dh),
            _output_manager_state: OutputManagerState::new_with_xdg_output::<State>(dh),
            seat_state,
            seat,
            dh: dh.clone(),
            // Only the supervised shell may place layer surfaces (#1048):
            // GNOME has no client-placed shell layers at all, and Mutter
            // hides privileged globals from clients that lack the
            // capability (meta-wayland-x11-interop.c `x11_interop_filter`).
            layer_shell_state: WlrLayerShellState::new_with_filter::<State, _>(dh, |client| {
                ClientState::privileged(client, |data| data.supervised_shell)
            }),
            data_device_state: DataDeviceState::new::<State>(dh),
            dnd_icon: None,
            client_dnd_shell: false,
            cursor_image: smithay::input::pointer::CursorImageStatus::default_named(),
            tablet_cursor: None,
            tablet_cursor_images: std::collections::HashMap::new(),
            tablet_pads: Vec::new(),
            primary_selection_state: PrimarySelectionState::new::<State>(dh),
            remote_clipboard: Default::default(),
            clipboard_manager: Default::default(),
            clipboard_history: Default::default(),
            panel_surfaces: Vec::new(),
            fullscreen_outputs: Vec::new(),
            top_bar_hidden: false,
            dead_layer_surfaces: std::collections::HashSet::new(),
            committed: Default::default(),
            popups: smithay::desktop::PopupManager::default(),
            popup_grab: Vec::new(),
            lock_focus_surface: None,
            popup_refocus: false,
            panel_leaves: popup_focus::PanelLeaves::default(),
            touch_presses: std::collections::HashMap::new(),
            held_focus: None,
            window_origins: std::collections::HashMap::new(),
            strip_popup_parents: std::collections::HashSet::new(),
            pointer_scene_dirty: true,
            pointer_reported_away: None,
            commit_count: 0,
            shell_turn: Default::default(),
            initial_outputs: std::collections::HashMap::new(),
            strip_focused_output: None,
            outputs: Vec::new(),
            retired_output_globals: Vec::new(),
            window_requests: Vec::new(),
            pointer_press_serial: None,
            startup: startup::StartupNotification::default(),
            closed_toplevel_parents: std::collections::HashMap::new(),
            pongs: Vec::new(),
            protocols: protocols::Protocols::new(dh),
            frame_timing: frame_timing::FrameTiming::new(dh),
            lock_protocol: session_lock::LockProtocol::new(dh),
            window_sessions: xdg_session::WindowSessions::new(dh),
            #[cfg(feature = "xwayland")]
            xwm: None,
            #[cfg(feature = "xwayland")]
            x11_events: Vec::new(),
            #[cfg(feature = "xwayland")]
            x11_selections: Default::default(),
            #[cfg(feature = "xwayland")]
            xwayland_shell_state: smithay::wayland::xwayland_shell::XWaylandShellState::new::<State>(
                dh,
            ),
        }
    }

    /// Set the primary output geometry for layer-surface arrange
    /// (tests call this with their fixture size at setup). With no
    /// entries yet this registers a virtual primary entry, so the
    /// single-output path stays the one-entry case.
    pub fn set_output_size(&mut self, width: i32, height: i32) {
        let size = smithay::utils::Size::from((width, height));
        match self.outputs.iter_mut().find(|entry| entry.primary) {
            Some(entry) => entry.size = size,
            None => self.outputs.push(OutputEntry {
                output: None,
                global: None,
                name: "tuna-0".to_owned(),
                size,
                loc: (0, 0),
                primary: true,
            }),
        }
    }

    /// Register an output in the inventory (upsert by name): the
    /// runtime calls this once per output at launch and on hotplug
    /// add. The first entry registered becomes primary; later entries
    /// tile to the right of the existing row, so every output owns a
    /// distinct slice of the global space with no overlap.
    pub fn add_output(&mut self, name: &str, output: Option<Output>, width: i32, height: i32) {
        let size = smithay::utils::Size::from((width, height));
        if let Some(entry) = self.outputs.iter_mut().find(|entry| entry.name == name) {
            entry.output = output;
            entry.size = size;
            return;
        }
        let primary = self.outputs.is_empty();
        let x = self
            .outputs
            .iter()
            .map(|entry| entry.loc.0 + entry.size.w.max(0))
            .max()
            .unwrap_or(0);
        self.outputs.push(OutputEntry {
            output,
            global: None,
            name: name.to_owned(),
            size,
            loc: (x, 0),
            primary,
        });
    }

    /// Place a registered output at a logical position (GNOME's
    /// arrangement from monitors.xml, #59). Unknown names are ignored.
    pub fn set_output_location(&mut self, name: &str, loc: (i32, i32)) {
        if let Some(entry) = self.outputs.iter_mut().find(|entry| entry.name == name) {
            entry.loc = loc;
        }
    }

    /// Record the registry global id for a registered output (from
    /// `create_global`): removal un-advertises it. Unknown names are
    /// ignored — virtual entries never advertise.
    pub fn note_output_global(&mut self, name: &str, id: GlobalId) {
        if let Some(entry) = self.outputs.iter_mut().find(|entry| entry.name == name) {
            entry.global = Some(id);
        }
    }

    /// Drop an output from the inventory; a surviving first entry
    /// takes over primary. Callers snapshot [`output_slices`](Self::output_slices)
    /// first and re-home windows once the inventory is current (see
    /// [`WindowManager::relocate_for_monitors_changed`](crate::windows::WindowManager::relocate_for_monitors_changed)
    /// and [`WindowManager::reapply_derived_layouts`](crate::windows::WindowManager::reapply_derived_layouts)),
    /// so no window is stranded.
    /// Real entries withdraw their global, so clients see the hotplug
    /// removal live; it stays bindable until the runtime destroys it
    /// ([`take_retired_output_globals`](Self::take_retired_output_globals)),
    /// so a client binding it as it goes is not disconnected. Virtual
    /// entries just drop. A lock surface on the output goes with it: the
    /// output that next takes the name waits for one of its own.
    /// Returns whether an entry was removed.
    pub fn remove_output(&mut self, name: &str) -> bool {
        let Some(index) = self.outputs.iter().position(|entry| entry.name == name) else {
            return false;
        };
        let was_primary = self.outputs[index].primary;
        if let Some(id) = self.outputs[index].global.take() {
            self.dh.disable_global::<State>(id.clone());
            self.retired_output_globals.push(id);
        }
        self.outputs.remove(index);
        self.protocols.color.output_removed(name);
        self.forget_output_lock_surface(name);
        if was_primary {
            if let Some(first) = self.outputs.first_mut() {
                first.primary = true;
            }
        }
        true
    }

    /// The withdrawn globals of removed outputs, for the runtime to
    /// destroy once clients have seen the removal (Mutter destroys its
    /// wl_output global after `wl_global_remove`; niri waits 10 s).
    pub fn take_retired_output_globals(&mut self) -> Vec<GlobalId> {
        std::mem::take(&mut self.retired_output_globals)
    }

    /// Move the dock anchor: mark `name` primary, clearing the flag
    /// elsewhere. Returns whether the entry exists.
    pub fn set_primary(&mut self, name: &str) -> bool {
        if !self.outputs.iter().any(|entry| entry.name == name) {
            return false;
        }
        for entry in &mut self.outputs {
            entry.primary = entry.name == name;
        }
        true
    }

    /// Geometry readers arrange against: the primary entry's size,
    /// or zero when the inventory is empty.
    pub fn primary_size(&self) -> smithay::utils::Size<i32, smithay::utils::Logical> {
        self.outputs
            .iter()
            .find(|entry| entry.primary)
            .map(|entry| entry.size)
            .unwrap_or_default()
    }

    /// Geometry for one named output (layer surfaces bound to it), or
    /// the primary entry's when the name is unknown or unbound: an
    /// unbound surface behaves like today's global one.
    pub fn size_for_output(
        &self,
        name: Option<&str>,
    ) -> smithay::utils::Size<i32, smithay::utils::Logical> {
        name.and_then(|name| {
            self.outputs
                .iter()
                .find(|entry| entry.name == name)
                .map(|entry| entry.size)
        })
        .unwrap_or_else(|| self.primary_size())
    }

    /// Top-left corner of one named output in the global space, or the
    /// primary entry's when unknown: placement falls back to the
    /// primary slice, matching [`size_for_output`](Self::size_for_output).
    pub fn loc_for_output(&self, name: Option<&str>) -> (i32, i32) {
        name.and_then(|name| {
            self.outputs
                .iter()
                .find(|entry| entry.name == name)
                .map(|entry| entry.loc)
        })
        .unwrap_or_else(|| {
            self.outputs
                .iter()
                .find(|entry| entry.primary)
                .map(|entry| entry.loc)
                .unwrap_or((0, 0))
        })
    }

    /// Wire records for the shell, primary first: the inventory as the
    /// shell already knows how to paint it — size, primary, handles
    /// implied by the bound surfaces.
    /// Output chosen for a new window: scroll mode's focused output
    /// (ADR 0019), else [`Self::pointer_focus_output`]. Placement and the
    /// first fractional-scale event use the same policy.
    pub(crate) fn new_window_output(&self) -> Option<&OutputEntry> {
        self.strip_focused_output
            .as_ref()
            .and_then(|name| self.outputs.iter().find(|entry| &entry.name == name))
            .or_else(|| self.pointer_focus_output())
    }

    /// Where the seat's pointer is. The seat itself holds another point
    /// while Xwayland is told one (`pointer_reported_away`).
    pub(crate) fn pointer_location(
        &self,
    ) -> Option<smithay::utils::Point<f64, smithay::utils::Logical>> {
        let seat = self.seat.get_pointer()?.current_location();
        Some(match self.pointer_reported_away {
            Some((told, real)) if told == seat => real,
            _ => seat,
        })
    }

    /// The output of the pointer, else keyboard focus, else the primary.
    pub(crate) fn pointer_focus_output(&self) -> Option<&OutputEntry> {
        let pointer = self.pointer_location();
        let focused = self
            .keyboard_focus_root()
            .and_then(|s| self.window_origins.get(&s).copied());
        self.outputs
            .iter()
            .find(|entry| {
                pointer.is_some_and(|p| {
                    smithay::utils::Rectangle::new(entry.loc.into(), entry.size)
                        .to_f64()
                        .contains(p)
                })
            })
            .or_else(|| {
                self.outputs.iter().find(|entry| {
                    focused.is_some_and(|p| {
                        smithay::utils::Rectangle::new(entry.loc.into(), entry.size).contains(p)
                    })
                })
            })
            .or_else(|| self.outputs.iter().find(|entry| entry.primary))
    }

    /// First preferred scale before a new window has committed a buffer.
    pub fn initial_window_scale(&self) -> f64 {
        self.new_window_output()
            .and_then(|entry| entry.output.as_ref())
            .map(|output| output.current_scale().fractional_scale())
            .unwrap_or(self.protocols.preferred_scale)
    }

    /// Logical monitor selected by maximum overlap, including nested outputs.
    pub fn monitor_geometry(
        &self,
        rect: smithay::utils::Rectangle<i32, smithay::utils::Logical>,
    ) -> smithay::utils::Rectangle<i32, smithay::utils::Logical> {
        self.outputs
            .iter()
            .max_by_key(|e| {
                let r = smithay::utils::Rectangle::new(e.loc.into(), e.size);
                (
                    r.intersection(rect)
                        .map_or(0i64, |i| i64::from(i.size.w) * i64::from(i.size.h)),
                    e.primary,
                )
            })
            .map(|e| smithay::utils::Rectangle::new(e.loc.into(), e.size))
            .unwrap_or(rect)
    }

    /// Scale of the output a logical rect overlaps most (the primary on
    /// a tie or no overlap), as niri picks it for a window (#59).
    pub fn scale_for(
        &self,
        rect: smithay::utils::Rectangle<i32, smithay::utils::Logical>,
    ) -> smithay::output::Scale {
        let overlap = |entry: &OutputEntry| {
            let area = smithay::utils::Rectangle::new(entry.loc.into(), entry.size);
            area.intersection(rect).map_or(0, |i| i.size.w * i.size.h)
        };
        self.outputs
            .iter()
            .filter(|entry| entry.output.is_some())
            .max_by_key(|entry| (overlap(entry), entry.primary))
            .and_then(|entry| entry.output.as_ref())
            .map(|output| output.current_scale())
            .unwrap_or(smithay::output::Scale::Integer(1))
    }

    /// Every registered output's name and logical rectangle, in
    /// registration order: the layout windows are re-homed against when
    /// outputs change.
    pub fn output_slices(
        &self,
    ) -> Vec<(
        String,
        smithay::utils::Rectangle<i32, smithay::utils::Logical>,
    )> {
        self.outputs
            .iter()
            .map(|e| {
                (
                    e.name.clone(),
                    smithay::utils::Rectangle::new(e.loc.into(), e.size),
                )
            })
            .collect()
    }

    /// Every registered output with its protocol object: name, output,
    /// logical position, primary flag.
    /// The primary output's name.
    pub fn primary_output_name(&self) -> Option<String> {
        self.outputs
            .iter()
            .find(|e| e.primary)
            .or_else(|| self.outputs.first())
            .map(|e| e.name.clone())
    }

    pub fn output_entries(&self) -> Vec<(String, Output, (i32, i32), bool)> {
        self.outputs
            .iter()
            .filter_map(|e| Some((e.name.clone(), e.output.clone()?, e.loc, e.primary)))
            .collect()
    }

    /// Each output's name and logical `(width, height)`.
    pub fn output_logical_sizes(&self) -> Vec<(String, (i32, i32))> {
        self.outputs
            .iter()
            .map(|entry| (entry.name.clone(), (entry.size.w, entry.size.h)))
            .collect()
    }

    /// Native barrier geometry shares the live primary and logical output inventory.
    pub fn hot_corner_outputs(
        &self,
    ) -> Vec<(
        smithay::utils::Rectangle<i32, smithay::utils::Logical>,
        bool,
    )> {
        self.outputs
            .iter()
            .map(|entry| {
                (
                    smithay::utils::Rectangle::new(entry.loc.into(), entry.size),
                    entry.primary,
                )
            })
            .collect()
    }

    /// Overview input uses the compositor's current logical output geometry,
    /// including primary changes, negative origins, scale changes and hotplug.
    /// A client's drag-and-drop in progress lets the hot corner answer hover
    /// (see [`State::client_dnd_overview_active`]).
    pub fn overview_trigger_action(
        &self,
        triggers: &mut crate::windows::TriggerState,
        input: &crate::windows::ManagerInput,
        overview_open: bool,
        pointer: smithay::utils::Point<f64, smithay::utils::Logical>,
    ) -> crate::windows::TriggerAction {
        let client_drag = self.client_dnd_overview_active()
            && match input {
                crate::windows::ManagerInput::TouchMotion { slot, .. } => {
                    self.client_dnd_touch().is_some_and(|(drag_slot, _)| {
                        drag_slot == smithay::backend::input::TouchSlot::from(Some(*slot))
                    })
                }
                crate::windows::ManagerInput::Motion { .. }
                | crate::windows::ManagerInput::CornerPressure { .. } => self.client_dnd_pointer(),
                _ => true,
            };
        triggers.set_client_drag(client_drag);
        let action = triggers.feed_on_outputs(
            input,
            overview_open,
            pointer,
            self.outputs.iter().map(|entry| {
                (
                    smithay::utils::Rectangle::new(entry.loc.into(), entry.size),
                    entry.primary,
                )
            }),
        );
        // A press acts on the Activities button, which a hidden bar lacks.
        let press = matches!(
            input,
            crate::windows::ManagerInput::Button { .. }
                | crate::windows::ManagerInput::TouchDown { .. }
        );
        if press && self.top_bar_out_of_view() {
            return crate::windows::TriggerAction::None;
        }
        action
    }

    /// Whether `pointer` is on the primary output's Activities control;
    /// never while the top bar is hidden.
    pub fn overview_activities_at(
        &self,
        triggers: &crate::windows::TriggerState,
        pointer: smithay::utils::Point<f64, smithay::utils::Logical>,
    ) -> bool {
        !self.top_bar_out_of_view()
            && triggers.activities_at(
                pointer,
                self.outputs.iter().map(|entry| {
                    (
                        smithay::utils::Rectangle::new(entry.loc.into(), entry.size),
                        entry.primary,
                    )
                }),
            )
    }

    /// Bounding logical desktop dimensions, independent of the primary output.
    /// Negative origins are translated to the desktop bounding box for size.
    pub fn desktop_size(&self) -> (i32, i32) {
        let bounds = self
            .outputs
            .iter()
            .filter(|e| e.size.w > 0 && e.size.h > 0)
            .map(|e| {
                let x = i64::from(e.loc.0);
                let y = i64::from(e.loc.1);
                (x, y, x + i64::from(e.size.w), y + i64::from(e.size.h))
            })
            .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)));
        bounds
            .map(|(left, top, right, bottom)| {
                (
                    (right - left).min(i64::from(i32::MAX)) as i32,
                    (bottom - top).min(i64::from(i32::MAX)) as i32,
                )
            })
            .unwrap_or((0, 0))
    }

    /// Shell-facing output inventory.
    pub fn output_infos(&self) -> Vec<tuna_shell_control::OutputInfo> {
        let mut entries: Vec<&OutputEntry> = self.outputs.iter().collect();
        entries.sort_by_key(|entry| (!entry.primary, entry.loc.0));
        entries
            .into_iter()
            .map(|entry| tuna_shell_control::OutputInfo {
                name: entry.name.clone(),
                width: entry.size.w,
                height: entry.size.h,
                primary: entry.primary,
            })
            .collect()
    }

    /// Protocol handle of the primary output, for frame callbacks.
    pub fn primary_output(&self) -> Option<Output> {
        self.outputs
            .iter()
            .find(|entry| entry.primary)
            .and_then(|entry| entry.output.clone())
    }

    /// What the shell's on-screen keyboard follows (#349): the text field
    /// holding input-method focus and the input-panel request its client
    /// committed since the last call, taken. While `locked` neither leaves
    /// the session, so nothing about it reaches the lock screen.
    pub fn on_screen_keyboard(
        &mut self,
        locked: bool,
    ) -> (
        Option<tuna_shell_control::TextFieldFocus>,
        Option<osk::InputPanel>,
    ) {
        let focus = self.seat.get_keyboard().and_then(|k| k.current_focus());
        let inputs = &mut self.protocols.text_inputs;
        let panel = inputs.take_panel(focus.as_ref()).filter(|_| !locked);
        let field = if locked {
            None
        } else {
            inputs.focus(focus.as_ref())
        };
        (field, panel)
    }
}

impl TestCompositor {
    /// How many live surfaces colour management tracks.
    pub fn tracked_color_surfaces(&self) -> usize {
        self.state.protocols.color.tracked_surfaces().count()
    }

    /// Create the display and advertise compositor, shm, xdg-shell,
    /// layer-shell, and the data-device manager.
    pub fn new() -> Self {
        let display: Display<State> = Display::new().unwrap();
        let dh = display.handle();
        let state = State::new(&dh);
        Self {
            display,
            state,
            security_listeners: calloop::EventLoop::try_new().unwrap(),
            security_clients: Vec::new(),
            security_accept_failures: 0,
        }
    }

    /// Attach a client connected through `stream`.
    pub fn add_client(&mut self, stream: UnixStream) -> Client {
        self.display
            .handle()
            .insert_client(stream, Arc::new(ClientState::default()))
            .unwrap()
    }

    /// Attach the private server-owned input-method connection in native
    /// protocol fixtures. Public clients must use `add_client`; executable
    /// names, PIDs and application metadata do not grant this authority.
    pub fn add_ime_bridge_client(&mut self, stream: UnixStream) -> Client {
        self.display
            .handle()
            .insert_client(stream, Arc::new(ClientState::ime_bridge()))
            .unwrap()
    }

    /// Attach the supervised shell's connection in native protocol
    /// fixtures: the one client offered layer-shell, pinned like the
    /// runtime's to the process at the other end (this test process). The
    /// runtime grants this only to the shell child's own pinned pid; public
    /// clients use `add_client`.
    pub fn add_shell_client(&mut self, stream: UnixStream) -> Client {
        let data = ClientState::supervised_shell(&stream);
        self.display
            .handle()
            .insert_client(stream, Arc::new(data))
            .unwrap()
    }

    /// Dispatch pending client requests, run the clipboard manager and
    /// accept connections waiting on security-context listeners (as the
    /// runtime's loop does), and flush replies. Drives the display without
    /// blocking; tests interleave this with client actions instead of
    /// blocking on either side.
    pub fn pump(&mut self) {
        self.display.dispatch_clients(&mut self.state).unwrap();
        self.state.send_color_information();
        self.state.retain_clipboard();
        let listeners = self.security_listeners.handle();
        for (source, context) in self.state.take_security_contexts() {
            listeners
                .insert_source(
                    security_listener::RestingListener::new(source),
                    move |accept, _, (dh, accepted, failures): &mut SecurityListenerData| {
                        match accept {
                            security_listener::Accept::Client(stream) => {
                                let data = ClientState::security_context(&stream, context.clone());
                                accepted.push(dh.insert_client(stream, Arc::new(data)).unwrap());
                            }
                            security_listener::Accept::Failed { .. } => *failures += 1,
                        }
                    },
                )
                .map_err(|error| error.error)
                .unwrap();
        }
        let mut data = (
            self.display.handle(),
            std::mem::take(&mut self.security_clients),
            self.security_accept_failures,
        );
        self.security_listeners
            .dispatch(std::time::Duration::ZERO, &mut data)
            .unwrap();
        (_, self.security_clients, self.security_accept_failures) = data;
        self.display.flush_clients().unwrap();
    }

    /// Whether the clipboard manager finished copying the current client
    /// selection, so the copying client may go away (socketpair tests wait
    /// for the copy thread instead of racing it).
    pub fn clipboard_copy_saved(&self) -> bool {
        self.state.clipboard_manager.finished().is_some()
    }

    /// Turn the clipboard history on or off, as the shell's
    /// `SetClipboardHistory` does (#1556).
    pub fn set_clipboard_history(&mut self, enabled: bool, max_items: u32, max_age_secs: u32) {
        self.state.clipboard_history.set_settings(
            clipboard_history::Settings::from_wire(enabled, max_items, max_age_secs, 300),
            std::time::Instant::now(),
        );
    }

    /// Act on the clipboard history, as the shell's `ClipboardHistory`
    /// command does.
    pub fn clipboard_history_action(&mut self, action: tuna_shell_control::ClipboardHistoryAction) {
        self.state.clipboard_history_action(action);
    }

    /// The clipboard and its history, as the shell is sent them.
    pub fn clipboard_history(
        &self,
    ) -> (
        Option<tuna_shell_control::ClipItem>,
        Vec<tuna_shell_control::ClipItem>,
    ) {
        (
            self.state.clipboard_history.current_item(),
            self.state.clipboard_history.items(),
        )
    }

    /// Pending `ClipboardRevealed` entries queued by `Reveal` / `PrepareEdit`.
    pub fn clipboard_history_reveals(&mut self) -> Vec<(u64, String)> {
        self.state.clipboard_history.take_reveals()
    }

    /// The security context each client accepted on a
    /// `wp_security_context_v1` listener carries, in accept order.
    pub fn security_context_clients(
        &self,
    ) -> Vec<smithay::wayland::security_context::SecurityContext> {
        self.security_clients
            .iter()
            .filter_map(|client| client.get_data::<ClientState>()?.security_context.clone())
            .collect()
    }

    /// How many accept attempts on security-context listeners have failed
    /// so far. Each one rests its listener for
    /// [`security_listener::REST`] (#1071).
    pub fn security_accept_failures(&self) -> u32 {
        self.security_accept_failures
    }

    /// Seat input at `now`, as the runtime's input path reports it to
    /// ext-idle-notify beside org.gnome.Mutter.IdleMonitor.
    pub fn idle_activity(&mut self, now: std::time::Instant) {
        self.state.protocols.idle_notifier.activity(now);
    }

    /// The runtime's idle tick at `now`: ext-idle-notify notifications
    /// due by then fire, held back by idle inhibitors on surfaces
    /// `manager` shows.
    pub fn idle_tick(&mut self, manager: &windows::WindowManager, now: std::time::Instant) {
        let shown = crate::frame_timing::drawn_roots(&self.state, manager, false);
        let inhibited = self.state.idle_inhibited(&shown);
        self.state.protocols.idle_notifier.tick(now, inhibited);
    }

    /// The cursor the compositor would draw now, from the client's request
    /// and pointer focus, with no grab (#1895).
    pub fn resolved_cursor(&self) -> cursor::Pointer {
        cursor::Pointer::resolve(&self.state.cursor_image, None, self.state.pointer_focused())
    }

    /// Seat capability handles for native protocol fixtures.
    pub fn test_seat(&self) -> Seat<State> {
        self.state.seat.clone()
    }

    /// Inspect native client-DnD ownership in socketpair protocol tests.
    pub fn client_dnd_active(&self) -> bool {
        self.state.client_dnd_active()
    }

    /// Cancel native client DnD through the production seat path.
    pub fn cancel_client_dnd(&mut self, time: u32) -> bool {
        self.state.cancel_client_dnd(time)
    }

    /// Build a [`windows::WindowManager`] attached to the test seat, for
    /// headless mapping/input tests without a backend.
    pub fn window_manager(&mut self) -> windows::WindowManager {
        windows::WindowManager::new(&mut self.state)
    }
}
