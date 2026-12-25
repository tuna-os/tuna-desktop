//! tuna-shell-gtk: the Tuna Desktop shell drawn with GTK4 and libadwaita
//! (ADR 0006, #53).
//!
//! The first surface is the GNOME 51 top panel as a layer-shell strip:
//! the workspace pill on the left (Activities), the date and time in the
//! center opening the calendar and notification list, and the system
//! indicators on the right opening the quick settings grid. Everything
//! the user sees is a real GTK widget, so text uses the system interface
//! font and every control is reachable through AT-SPI for screen
//! readers. Compositor state arrives over the same versioned control
//! socket the current shell uses (`TUNA_CONTROL_SOCKET`).
//!
//! The compositor runs one supervised shell (`tuna-shell-gtk`, ADR 0006);
//! `TUNA_SHELL_BIN` or `--shell-bin` can still override it for testing.

/// Writes a complete, newline-terminated stderr record with one `write_all`
/// (see `tuna_compositor::stderr_record`).
fn stderr_record(record: &str) -> std::io::Result<()> {
    std::io::Write::write_all(&mut std::io::stderr().lock(), record.as_bytes())
}

/// Shadows `std::eprintln!` in every module: format one String including the
/// newline, then write it whole. Ignore closed-stderr errors.
macro_rules! eprintln {
    () => {
        eprintln!("")
    };
    ($($arg:tt)*) => {{
        let record = ::std::format!("{}\n", ::std::format_args!($($arg)*));
        let _ = $crate::stderr_record(&record);
    }};
}

/// A GResource bundle built into the binary (`$OUT_DIR/$name`),
/// pointer-aligned.
///
/// GResource copies data that is not pointer-aligned onto the heap
/// (`g_resource_new_from_data`), and `include_bytes!` promises no
/// alignment: the on-screen keyboard's layouts were a 1.4 MiB copy the
/// shell kept for life. Aligned, the bundle stays in the binary's
/// read-only pages.
macro_rules! bundled_resource {
    ($name:literal) => {{
        #[repr(C, align(16))]
        struct Aligned<T: ?Sized>(T);
        static BUNDLE: &Aligned<[u8]> =
            &Aligned(*include_bytes!(concat!(env!("OUT_DIR"), "/", $name)));
        &BUNDLE.0
    }};
}

/// Register a [`bundled_resource!`] with GLib.
fn register_resource(bundle: &'static [u8]) -> Result<(), glib::Error> {
    let resource = gio::Resource::from_data(&glib::Bytes::from_static(bundle))?;
    gio::resources_register(&resource);
    Ok(())
}

/// Serializes tests that share GLib's process-global dispatch state.
///
/// GSettings `changed` delivery and default-`MainContext` ownership interact:
/// another thread iterating or holding the default context while this thread
/// emits a settings change can defer the synchronous `changed` delivery the
/// folders tests rely on, so the reader observes the backend cache before its
/// change dispatch. Every test on either side holds this guard: the mutex
/// excludes the other long holders, and owning the default context keeps the
/// short main-loop pumps in unrelated tests from interleaving mid-emission.
#[cfg(test)]
pub(crate) struct TestDispatchGuard {
    _mutex: std::sync::MutexGuard<'static, ()>,
    _acquired: glib::MainContextAcquireGuard<'static>,
}

#[cfg(test)]
pub(crate) fn test_dispatch_guard() -> TestDispatchGuard {
    static MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());
    static CONTEXT: std::sync::OnceLock<glib::MainContext> = std::sync::OnceLock::new();
    let mutex = MUTEX.lock().unwrap_or_else(|poison| poison.into_inner());
    let context = CONTEXT.get_or_init(glib::MainContext::default);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let acquired = loop {
        match context.acquire() {
            Ok(guard) => break guard,
            Err(_) => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "default main context never free"
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    };
    TestDispatchGuard {
        _mutex: mutex,
        _acquired: acquired,
    }
}

#[cfg(test)]
mod a11y_text_tests;
mod accessibility;
mod anim_clock;
mod app_favorites;
mod app_integration;
mod app_menu;
mod app_remove;
mod audio_devices;
mod audio_selection;
mod audio_state;
mod auto_brightness;
mod background_menu;
mod background_settings;
mod battery;
mod battery_gauge;
mod blur;
mod blur_my_shell;
mod brightness;
mod brightness_service;
mod bt_menu;
mod caffeine;
mod calendar;
mod captive_portal;
mod card_expand;
mod cli;
mod clipboard;
mod clipboard_consent;
mod close_dialog;
mod cloud_drives;
mod color_picker;
mod compass_windows;
mod ctrl_alt_tab;
mod dash_motion;
mod default_agent;
mod display_change;
mod dock;
mod dock_previews;
mod events;
mod extension_restore;
mod extension_search;
mod extensions;
mod fd_watch;
mod folder_dialog;
mod folders;
mod fonts;
mod gradia;
mod grid_animation;
mod grid_pager;
mod grid_slide;
mod group_animation;
mod high_contrast;
mod hotplug_sniffer;
mod i18n;
mod ibus_panel;
mod ibus_property_menu;
mod input_sources;
mod introspect_forward;
mod kbd_a11y;
mod kbd_backlight;
mod keybindings;
mod keyring_dialog;
mod keyring_prompter;
mod launcher_entry;
mod layout_mode;
mod layout_tour;
mod layout_tour_window;
mod live_apps;
mod live_settings;
mod location;
mod lock;
mod lock_curtain;
mod lock_notifications;
mod lock_shield;
mod lock_wiggle;
mod lockdown;
mod logic;
mod magnifier_sync;
mod malcontent;
mod malcontent_usage;
mod media_keys;
mod monitor_labels;
mod monitor_switch;
mod motion;
mod mount_handler;
mod mount_operation;
mod mpris;
mod network_agent;
mod network_secrets;
mod notify;
mod orca;
mod osd;
mod osk;
mod overview;
mod pad_osd;
mod pad_osd_dbus;
mod panel_clock;
mod panel_fade;
mod panel_focus;
mod pointer_a11y;
mod polkit;
mod portal_opt_out;
mod power;
mod preview_chrome;
mod printers;
mod privacy;
mod privacy_portal;
mod providers;
mod public_search_diagnostic;
mod qs_trace;
mod remote_access;
mod removable_media;
mod renderer;
mod resize_popup;
mod rfkill;
mod run_dialog;
mod screencast;
mod screensaver;
mod screenshot_request;
mod screenshot_screens;
mod screenshot_selection;
mod screenshot_ui;
mod search_fade;
mod search_nav;
mod services;
mod settings_probe;
mod share_prompter;
mod shell_callers;
mod shell_dbus;
mod shortcut_consent;
mod shortcuts_overlay;
mod sound_feedback;
mod startup_animation;
mod status_shapes;
mod strip_focus_mode;
mod strip_minimap;
mod strip_position;
mod strip_view;
mod switcher;
mod switcheroo;
#[cfg(test)]
mod test_settings;
mod thunderbolt;
mod transient;
mod tray;
mod tray_switch;
mod updates;
mod user_switch;
mod wall_clock;
mod weather;
mod weather_section;
mod welcome;
mod wellbeing;
mod wifi;
mod window_attention;
mod window_menu;
mod windows_consent;
mod wired;
mod workspace_names;
mod world_clocks;
mod ws_dots;
mod ws_popup;
mod wwan;

use std::cell::{Cell, RefCell};
use std::os::fd::AsRawFd;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use libadwaita as adw;
use tuna_shell_agents::location::{Choice, LocationAgent, ACC_NONE};
use tuna_shell_control::gsettings::TOUCHSCREEN_SCHEMA;
use tuna_shell_host::control::{ControlClient, ControlError, Handled};

use logic::ClockFormat;

pub(crate) const SHELL_SCHEMA: &str = "org.gnome.shell";
const INTERFACE_SCHEMA: &str = "org.gnome.desktop.interface";
/// Tuna Desktop's scroll-mode keys (`share/glib-2.0/schemas`).
const STRIP_SCHEMA: &str = "org.tuna.shell.strip";
const A11Y_INTERFACE_SCHEMA: &str = "org.gnome.desktop.a11y.interface";
const NOTIFICATIONS_SCHEMA: &str = "org.gnome.desktop.notifications";
const COLOR_SCHEMA: &str = "org.gnome.settings-daemon.plugins.color";
const SESSION_SCHEMA: &str = "org.gnome.desktop.session";
const SCREENSAVER_SCHEMA: &str = "org.gnome.desktop.screensaver";

fn release_version() -> &'static str {
    match option_env!("TUNA_VERSION") {
        Some(v) if !v.is_empty() => v.strip_prefix('v').unwrap_or(v),
        _ => env!("CARGO_PKG_VERSION"),
    }
}

/// GSettings for `schema` when installed (Marlin ships the GNOME desktop
/// schemas); `None` keeps the shell running without them.
fn settings(schema: &str) -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    source.lookup(schema, true)?;
    Some(gio::Settings::new(schema))
}

/// Nothing to read now: the socket would block, or the client deferred
/// (or just made) a redial whose answer is still on its way.
fn is_would_block(e: &ControlError) -> bool {
    matches!(e, ControlError::WouldBlock)
        || matches!(e, ControlError::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock)
}

/// The `read-clipboard-history` grant lists last sent to the compositor,
/// with the connection they went to: `(generation, allowed, denied)`.
type SentClipboardClients = (u64, Vec<String>, Vec<String>);

/// What one drain of the control socket brought that the views act on
/// once the model is current.
#[derive(Default)]
struct Drained {
    results: Vec<(u64, bool)>,
    /// Lock-screen authentication steps `(request, service, event)`, in order.
    auth_events: Vec<(
        u64,
        tuna_shell_control::AuthService,
        tuna_shell_control::AuthEvent,
    )>,
    /// Grabbed accelerator presses and releases `(action, time, mode, released)`.
    accelerators: Vec<(u32, u32, u32, bool)>,
    menus: Vec<tuna_shell_host::control::WindowMenuRequest>,
    /// Right clicks and long presses on the wallpaper (GNOME's background
    /// menu), in order.
    background_menus: Vec<tuna_shell_host::control::BackgroundMenuRequest>,
    consent: Option<Option<(u64, String)>>,
    clipboard_consent: Option<Option<(u64, String)>>,
    /// Layouts XKB group toggles made active, in order (wire 0.96, #346).
    input_sources: Vec<u32>,
    /// The latest display-change confirmation countdown, in seconds.
    display_change: Option<u32>,
    /// Close dialogs over windows that stopped answering pings, in order.
    close_dialogs: Vec<close_dialog::Update>,
    popups: Vec<(u32, u32)>,
    /// The latest workspace swipe phase `(position, duration_us)`, wire
    /// fixed point: the Activities dots follow it.
    workspace_progress: Option<(u32, u32)>,
    /// Overview swipe phases `(state, settle_us)`, wire fixed point, in
    /// order: the app grid follows them.
    overview_swipes: Vec<(u32, Option<u32>)>,
    aid_switches: Vec<(tuna_shell_control::KeyboardAid, bool)>,
    /// The click the next hover click makes, when the compositor changed it.
    dwell_click: Option<tuna_shell_control::DwellClick>,
    /// Pointer accessibility timeouts for the pie timer, in order.
    pointer_timeouts: Vec<PointerTimeout>,
    /// The compositor's on-screen keyboard messages, in order.
    osk: Vec<OskUpdate>,
    /// The compositor's bottom-edge OSK drag phases, in order (wire 0.61).
    osk_gestures: Vec<tuna_shell_control::OskGesturePhase>,
    /// Drawing-tablet OSD messages, in arrival order.
    tablet: Vec<TabletUi>,
    /// Mutter's seat touch-mode, when the compositor changed it.
    touch_mode: Option<bool>,
    /// Whether a window reaches the bar, when the compositor changed it
    /// (wire 0.63; the opt-in shell blur follows it).
    window_near_panel: Option<bool>,
    /// Where scroll mode's view is in the strip, when it changed (wire
    /// 0.93): the top bar's position bar.
    strip_view: Option<Option<tuna_shell_control::StripView>>,
    /// The strip in small, when it changed (wire 0.103).
    strip_minimap: Option<Option<tuna_shell_control::StripMinimap>>,
    /// An overview window drag started or ended (wire 0.67).
    overview_window_drag: Option<bool>,
    /// Windows' attention flags `(window, demands_attention, urgent)`, in
    /// order (wire 0.64; GNOME's "“%s” is ready" notification).
    window_attention: Vec<(u64, bool, bool)>,
    /// Which windows reach the dock, per output, in order (wire 0.70;
    /// Dash to Dock's intellihide).
    dock_overlaps: Vec<(String, dock::Overlap)>,
    /// Pushes past a hidden dock's edge, by output (wire 0.73).
    dock_pressures: Vec<String>,
    /// The clipboard and its history, when the compositor sent them
    /// (wire 0.75, #1556).
    clipboard: Option<(
        Option<tuna_shell_control::ClipItem>,
        Vec<tuna_shell_control::ClipItem>,
    )>,
    /// Sensitive clipboard entries' texts the user asked to see.
    clipboard_reveals: Vec<(u64, tuna_shell_control::Secret)>,
    /// The latest active remote access grants, when the compositor sent
    /// them (#1162 F2).
    remote_access: Option<Vec<tuna_shell_control::RemoteAccessHandle>>,
    /// The output inventory changed: backlight capability follows it.
    outputs_changed: bool,
    /// What the switch-monitor popup reads, when the compositor changed it.
    monitor_switch: Option<(bool, bool, Option<tuna_shell_control::MonitorSwitchConfig>)>,
    /// What the resize popup shows, when it changed: `Some(None)` hides it.
    resize_popup: Option<Option<tuna_shell_control::ResizePopup>>,
    /// What the user did in scroll mode or Mosaic, in order, for the
    /// layout's tour (#2015).
    layout_events: Vec<layout_tour::Reported>,
}

/// `org.tuna.shell.clipboard` as the compositor takes it: enabled, max
/// items, max age and sensitive max age in seconds (#1556).
type ClipboardWire = (bool, u32, u32, u32);

/// One compositor message for the on-screen keyboard.
enum OskUpdate {
    /// Focus, the input-panel ON request, touch-mode auto-show (0.43).
    State(Option<tuna_shell_control::TextFieldFocus>, bool, bool),
    /// The input-panel OFF request (0.62).
    HidePanel,
    /// The shift level from the field's surrounding text (0.68).
    AutoShift(Option<bool>),
}

/// One compositor request for the tablet OSDs (wire 0.45).
enum TabletUi {
    /// `meta_display_show_osd` on this connector (`None` = current).
    Osd {
        connector: Option<String>,
        icon: String,
        label: String,
    },
    ShowPad(Box<tuna_shell_control::PadOsd>),
    Labels {
        pad: u32,
        labels: tuna_shell_control::PadOsdLabels,
    },
    Input {
        pad: u32,
        event: tuna_shell_control::PadOsdEvent,
    },
    Close(u32),
}

/// One pointer accessibility timeout report: kind, duration when it
/// started, whether it clicked when it stopped, and where.
type PointerTimeout = (
    tuna_shell_control::PointerTimeoutKind,
    Option<u32>,
    bool,
    i32,
    i32,
);

/// The control connection after a drain.
enum Link {
    /// Frames arrive on `fd`, the stream of this connection generation.
    Open {
        generation: u64,
        fd: std::os::fd::RawFd,
    },
    /// The compositor hung up: the client redials on its next poll.
    Redial,
    /// Nothing more can be read: no client, or a frame that cannot be
    /// decoded.
    Lost,
}

/// Handle every frame the control socket holds. Returns whether any
/// arrived, and whether the connection is still usable: not once it
/// closed, nor after a frame that cannot be decoded (it never leaves
/// the buffer, so reading on would spin). Either is logged once.
fn drain(
    control: &mut ControlClient,
    notify: &Rc<notify::NotifyUi>,
    out: &mut Drained,
) -> (bool, bool) {
    let mut handled = false;
    loop {
        let message = match control.poll() {
            Ok(message) => message,
            Err(e) if is_would_block(&e) => {
                // A reply written while handling a frame can block too;
                // frames already read still wait in the buffer.
                if control.has_buffered_frame() {
                    continue;
                }
                return (handled, true);
            }
            Err(e) => {
                eprintln!("tuna-shell-gtk: control error: {e}");
                if control.is_closed() || matches!(e, ControlError::Decode(_)) {
                    return (handled, false);
                }
                // The frame was read (an unexpected message, a failed
                // reply): go on with the rest.
                continue;
            }
        };
        handled = true;
        match message {
            Handled::Gap { .. } => {
                let _ = control.request_snapshot();
            }
            Handled::WindowMenu(request) => out.menus.push(request),
            Handled::BackgroundMenu(request) => out.background_menus.push(request),
            Handled::ShortcutConsent(request) => out.consent = Some(request),
            Handled::ClipboardConsent(request) => out.clipboard_consent = Some(request),
            Handled::InputSourceChanged(index) => out.input_sources.push(index),
            Handled::ConfirmDisplayChange(secs) => out.display_change = Some(secs),
            Handled::ShowCloseDialog(request) => {
                out.close_dialogs.push(close_dialog::Update::Show(request));
            }
            Handled::HideCloseDialog(window) => {
                out.close_dialogs.push(close_dialog::Update::Hide(window));
            }
            Handled::ScreenReader(state) => {
                if matches!(
                    state,
                    tuna_shell_control::ScreenReaderState::Unavailable
                        | tuna_shell_control::ScreenReaderState::Conflict
                ) {
                    notify.post("Screen Reader", "preferences-desktop-accessibility-symbolic", "Screen Reader unavailable", "Orca could not start for this session. Check its installation and other active sessions.");
                }
            }
            Handled::KeyboardAidToggled { aid, enabled } => out.aid_switches.push((aid, enabled)),
            Handled::DwellClickType(click) => out.dwell_click = Some(click),
            Handled::OnScreenKeyboard {
                focus,
                show,
                touch_auto,
            } => out.osk.push(OskUpdate::State(focus, show, touch_auto)),
            Handled::HideInputPanel => out.osk.push(OskUpdate::HidePanel),
            Handled::OskAutoShift(shift) => out.osk.push(OskUpdate::AutoShift(shift)),
            Handled::OskGesture(phase) => out.osk_gestures.push(phase),
            Handled::PointerTimeout {
                kind,
                duration_ms,
                clicked,
                x,
                y,
            } => out
                .pointer_timeouts
                .push((kind, duration_ms, clicked, x, y)),
            Handled::WorkspacePopup { index, count } => out.popups.push((index, count)),
            Handled::WorkspaceProgress {
                position,
                duration_us,
            } => out.workspace_progress = Some((position, duration_us)),
            Handled::OverviewSwipe { state, settle_us } => {
                out.overview_swipes.push((state, settle_us));
            }
            Handled::Accelerator { action, time, mode } => {
                out.accelerators.push((action, time, mode, false));
            }
            Handled::AcceleratorDeactivated { action, time, mode } => {
                out.accelerators.push((action, time, mode, true));
            }
            Handled::ShowOsd {
                connector,
                icon,
                label,
            } => out.tablet.push(TabletUi::Osd {
                connector,
                icon,
                label,
            }),
            Handled::ShowPadOsd(osd) => out.tablet.push(TabletUi::ShowPad(osd)),
            Handled::PadOsdLabels { pad, labels } => {
                out.tablet.push(TabletUi::Labels { pad, labels });
            }
            Handled::PadOsdInput { pad, event } => {
                out.tablet.push(TabletUi::Input { pad, event });
            }
            Handled::ClosePadOsd { pad } => out.tablet.push(TabletUi::Close(pad)),
            Handled::SeatTouchMode(touch_mode) => out.touch_mode = Some(touch_mode),
            Handled::WindowNearPanel(near) => out.window_near_panel = Some(near),
            Handled::StripView(view) => out.strip_view = Some(view),
            Handled::StripMinimap(map) => out.strip_minimap = Some(map),
            Handled::DockPressure { output } => out.dock_pressures.push(output),
            Handled::ClipboardHistory { current, items } => out.clipboard = Some((current, items)),
            Handled::ClipboardRevealed { id, text } => out.clipboard_reveals.push((id, text)),
            Handled::DockOverlap {
                output,
                any,
                focused_app,
                maximized,
                fullscreen,
            } => out.dock_overlaps.push((
                output,
                dock::Overlap {
                    any,
                    focused_app,
                    maximized,
                    fullscreen,
                },
            )),
            Handled::OverviewWindowDrag(dragging) => out.overview_window_drag = Some(dragging),
            Handled::WindowAttention {
                window,
                demands_attention,
                urgent,
            } => out
                .window_attention
                .push((window, demands_attention, urgent)),
            // Read back through `lock_screen_shown`; a frame was handled,
            // so the screen saver syncs after this drain.
            Handled::LockScreenShown(_) => {}
            Handled::RemoteAccess(handles) => out.remote_access = Some(handles),
            Handled::Outputs { .. } => out.outputs_changed = true,
            Handled::MonitorSwitch {
                can_switch,
                has_builtin,
                current,
            } => out.monitor_switch = Some((can_switch, has_builtin, current)),
            Handled::ResizePopup(popup) => out.resize_popup = Some(popup),
            Handled::CommandResult { id, status } => out.results.push((
                id,
                matches!(status, tuna_shell_control::CommandStatus::Applied),
            )),
            Handled::AuthEvent {
                request,
                service,
                event,
            } => out.auth_events.push((request, service, event)),
            Handled::Feature { name, body } => {
                out.layout_events.extend(layout_tour::event(&name, &body));
            }
            _ => {}
        }
    }
}

/// Connect, greet, and wait (bounded) for the first snapshot.
fn attach_control() -> Option<ControlClient> {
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
            Err(e) if is_would_block(&e) => std::thread::sleep(Duration::from_millis(2)),
            Err(e) => {
                eprintln!("tuna-shell-gtk: control handshake failed: {e}");
                return None;
            }
        }
    }
    eprintln!("tuna-shell-gtk: control handshake timed out");
    None
}

struct Shell {
    control: Option<ControlClient>,
    /// Switch User… between its lock request and the lock.
    switch_wait: Rc<user_switch::LockWait>,
    pills: Rc<ws_dots::Indicator>,
    pill_state: Vec<bool>,
}

/// The blur style last sent: connection generation, sigma, brightness.
type SentBlurStyle = (u64, (u32, u32));
/// The per-part blur styles last sent: connection generation, styles.
type SentBlurParts = (u64, Vec<tuna_shell_control::BlurPartStyle>);
/// The parts with a static blur last sent, the same way.
type SentStaticBlur = (u64, tuna_shell_control::features::static_blur::StaticBlur);
type SentOverviewWindowBlur = (
    u64,
    tuna_shell_control::features::overview_window_blur::OverviewWindowBlur,
);
type SentRefractionSampling = (
    u64,
    tuna_shell_control::features::refraction_sampling::RefractionSampling,
);
type SentRefractionShape = (
    u64,
    tuna_shell_control::features::refraction_shape::RefractionShape,
);
type SentRefractionLighting = (
    u64,
    tuna_shell_control::features::refraction_lighting::RefractionLighting,
);
/// The overview blur last sent: connection generation, sigma and
/// brightness (or off).
type SentOverviewBlur = (u64, Option<(u32, u32)>);
/// The lock background's blur last sent, the same way (off: GNOME's).
type SentLockBlur = (u64, Option<(u32, u32)>);
type SentLockEffects = (u64, tuna_shell_control::features::lock_effects::LockEffects);

/// The Activities span last sent: connection generation, start, width.
type SentActivitiesBounds = (u64, (u32, u32));

/// Overview actions routed through the control socket.
struct ShellActions(Rc<RefCell<Shell>>);

impl overview::OverviewActions for ShellActions {
    fn public_navigation_unlocked(&self) -> bool {
        self.0.try_borrow().ok().is_some_and(|shell| {
            shell
                .control
                .as_ref()
                .is_some_and(|control| !control.locked())
        })
    }

    fn set_window_icon_geometries(&self, geometries: Vec<tuna_shell_control::WindowIconGeometry>) {
        if let Some(control) = self.0.borrow_mut().control.as_mut() {
            let _ = control.set_window_icon_geometries(geometries);
        }
    }
    fn close_overview(&self) {
        if let Some(control) = self.0.borrow_mut().control.as_mut() {
            if control.model().is_overview_open() {
                let _ = control.toggle_overview();
            }
        }
    }

    fn activate_window(&self, id: u64) {
        if let Some(control) = self.0.borrow_mut().control.as_mut() {
            let _ = control.activate_window(id);
        }
    }

    fn launch_started(&self, app_id: &str) {
        if let Some(control) = self.0.borrow_mut().control.as_mut() {
            let _ = control.begin_startup_sequence(app_id);
        }
    }

    fn window_icon(&self, id: u64) -> Option<String> {
        self.0
            .borrow()
            .control
            .as_ref()?
            .model()
            .windows()
            .iter()
            .find(|w| w.id == id)?
            .icon
            .clone()
            .filter(|icon| usable_window_icon(icon))
    }

    fn running(&self) -> Vec<(u64, Option<String>)> {
        self.0
            .borrow()
            .control
            .as_ref()
            .map(|c| {
                c.model()
                    .windows()
                    .iter()
                    .map(|w| (w.id, c.model().window_app(w.id)))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn window_title(&self, id: u64) -> String {
        self.0
            .borrow()
            .control
            .as_ref()
            .and_then(|c| {
                c.model()
                    .windows()
                    .iter()
                    .find(|w| w.id == id)
                    .map(|w| w.title.clone())
            })
            .unwrap_or_default()
    }

    fn close_window(&self, id: u64) {
        if let Some(control) = self.0.borrow_mut().control.as_mut() {
            let _ = control.close_window(id);
        }
    }

    fn set_app_grid(&self, active: bool) {
        if let Some(control) = self.0.borrow_mut().control.as_mut() {
            let _ = control.set_overview_app_grid(active);
        }
    }

    fn set_search(&self, active: bool) {
        if let Some(control) = self.0.borrow_mut().control.as_mut() {
            let _ = control.set_overview_search(active);
        }
    }

    fn open_overview(&self) {
        if let Some(control) = self.0.borrow_mut().control.as_mut() {
            if !control.model().is_overview_open() {
                let _ = control.toggle_overview();
            }
        }
    }

    fn focused_window(&self) -> Option<u64> {
        let shell = self.0.borrow();
        let control = shell.control.as_ref()?;
        control
            .model()
            .windows()
            .iter()
            .find(|w| w.active)
            .map(|w| w.id)
    }

    fn on_this_workspace(&self, id: u64) -> bool {
        self.0
            .borrow()
            .control
            .as_ref()
            .is_some_and(|c| c.model().is_here(id))
    }

    fn raise_order(&self, windows: Vec<u64>) -> Vec<u64> {
        match self.0.borrow().control.as_ref() {
            Some(control) => control.model().raise_order(windows),
            None => windows,
        }
    }

    fn mru(&self) -> Vec<u64> {
        self.0
            .borrow()
            .control
            .as_ref()
            .map(|c| c.model().mru_order().to_vec())
            .unwrap_or_default()
    }

    fn minimize_window(&self, id: u64) {
        if let Some(control) = self.0.borrow_mut().control.as_mut() {
            let _ = control.window_action(id, tuna_shell_control::WindowAction::Minimize);
        }
    }

    fn outputs(&self) -> Vec<(String, bool)> {
        self.0
            .borrow()
            .control
            .as_ref()
            .map(|c| {
                c.outputs()
                    .iter()
                    .map(|o| (o.name.clone(), o.primary))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn switch_workspace(&self, step: i32) {
        let mut shell = self.0.borrow_mut();
        let Some(control) = shell.control.as_mut() else {
            return;
        };
        let workspaces = control.model().workspaces().to_vec();
        let active = control.model().active_workspace();
        let Some(at) = workspaces.iter().position(|w| *w == active) else {
            return;
        };
        let to = at as i64 + i64::from(step);
        if let Some(target) = usize::try_from(to).ok().and_then(|to| workspaces.get(to)) {
            let _ = control.focus_workspace(*target);
        }
    }
}

/// Compass's window contract (#1687) on the shell's control session: the
/// dock's window list, activation, close and workspace paths.
struct CompassWindows {
    shell: Rc<RefCell<Shell>>,
    consent: Rc<windows_consent::Consent>,
    workspace_names: Rc<workspace_names::WorkspaceNames>,
}

impl compass_windows::Backend for CompassWindows {
    fn locked(&self) -> bool {
        self.shell.try_borrow().map_or(true, |shell| {
            shell.control.as_ref().is_none_or(|c| c.locked())
        })
    }

    fn snapshot(
        &self,
    ) -> (
        Vec<compass_windows::Window>,
        Vec<compass_windows::Workspace>,
    ) {
        let Ok(shell) = self.shell.try_borrow() else {
            return (Vec::new(), Vec::new());
        };
        match shell.control.as_ref() {
            Some(control) => compass_windows::from_model(
                control.model(),
                control.workspace_infos(),
                &self.workspace_names.names(),
            ),
            None => (Vec::new(), Vec::new()),
        }
    }

    fn activate_window(&self, id: u32) {
        if let Some(control) = self.shell.borrow_mut().control.as_mut() {
            let _ = control.activate_window(u64::from(id));
        }
    }

    fn close_window(&self, id: u32) {
        let mut shell = self.shell.borrow_mut();
        if let Some(control) = shell.control.as_mut() {
            if control
                .model()
                .windows()
                .iter()
                .any(|w| w.id == u64::from(id))
            {
                let _ = control.close_window(u64::from(id));
            }
        }
    }

    fn activate_workspace(&self, index: usize) {
        if let Some(control) = self.shell.borrow_mut().control.as_mut() {
            if let Some(workspace) = control.model().workspaces().get(index).copied() {
                let _ = control.focus_workspace(workspace);
            }
        }
    }

    fn grants(&self) -> (Vec<String>, Vec<String>) {
        self.consent.clients()
    }

    fn ask(&self, app_id: &str) {
        self.consent.ask(app_id);
    }

    fn dismiss_prompt(&self) {
        self.consent.dismiss();
    }
}

/// org.gnome.Shell's methods, routed to the OSD and the overview.
struct GnomeShellDbus {
    osd: Rc<osd::OsdUi>,
    monitor_labels: monitor_labels::MonitorLabels,
    overview: Rc<RefCell<overview::OverviewUi>>,
    shell: Rc<RefCell<Shell>>,
}

impl shell_dbus::ShellActions for GnomeShellDbus {
    fn show_osd(&self, request: &osd::OsdRequest) {
        self.osd.show(request);
    }

    fn set_monitor_labels(&self, labels: &std::collections::BTreeMap<String, String>) {
        self.monitor_labels.set(labels);
    }

    fn focus_search(&self) {
        overview::OverviewUi::focus_search(&self.overview);
    }

    fn show_applications(&self) {
        overview::OverviewUi::show_apps(&self.overview);
    }

    fn overview_active(&self) -> bool {
        self.shell
            .borrow()
            .control
            .as_ref()
            .is_some_and(|c| c.model().is_overview_open())
    }

    fn set_accelerator_grabs(
        &self,
        grabs: Vec<tuna_shell_control::AcceleratorGrab>,
    ) -> Option<shell_dbus::AcceleratorRequest> {
        let mut shell = self.shell.borrow_mut();
        let control = shell.control.as_mut()?;
        let locked = control.locked();
        let subset = media_keys::trace_enabled().then(|| {
            let accelerators: Vec<_> = grabs.iter().map(|g| g.accelerator).collect();
            media_keys::media_subset(&accelerators)
        });
        let result = control.set_accelerator_grabs(grabs);
        if let Some(subset) = subset {
            media_keys::trace(
                "accelerators-send",
                serde_json::json!({
                    "request_id": result.as_ref().ok(), "write_ok": result.is_ok(),
                    "media": subset,
                }),
                locked,
            );
        }
        result.ok().map(|id| shell_dbus::AcceleratorRequest {
            generation: control.connection_generation(),
            id,
        })
    }
}

/// GNOME's PanelMenu.Button is an ATK MENU named by its label
/// (panelMenu.js), so Orca says "System menu". The focusable toggle inside
/// GTK's menu button takes that role; call this before the button is
/// realized, while the role can still change.
pub(crate) fn panel_menu_role(button: &gtk::MenuButton) {
    if let Some(toggle) = button.first_child() {
        toggle.set_property("accessible-role", gtk::AccessibleRole::Menu);
    }
}

fn panel_menu_button(
    child: &impl IsA<gtk::Widget>,
    label: &str,
    popover: &gtk::Popover,
) -> gtk::MenuButton {
    let button = gtk::MenuButton::builder()
        .child(child)
        .popover(popover)
        .always_show_arrow(false)
        .build();
    button.add_css_class("panel-button");
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    panel_menu_role(&button);
    // GNOME focuses a panel menu's first item only when the keyboard
    // opened it: a click shows no focus ring (keyboard opens set it
    // back, see the keybinding toggle).
    popover.connect_show(|popover| {
        if let Some(window) = popover.root().and_downcast::<gtk::Window>() {
            window.set_focus_visible(false);
        }
    });
    // Down on the focused button opens its menu and moves into it, as
    // PopupMenu's source key handler does for a menu below its source
    // (popupMenu.js `_onKeyPress`, navKey Down for St.Side.TOP).
    let keys = gtk::EventControllerKey::new();
    {
        let button = button.downgrade();
        keys.connect_key_pressed(move |_, key, _, state| {
            use gtk::gdk::{Key, ModifierType};
            let plain = !state.intersects(
                ModifierType::SHIFT_MASK
                    | ModifierType::CONTROL_MASK
                    | ModifierType::ALT_MASK
                    | ModifierType::SUPER_MASK,
            );
            match (key, button.upgrade()) {
                (Key::Down | Key::KP_Down, Some(button)) if plain => {
                    open_menu_from_keyboard(&button);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
    }
    button.add_controller(keys);
    button
}

/// Open a panel menu from the keyboard with its first item focused
/// (`menu.actor.navigate_focus(null, TAB_FORWARD)`), the ring shown.
fn open_menu_from_keyboard(button: &gtk::MenuButton) {
    if !button.is_active() {
        button.popup();
    }
    let Some(popover) = button.popover() else {
        return;
    };
    if popover.focus_child().is_none() {
        popover.child_focus(gtk::DirectionType::TabForward);
    }
    if let Some(window) = popover.root().and_downcast::<gtk::Window>() {
        window.set_focus_visible(true);
    }
}

/// St's `popup-menu` keys (st-widget.c `st_widget_key_press_event`:
/// Menu, or Shift+F10) while `widget` or a widget inside it has the
/// keyboard focus. `open` returns whether a menu opened.
fn on_popup_menu_key(widget: &impl IsA<gtk::Widget>, open: impl Fn() -> bool + 'static) {
    let Some(trigger) = gtk::ShortcutTrigger::parse_string("<Shift>F10|Menu") else {
        return;
    };
    let action = gtk::CallbackAction::new(move |_, _| {
        if open() {
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    let controller = gtk::ShortcutController::new();
    controller.add_shortcut(gtk::Shortcut::new(Some(trigger), Some(action)));
    widget.add_controller(controller);
}

/// The panel's live tray menu buttons, in strip order.
fn tray_menu_buttons(tray: &gtk::Box) -> Vec<gtk::MenuButton> {
    let mut buttons = Vec::new();
    let mut child = tray.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Ok(button) = widget.downcast::<gtk::MenuButton>() {
            buttons.push(button);
        }
    }
    buttons
}

/// Whether any panel menu (clock, system, accessibility, tray) is open.
fn panel_menu_open(
    clock: &gtk::MenuButton,
    system: &gtk::MenuButton,
    a11y: &gtk::MenuButton,
    input: &gtk::MenuButton,
    input_source: &gtk::MenuButton,
    tray: &gtk::Box,
) -> bool {
    clock.is_active()
        || system.is_active()
        || a11y.is_active()
        || input.is_active()
        || input_source.is_active()
        || tray_menu_buttons(tray).iter().any(|b| b.is_active())
}

/// Close every open panel menu; a button that owned one keeps focus.
/// Each popdown of a visible popover banks one guard credit before
/// the popdown, so the matching `closed` signal keeps the hold
/// whenever it lands (G-PANEL-FOCUS).
fn close_panel_menus(
    clock: &gtk::MenuButton,
    system: &gtk::MenuButton,
    a11y: &gtk::MenuButton,
    input: &gtk::MenuButton,
    input_source: &gtk::MenuButton,
    tray: &gtk::Box,
    guard: &Cell<panel_focus::EscapeGuard>,
) {
    let mut buttons = vec![
        clock.clone(),
        system.clone(),
        a11y.clone(),
        input.clone(),
        input_source.clone(),
    ];
    buttons.extend(tray_menu_buttons(tray));
    for button in buttons {
        if button.is_active() {
            if let Some(popover) = button.popover() {
                if popover.is_visible() {
                    let mut state = guard.get();
                    state.note_escape_close();
                    guard.set(state);
                }
            }
            button.popdown();
            button.grab_focus();
        }
    }
}

/// Give the panel's Ctrl+Alt+Tab keyboard back to the client.
fn release_panel_focus(window: &gtk::ApplicationWindow, held: &Rc<Cell<bool>>) {
    held.set(false);
    window.set_keyboard_mode(KeyboardMode::OnDemand);
}

/// The panel owns exclusive keyboard (idempotent: layer-shell ignores
/// an unchanged mode, so re-asserting a live hold is a no-op).
fn assert_panel_hold(window: &gtk::ApplicationWindow, held: &Rc<Cell<bool>>) {
    window.set_keyboard_mode(KeyboardMode::Exclusive);
    held.set(true);
}

/// `.panel-button`'s CSS margin (style.css): GNOME's 3px transparent
/// border, which is part of the button there.
const PANEL_BUTTON_MARGIN_PX: f64 = 3.0;

/// Where Activities is drawn: `(start, width)` in logical pixels from
/// the panel's leading edge, its margin included. First in its box, it
/// reaches the screen edge, as GNOME's button does.
fn activities_span(activities: &gtk::Button) -> Option<(u32, u32)> {
    let root = activities.root()?;
    let bounds = activities.compute_bounds(&root)?;
    let panel = f64::from(root.width());
    if !activities.is_mapped() || panel <= 0.0 || bounds.width() <= 0.0 {
        return None;
    }
    let (x, w) = (f64::from(bounds.x()), f64::from(bounds.width()));
    let lead = if activities.direction() == gtk::TextDirection::Rtl {
        panel - (x + w)
    } else {
        x
    };
    let first = activities.prev_sibling().is_none();
    let start = if first {
        0.0
    } else {
        (lead - PANEL_BUTTON_MARGIN_PX).max(0.0)
    };
    let end = lead + w + PANEL_BUTTON_MARGIN_PX;
    Some((start.round() as u32, (end - start).round() as u32))
}

/// Tell the compositor where Activities is (control 0.78) when it moved
/// or the connection is new.
fn send_activities_bounds(
    control: &mut ControlClient,
    activities: &gtk::Button,
    sent: &Cell<Option<SentActivitiesBounds>>,
) {
    let Some(span) = activities_span(activities) else {
        return;
    };
    let key = (control.connection_generation(), span);
    if sent.get() != Some(key) && control.set_activities_bounds(span.0, span.1).is_ok() {
        sent.set(Some(key));
    }
}

/// Ctrl+Alt+Tab's Top Bar group (`switch-panels`): the panel takes
/// exclusive keyboard and its first control takes GTK focus, in either
/// direction (ctrlAltTab.js `focusGroup` navigates TAB_FORWARD). That is
/// Activities unless an extension put a menu ahead of it.
fn focus_panel(
    window: &gtk::ApplicationWindow,
    left: &gtk::Box,
    activities: &gtk::Button,
    held: &Rc<Cell<bool>>,
) {
    assert_panel_hold(window, held);
    window.present();
    window.set_focus_visible(true);
    let first = left.first_child();
    if !first.is_some_and(|w| w.is_visible() && w.grab_focus()) {
        activities.grab_focus();
    }
}

fn render_pills(shell: &mut Shell) {
    let wanted = match shell.control.as_ref() {
        Some(control) => {
            let model = control.model();
            if let Some(count) = model.fixed_workspace_count() {
                (0..count)
                    .map(|workspace| workspace == model.active_workspace())
                    .collect()
            } else {
                let occupied: Vec<u32> = model
                    .windows()
                    .iter()
                    .filter(|w| !w.on_all_workspaces)
                    .map(|w| w.workspace)
                    .collect();
                logic::workspace_pills(model.workspaces(), model.active_workspace(), &occupied)
            }
        }
        None => vec![true],
    };
    if wanted == shell.pill_state {
        return;
    }
    shell.pills.show(&wanted);
    shell.pill_state = wanted;
}

/// The compositor's workspaces and windows, for the tour; `apps` is whether
/// the overview shows the app grid.
fn tour_desktop(model: &tuna_shell_host::model::ShellModel, apps: bool) -> layout_tour::Desktop {
    layout_tour::Desktop {
        overview: model.is_overview_open(),
        apps,
        active: model.active_workspace(),
        workspaces: model.workspaces().to_vec(),
        windows: model
            .windows()
            .iter()
            .map(|window| layout_tour::DesktopWindow {
                id: window.id,
                workspace: window.workspace,
                focused: window.active,
                everywhere: window.on_all_workspaces,
                title: window.title.clone(),
            })
            .collect(),
    }
}

/// Send scroll mode's tour's workspace and window commands.
fn connect_tour(tour: &Rc<layout_tour_window::LayoutTourWindow>, shell: &Rc<RefCell<Shell>>) {
    let (focus, activate) = (shell.clone(), shell.clone());
    tour.connect_compositor(
        move |workspace| {
            let mut shell = focus.try_borrow_mut().ok()?;
            shell.control.as_mut()?.focus_workspace(workspace).ok()
        },
        move |window| {
            let mut shell = activate.try_borrow_mut().ok()?;
            shell.control.as_mut()?.activate_window(window).ok()
        },
    );
}

/// The active workspace's position among the compositor's, which the
/// `workspace-names` entries go by.
fn active_workspace_position(shell: &Shell) -> Option<usize> {
    let model = shell.control.as_ref()?.model();
    let active = model.active_workspace();
    model.workspaces().iter().position(|id| *id == active)
}

/// What the date menu draws above and below its calendar column
/// (style.css): the popup's 6px gap from the panel and from the screen
/// edge, its 1px border and 6px padding, and the calendar area's 4px
/// padding, each twice.
const DATE_MENU_CHROME: i32 = 2 * (6 + 1 + 6 + 4);

/// GNOME 51's date menu: the notification list beside the calendar
/// column, back on today each time it opens (dateMenu.js).
fn calendar_popover(
    notes: &gtk::Box,
    apps: &Rc<live_apps::LiveApps>,
) -> (gtk::Popover, Rc<calendar::CalendarUi>) {
    let popover = transient::MenuPopover::new_popover();
    popover.add_css_class("tuna-shell-popover");
    popover.add_css_class("tuna-cal");
    popover.set_has_arrow(false);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.add_css_class("calendar-area");
    let cal = calendar::CalendarUi::new(wall_clock::now().date(), apps);
    row.append(notes);
    row.append(&cal.column);
    popover.set_child(Some(&row));
    {
        let cal = cal.clone();
        popover.connect_show(move |popup| {
            cal.reset();
            // Keep the menu on its monitor. GNOME caps a panel menu at
            // the work area (panelMenu.js `_onOpenStateChanged`), so the
            // column may take what is left under the panel.
            let parent = popup.parent();
            let surface = parent
                .as_ref()
                .and_then(|widget| widget.native())
                .and_then(|native| native.surface());
            if let Some(monitor) = surface.as_ref().and_then(|surface| {
                gtk::prelude::WidgetExt::display(popup).monitor_at_surface(surface)
            }) {
                let panel_height = parent
                    .as_ref()
                    .map_or(tuna_shell_control::PANEL_HEIGHT as i32, |widget| {
                        widget.height()
                    });
                cal.fit_height(monitor.geometry().height() - panel_height - DATE_MENU_CHROME);
            }
        });
    }
    {
        let popover = popover.downgrade();
        cal.connect_open(move || {
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
        });
    }
    (popover, cal)
}

/// `Shell.App.activate()` for a media player's app (mpris.js `raise`):
/// raise the app's window when it runs, else launch it.
fn activate_app(shell: &RefCell<Shell>, entry: &tuna_shell_host::apps::AppEntry) {
    let mut shell = shell.borrow_mut();
    let window = shell
        .control
        .as_ref()
        .and_then(|control| control.model().app_window(&entry.app_id));
    match (window, shell.control.as_mut()) {
        (Some(id), Some(control)) => {
            let _ = control.activate_window(id);
        }
        _ => {
            let _ = tuna_shell_host::apps::launch(entry);
        }
    }
}

/// One GNOME 51 quick toggle (`.quick-toggle`): icon, bold title and an
/// optional subtitle in a 12em by 48px pill (176x48 at 11pt), so it
/// grows with the text scaling factor as GNOME's does (#1707).
fn qs_tile(icon: &str, title: &str, subtitle: Option<&str>) -> services::Tile {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 9);
    // The pill's inner padding lives on its content, so the toggle's
    // own min-width is GNOME's whole 12em.
    content.add_css_class("qs-toggle-content");
    let image = gtk::Image::from_icon_name(icon);
    image.set_valign(gtk::Align::Center);
    image.add_css_class("qs-icon");
    content.append(&image);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
    text.set_valign(gtk::Align::Center);
    // Fixed-width toggles (GNOME's 12em): labels ellipsize instead of
    // widening the panel.
    let t = gtk::Label::new(Some(title));
    t.set_xalign(0.0);
    t.set_max_width_chars(1);
    t.set_hexpand(true);
    t.set_ellipsize(gtk::pango::EllipsizeMode::End);
    t.add_css_class("qs-title");
    text.append(&t);
    let s = gtk::Label::new(subtitle);
    s.set_xalign(0.0);
    s.set_max_width_chars(1);
    s.set_hexpand(true);
    s.set_ellipsize(gtk::pango::EllipsizeMode::End);
    s.add_css_class("qs-subtitle");
    s.set_visible(subtitle.is_some());
    text.append(&s);
    content.append(&text);
    let toggle = gtk::ToggleButton::builder().child(&content).build();
    toggle.add_css_class("qs-toggle");
    toggle.update_property(&[gtk::accessible::Property::Label(title)]);
    services::Tile::new(toggle, s, image)
}

/// A GNOME quick toggle with a menu (`.quick-toggle-has-menu`): the
/// toggle, a 1px separator, and an arrow that opens `menu` in place.
fn qs_menu_tile(icon: &str, title: &str, subtitle: Option<&str>, menu: &QsMenu) -> services::Tile {
    let mut tile = qs_tile(icon, title, subtitle);
    tile.button.add_css_class("has-menu");
    let outer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    outer.add_css_class("qs-toggle-has-menu");
    outer.append(&tile.button);
    tile.button.set_hexpand(true);
    let separator = gtk::Separator::new(gtk::Orientation::Vertical);
    separator.add_css_class("qs-separator");
    outer.append(&separator);
    let arrow = gtk::ToggleButton::new();
    arrow.set_icon_name("go-next-symbolic");
    arrow.add_css_class("qs-menu-button");
    arrow.update_property(&[gtk::accessible::Property::Label(&format!("{title} Menu"))]);
    outer.append(&arrow);
    if title == layout_mode::TITLE {
        qs_trace::menu_button(&arrow, &format!("{title} Menu"));
    }
    // QuickMenuToggle: `popup-menu` on the toggle or its arrow opens the
    // menu while it is enabled (quickSettings.js).
    {
        let arrow = arrow.downgrade();
        on_popup_menu_key(&outer, move || {
            arrow
                .upgrade()
                .filter(|arrow| arrow.is_visible())
                .map(|arrow| arrow.set_active(true))
                .is_some()
        });
    }
    {
        let motion = menu.motion.clone();
        arrow.connect_toggled(move |a| motion.set_open(a.is_active()));
    }
    {
        let arrow = arrow.clone();
        menu.revealer.connect_visible_notify(move |r| {
            if arrow.is_active() != r.is_visible() {
                arrow.set_active(r.is_visible());
            }
        });
    }
    // The separator and arrow follow the toggle's checked state.
    {
        let (outer, button) = (outer.clone(), tile.button.clone());
        let sync = move || {
            if button.is_active() {
                outer.add_css_class("checked");
            } else {
                outer.remove_css_class("checked");
            }
        };
        sync();
        tile.button.connect_toggled(move |_| sync());
    }
    tile.outer = outer.upcast();
    tile
}

/// A quick toggle's menu (`.quick-toggle-menu`): a header with a round
/// icon and title, then a section of items. Shown in place, spanning
/// the grid under its toggle's row.
struct QsMenu {
    /// The menu's open state: visible while open (or closing).
    revealer: gtk::Box,
    /// Grows and fades the menu open and closed (GNOME 51's
    /// QuickToggleMenu).
    motion: Rc<transient::Submenu>,
    header_icon: gtk::Image,
    section: gtk::Box,
}

impl QsMenu {
    fn new(icon: &str, title: &str) -> Self {
        let revealer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        revealer.set_visible(false);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.add_css_class("qs-menu");
        let bin = transient::MotionBin::new(&body);
        revealer.append(&bin);
        let motion = transient::Submenu::new(&revealer, &bin);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        header.add_css_class("qs-menu-header");
        let header_icon = gtk::Image::from_icon_name(icon);
        header_icon.add_css_class("qs-menu-icon");
        header_icon.set_pixel_size(24);
        header.append(&header_icon);
        let label = gtk::Label::new(Some(title));
        label.add_css_class("qs-menu-title");
        header.append(&label);
        body.append(&header);
        let section = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.append(&section);
        Self {
            revealer,
            motion,
            header_icon,
            section,
        }
    }

    /// One item: icon, label and a check ornament (hidden until set).
    fn item(&self, icon: Option<&str>, label: &str) -> (gtk::Button, gtk::Image) {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        if let Some(icon) = icon {
            row.append(&gtk::Image::from_icon_name(icon));
        }
        row.append(&gtk::Label::new(Some(label)));
        let ornament = gtk::Image::from_icon_name("ornament-check-symbolic");
        ornament.set_visible(false);
        row.append(&ornament);
        let button = gtk::Button::builder().child(&row).build();
        button.add_css_class("qs-menu-item");
        button.update_property(&[gtk::accessible::Property::Label(label)]);
        self.section.append(&button);
        (button, ornament)
    }

    /// A box for items rebuilt at run time (the Wi-Fi networks).
    fn list(&self) -> gtk::Box {
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        self.section.append(&list);
        list
    }

    fn separator(&self) -> gtk::Separator {
        let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
        separator.add_css_class("qs-menu-separator");
        self.section.append(&separator);
        separator
    }
}

/// The class every part of the quick-settings panel that dims under an
/// open toggle menu carries (style.css `.qs-dimmed .qs-dimmable`).
const QS_DIMMABLE: &str = "qs-dimmable";
/// The panel's class while a toggle menu is open in it.
const QS_DIMMED: &str = "qs-dimmed";

fn quick_settings_order(
    registered: &[String],
    configured: &[String],
    hidden: &[String],
) -> Vec<String> {
    let mut ordered = Vec::with_capacity(registered.len());
    for id in configured.iter().chain(registered) {
        if registered.contains(id) && !ordered.contains(id) {
            ordered.push(id.clone());
        }
    }
    ordered
        .into_iter()
        .filter(|id| !hidden.contains(id))
        .collect()
}

/// The toggle ids the grid shows, in order. The stored layout and hidden
/// set apply only while editing is on; off is GNOME 51's fixed grid, and
/// leaves the stored values for the next time it is on.
fn quick_settings_grid_ids(
    registered: &[String],
    editable: bool,
    layout: &[String],
    hidden: &[String],
) -> Vec<String> {
    if !editable {
        return registered.to_vec();
    }
    quick_settings_order(registered, layout, hidden)
}

/// The editor's two reorder buttons.
#[derive(Clone, Copy, PartialEq, Eq)]
enum QsMove {
    Up,
    Down,
}

/// The full stored order after moving toggle `id` one place within its
/// editor group: it trades places with the nearest registered toggle of
/// its own category, and every other id keeps its position, including
/// stored ids not registered now (an extension's while it is off). `None`
/// when `id` is already first or last in its group.
fn quick_settings_move(
    registered: &[(String, &str)],
    stored: &[String],
    id: &str,
    direction: QsMove,
) -> Option<Vec<String>> {
    let category = |id: &str| {
        registered
            .iter()
            .find(|(other, _)| other == id)
            .map(|(_, category)| *category)
    };
    let moved = category(id)?;
    let mut order: Vec<String> = Vec::with_capacity(stored.len() + registered.len());
    for id in stored.iter().chain(registered.iter().map(|(id, _)| id)) {
        if !order.contains(id) {
            order.push(id.clone());
        }
    }
    let index = order.iter().position(|other| other == id)?;
    let same_group = |other: &usize| category(&order[*other]) == Some(moved);
    let neighbour = match direction {
        QsMove::Up => (0..index).rev().find(same_group),
        QsMove::Down => (index + 1..order.len()).find(same_group),
    }?;
    order.swap(index, neighbour);
    Some(order)
}

/// Show `text` on a Quick Settings editor button, but name it `name` for
/// assistive technology. `set_label` makes GTK take the accessible name from
/// the visible label, which wins over a `Label` property until it is reset.
fn label_qs_button(button: &gtk::Button, text: &str, name: &str) {
    button.set_label(text);
    button.reset_relation(gtk::AccessibleRelation::LabelledBy);
    button.update_property(&[gtk::accessible::Property::Label(name)]);
}

/// GNOME's quick-settings grid (`QuickSettingsLayout`): two 12em
/// columns (176px at 11pt), 12px apart; hidden toggles leave no gap; an open toggle
/// menu takes a full-width row under its toggle's row.
///
/// The grid also owns GNOME's dimming (quickSettings.js `_setDimmed`):
/// while any of its menus is open the whole grid dims but the menu, so
/// every toggle added here dims, the built-in ones and extensions'
/// alike, and every menu added here dims the panel and closes with it.
struct QsGrid {
    grid: gtk::Grid,
    items: RefCell<Vec<QsGridItem>>,
    settings: Option<gio::Settings>,
    /// The quick-settings panel the grid sits in, dimmed while a menu
    /// is open.
    panel: glib::WeakRef<gtk::Popover>,
    /// The editor that takes the grid's place, and the button that
    /// swaps the two (shown while `editable`).
    editor: gtk::Box,
    /// The headings of [`QS_CATEGORIES`].
    headings: [gtk::Label; QS_CATEGORIES.len()],
    edit_button: gtk::Button,
    /// The panel's menus outside the grid (power, sound, brightness),
    /// which dim it too: the editor opens with every menu closed.
    panel_menus: RefCell<Vec<gtk::Box>>,
}

struct QsGridItem {
    id: String,
    category: &'static str,
    outer: gtk::Widget,
    wrapper: gtk::Box,
    menu: Option<gtk::Box>,
    row: QsEditorRow,
}

/// A toggle's row in the editor. It lives as long as the toggle does and
/// is moved and updated in place, so the keyboard focus stays in it.
struct QsEditorRow {
    row: gtk::Box,
    shown: gtk::CheckButton,
    up: gtk::Button,
    down: gtk::Button,
}

/// The editor's groups, each under its heading, in order.
const QS_CATEGORIES: [&str; 5] = [
    "Connectivity",
    "Device",
    "Personalization",
    "Privacy",
    "Accessibility",
];

impl QsGrid {
    fn new(panel: &gtk::Popover, settings: Option<gio::Settings>) -> Rc<Self> {
        let grid = gtk::Grid::builder()
            .row_spacing(12)
            .column_spacing(12)
            .column_homogeneous(true)
            .build();
        grid.add_css_class("qs-grid");
        let editor = gtk::Box::new(gtk::Orientation::Vertical, 8);
        editor.add_css_class("qs-editor");
        editor.set_visible(false);
        let headings = QS_CATEGORIES.map(|category| {
            let heading = gtk::Label::new(Some(category));
            heading.set_xalign(0.0);
            heading.add_css_class("qs-title");
            editor.append(&heading);
            heading
        });
        let edit_button = gtk::Button::new();
        label_qs_button(&edit_button, "Edit", "Edit Quick Settings");
        edit_button.set_visible(
            settings
                .as_ref()
                .is_some_and(|settings| settings.boolean("editable")),
        );
        let this = Rc::new(Self {
            editor,
            headings,
            edit_button,
            panel_menus: RefCell::default(),
            grid,
            items: RefCell::new(Vec::new()),
            settings,
            panel: panel.downgrade(),
        });
        if let Some(settings) = this.settings.as_ref() {
            let weak = Rc::downgrade(&this);
            settings.connect_changed(None, move |_, _| {
                if let Some(grid) = weak.upgrade() {
                    grid.sync_settings();
                }
            });
            let weak = Rc::downgrade(&this);
            settings.connect_changed(Some("editable"), move |settings, _| {
                let Some(grid) = weak.upgrade() else { return };
                grid.edit_button.set_visible(settings.boolean("editable"));
                if !settings.boolean("editable") {
                    grid.close_editor();
                }
            });
        }
        let weak = Rc::downgrade(&this);
        this.edit_button.connect_clicked(move |_| {
            let Some(grid) = weak.upgrade() else { return };
            if grid.editor.get_visible() {
                grid.close_editor();
            } else {
                grid.open_editor();
            }
        });
        // Closing the panel closes whichever menu was open in it, and
        // the editor: the panel opens on the toggles.
        let weak = Rc::downgrade(&this);
        panel.connect_closed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.close_menus();
                this.close_editor();
            }
        });
        this
    }

    fn add(
        self: &Rc<Self>,
        id: &str,
        category: &'static str,
        title: &str,
        tile: &services::Tile,
        menu: Option<&QsMenu>,
    ) {
        let menu = menu.map(|m| m.revealer.clone());
        tile.outer.add_css_class(QS_DIMMABLE);
        // GtkGrid lines toggles up by baseline, and a toggle with a
        // subtitle has a different one: the row grows 2px past GNOME's
        // 48. A vertical box reports no baseline.
        let wrapper = gtk::Box::new(gtk::Orientation::Vertical, 0);
        wrapper.append(&tile.outer);
        let row = self.editor_row(id, title);
        self.editor.append(&row.row);
        self.items.borrow_mut().push(QsGridItem {
            id: id.to_owned(),
            category,
            outer: tile.outer.clone(),
            wrapper,
            menu: menu.clone(),
            row,
        });
        // A strong reference: the grid lives as long as its tiles do
        // (the quick-settings popover, for the whole session).
        let this = self.clone();
        tile.outer.connect_visible_notify(move |_| this.relayout());
        if let Some(menu) = menu {
            let this = self.clone();
            let grid = this.clone();
            menu.connect_visible_notify(move |_| grid.relayout());
            transient::connect_submenu_open(&menu, move |_| this.sync_dimmed());
        }
        self.sync_settings();
    }

    /// Take a toggle (by its `outer` widget) and its menu out again
    /// (an extension's toggle that went away).
    fn remove(&self, outer: &gtk::Widget) {
        let removed = {
            let mut items = self.items.borrow_mut();
            let index = items.iter().position(|item| item.outer == *outer);
            index.map(|index| items.remove(index))
        };
        let Some(item) = removed else { return };
        // The keyboard carries on from the row beside this one. (A group's
        // heading takes no focus.)
        let row = &item.row.row;
        let focus = row.root().and_then(|root| root.focus());
        if focus.is_some_and(|focus| focus.is_ancestor(row)) {
            let beside = [row.next_sibling(), row.prev_sibling()];
            let moved = beside
                .iter()
                .flatten()
                .any(|widget| widget.child_focus(gtk::DirectionType::TabForward));
            if !moved {
                self.edit_button.grab_focus();
            }
        }
        self.editor.remove(row);
        self.sync_settings();
        self.sync_dimmed();
    }

    /// Dim the panel while any of its menus is open, in the grid or
    /// outside it.
    fn sync_dimmed(&self) {
        let Some(panel) = self.panel.upgrade() else {
            return;
        };
        // A closing menu no longer holds the dim: GNOME undims as it
        // starts to close.
        let dims = self
            .items
            .borrow()
            .iter()
            .filter_map(|item| item.menu.as_ref())
            .chain(self.panel_menus.borrow().iter())
            .any(transient::submenu_is_open);
        if dims {
            panel.add_css_class(QS_DIMMED);
        } else {
            panel.remove_css_class(QS_DIMMED);
        }
    }

    fn close_menus(&self) {
        // Collected first, so no borrow is held while handlers run.
        let menus: Vec<gtk::Box> = self
            .items
            .borrow()
            .iter()
            .filter_map(|item| item.menu.clone())
            .collect();
        for menu in menus {
            menu.set_visible(false);
        }
    }

    fn relayout(&self) {
        while let Some(child) = self.grid.first_child() {
            self.grid.remove(&child);
        }
        let items = self.items.borrow();
        let registered: Vec<_> = items.iter().map(|item| item.id.clone()).collect();
        let editable = self
            .settings
            .as_ref()
            .is_some_and(|settings| settings.boolean("editable"));
        let ids = quick_settings_grid_ids(
            &registered,
            editable,
            &self.stored("layout"),
            &self.stored("hidden"),
        );
        let visible: Vec<_> = ids
            .iter()
            .filter_map(|id| {
                items
                    .iter()
                    .find(|item| item.id == *id && item.outer.is_visible())
            })
            .collect();
        let mut row = 0;
        for pair in visible.chunks(2) {
            for (col, item) in pair.iter().enumerate() {
                self.grid.attach(&item.wrapper, col as i32, row, 1, 1);
            }
            row += 1;
            for item in pair {
                if let Some(menu) = &item.menu {
                    self.grid.attach(menu, 0, row, 2, 1);
                    row += 1;
                }
            }
        }
        // A toggle left out takes its open menu with it: that would dim
        // the panel from outside the grid. Collected first, so no borrow
        // is held while handlers run.
        let left_out: Vec<gtk::Box> = items
            .iter()
            .filter(|item| !visible.iter().any(|shown| shown.outer == item.outer))
            .filter_map(|item| item.menu.clone())
            .collect();
        drop(visible);
        drop(items);
        for menu in left_out {
            menu.set_visible(false);
        }
    }

    /// The ids stored under `key` (`layout` or `hidden`).
    fn stored(&self, key: &str) -> Vec<String> {
        self.settings
            .as_ref()
            .map(|settings| settings.strv(key).iter().map(ToString::to_string).collect())
            .unwrap_or_default()
    }

    /// Save `ids` under `key`, and show what is stored now.
    fn store(&self, key: &str, ids: &[String]) {
        let Some(settings) = self.settings.as_ref() else {
            return;
        };
        let refs: Vec<_> = ids.iter().map(String::as_str).collect();
        if let Err(error) = settings.set_strv(key, refs.as_slice()) {
            eprintln!("tuna-shell-gtk: saving Quick Settings {key} failed: {error}");
        }
        self.sync_settings();
    }

    /// Bring the grid and the editor in step with the settings and the
    /// toggles there are.
    fn sync_settings(&self) {
        self.relayout();
        self.sync_editor();
    }

    /// The layout to save for one press of a toggle's reorder button.
    fn moved_layout(&self, id: &str, direction: QsMove) -> Option<Vec<String>> {
        let registered: Vec<_> = self
            .items
            .borrow()
            .iter()
            .map(|item| (item.id.clone(), item.category))
            .collect();
        quick_settings_move(&registered, &self.stored("layout"), id, direction)
    }

    /// Take on `menu`, one of the panel's outside the grid: it dims the
    /// panel while open and closes when the editor opens.
    fn add_panel_menu(self: &Rc<Self>, menu: &gtk::Box) {
        self.panel_menus.borrow_mut().push(menu.clone());
        let this = self.clone();
        transient::connect_submenu_open(menu, move |_| this.sync_dimmed());
    }

    /// Show the editor in the grid's place.
    fn open_editor(&self) {
        self.close_menus();
        // Cloned first, so no borrow is held while handlers run.
        let panel_menus = self.panel_menus.borrow().clone();
        for menu in panel_menus {
            menu.set_visible(false);
        }
        self.grid.set_visible(false);
        self.editor.set_visible(true);
        label_qs_button(&self.edit_button, "Done", "Finish editing Quick Settings");
    }

    /// Show the grid again.
    fn close_editor(&self) {
        self.editor.set_visible(false);
        self.grid.set_visible(true);
        label_qs_button(&self.edit_button, "Edit", "Edit Quick Settings");
    }

    fn editor_row(self: &Rc<Self>, id: &str, title: &str) -> QsEditorRow {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let shown = gtk::CheckButton::with_label(title);
        shown.set_hexpand(true);
        crate::ibus_property_menu::expose_toggle_action(&shown);
        row.append(&shown);
        {
            let (grid, id) = (Rc::downgrade(self), id.to_owned());
            shown.connect_toggled(move |check| {
                let Some(grid) = grid.upgrade() else { return };
                let mut hidden = grid.stored("hidden");
                // `sync_editor` set it: there is nothing to save.
                if hidden.contains(&id) != check.is_active() {
                    return;
                }
                if check.is_active() {
                    hidden.retain(|hidden_id| hidden_id != &id);
                } else {
                    hidden.push(id.clone());
                }
                grid.store("hidden", &hidden);
            });
        }
        let move_button = |text: &str, label: String, direction: QsMove| {
            let button = gtk::Button::new();
            label_qs_button(&button, text, &label);
            let (grid, id) = (Rc::downgrade(self), id.to_owned());
            button.connect_clicked(move |button| {
                let Some(grid) = grid.upgrade() else { return };
                if let Some(order) = grid.moved_layout(&id, direction) {
                    grid.store("layout", &order);
                    keep_in_view(button);
                }
            });
            row.append(&button);
            button
        };
        let up = move_button("Move up", format!("Move {title} up"), QsMove::Up);
        let down = move_button("Move down", format!("Move {title} down"), QsMove::Down);
        QsEditorRow {
            row,
            shown,
            up,
            down,
        }
    }

    /// Bring the editor's rows in step with the stored order and hidden
    /// set, each in its group.
    fn sync_editor(&self) {
        let hidden = self.stored("hidden");
        let items = self.items.borrow();
        let registered: Vec<_> = items.iter().map(|item| item.id.clone()).collect();
        let ordered = quick_settings_order(&registered, &self.stored("layout"), &[]);
        for (category, heading) in QS_CATEGORIES.iter().zip(&self.headings) {
            let mut above: gtk::Widget = heading.clone().upcast();
            for item in ordered
                .iter()
                .filter_map(|id| items.iter().find(|item| item.id == *id))
                .filter(|item| item.category == *category)
            {
                let row = &item.row;
                if row.row.prev_sibling().as_ref() != Some(&above) {
                    self.editor.reorder_child_after(&row.row, Some(&above));
                }
                above = row.row.clone().upcast();
                row.shown.set_active(!hidden.contains(&item.id));
                for (button, direction) in [(&row.up, QsMove::Up), (&row.down, QsMove::Down)] {
                    let available = self.moved_layout(&item.id, direction).is_some();
                    set_move_available(button, available);
                }
            }
        }
    }
}

/// Mark a reorder button at the end of its group unavailable, to the eye
/// and to a screen reader. It stays sensitive: an insensitive button
/// would drop the keyboard focus of the move that got it there.
fn set_move_available(button: &gtk::Button, available: bool) {
    if available {
        button.remove_css_class("qs-move-unavailable");
        button.reset_state(gtk::AccessibleState::Disabled);
    } else {
        button.add_css_class("qs-move-unavailable");
        button.update_state(&[gtk::accessible::State::Disabled(true)]);
    }
}

/// Scroll the panel to `button` once its moved row is laid out: GTK
/// scrolls only when the focus changes, and a move keeps it.
fn keep_in_view(button: &gtk::Button) {
    // The first tick comes before the layout that places the row.
    let laid_out = Cell::new(false);
    button.add_tick_callback(move |button, _| {
        if !laid_out.replace(true) {
            return glib::ControlFlow::Continue;
        }
        if let Some(viewport) = button
            .ancestor(gtk::Viewport::static_type())
            .and_downcast::<gtk::Viewport>()
        {
            viewport.scroll_to(button, None);
        }
        glib::ControlFlow::Break
    });
}

fn qs_round(icon: &str, label: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.add_css_class("qs-round");
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    button
}

/// The panel's status icons that quick-settings services drive.
struct PanelIcons {
    mic: gtk::Image,
    camera: gtk::Image,
    network: gtk::Image,
    location: gtk::Image,
    dnd: gtk::Image,
    airplane: gtk::Image,
    caffeine: gtk::Image,
    /// Scroll mode's open-window-position (strip_position.rs).
    strip_position: gtk::Image,
    /// Scroll mode's center-focused-column (strip_focus_mode.rs).
    strip_focus_mode: gtk::Image,
    /// The update indicator (updates.rs).
    updates: gtk::Image,
    volume: gtk::Image,
    power_profile: gtk::Image,
    battery: gtk::Box,
    battery_icon: gtk::Image,
    battery_gauge: Rc<battery_gauge::Gauge>,
    battery_percentage: gtk::Label,
    shutdown: gtk::Image,
}

fn quick_settings_popover(
    app: &adw::Application,
    shell: &Rc<RefCell<Shell>>,
    notify: &Rc<notify::NotifyUi>,
    power_ui: &Rc<power::PowerUi>,
    brightness_controller: &Rc<brightness_service::Controller>,
    icons: PanelIcons,
    extension_host: &Rc<extensions::Host>,
) -> (
    gtk::Popover,
    Rc<services::PowerSaver>,
    Rc<layout_tour_window::LayoutTourWindow>,
) {
    let power_saver = Rc::new(services::PowerSaver::default());
    let popover = transient::MenuPopover::new_popover();
    popover.add_css_class("tuna-shell-popover");
    popover.add_css_class("tuna-qs");
    popover.set_has_arrow(false);
    qs_trace::presses(&popover);
    let col = gtk::Box::new(gtk::Orientation::Vertical, 12);

    // Top row (GNOME 51 `SystemItem`): with a battery, its pill leads and
    // the rest sit at the end; without one, screenshot and settings left,
    // lock and power right.
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    // Toggle grid, two columns, GNOME 51 order (panel.js
    // `_setupIndicators`). Tiles whose service is absent hide, and the
    // grid closes the gap. Its Edit button sits in the top row.
    let grid = QsGrid::new(&popover, settings("org.tuna.shell.quick-settings"));
    let power_item_icon = gtk::Image::from_icon_name("battery-level-100-symbolic");
    // The pill is named by its title; its label is not read again (and is
    // not mistaken for the panel's percentage).
    let power_item_label = glib::Object::builder::<gtk::Label>()
        .property("accessible-role", gtk::AccessibleRole::Presentation)
        .build();
    power_item_label.add_css_class("qs-title");
    let power_item_box = gtk::Box::new(gtk::Orientation::Horizontal, 9);
    power_item_box.append(&power_item_icon);
    power_item_box.append(&power_item_label);
    // Where an extension's badge shows (`decorate-shell`): shell-owned,
    // hidden until the host decorates the button.
    let power_item_badge = gtk::Label::new(None);
    power_item_badge.set_visible(false);
    power_item_badge.set_valign(gtk::Align::Center);
    power_item_box.append(&power_item_badge);
    // Ahead of GNOME (#1724), off by default: the mockup's gauge.
    let power_item_gauge = battery_gauge::Gauge::beside(&power_item_box, &power_item_icon);
    let power_item = gtk::Button::new();
    power_item.set_child(Some(&power_item_box));
    power_item.add_css_class("qs-power-item");
    power_item.set_visible(false);
    let laptop_spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    laptop_spacer.set_hexpand(true);
    power_item
        .bind_property("visible", &laptop_spacer, "visible")
        .sync_create()
        .build();
    let screenshot = qs_round("screenshooter-symbolic", "Take Screenshot");
    // GNOME shows the Settings app's own icon, in its symbolic form.
    let settings_btn = qs_round("emblem-system-symbolic", "Settings");
    settings_btn.set_child(Some(&gtk::Image::from_gicon(&gio::ThemedIcon::from_names(
        &["org.gnome.Settings-symbolic", "emblem-system-symbolic"],
    ))));
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    power_item
        .bind_property("visible", &spacer, "visible")
        .sync_create()
        .invert_boolean()
        .build();
    let lock = qs_round("system-lock-screen-symbolic", "Lock Screen");
    let power = qs_round("system-shutdown-symbolic", "Power Off Menu");
    // Room for a `decorate-shell` badge on a machine with no battery.
    let power_badge = gtk::Label::new(None);
    power_badge.set_visible(false);
    let power_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    power_box.set_halign(gtk::Align::Center);
    power_box.append(&gtk::Image::from_icon_name("system-shutdown-symbolic"));
    power_box.append(&power_badge);
    power.set_child(Some(&power_box));
    // What `from_icon_name` gave it, which the theme sizes by.
    power.add_css_class("image-button");
    extension_host.attach_decoration_target(extensions::DecorationTarget {
        anchor: tuna_extension::decoration::Anchor::QuickSettingsPower,
        control: power_item.clone().upcast(),
        badge: power_item_badge,
        fallback: Some((power.clone().upcast(), power_badge)),
    });
    top.append(&power_item);
    top.append(&laptop_spacer);
    top.append(&screenshot);
    top.append(&settings_btn);
    top.append(&grid.edit_button);
    top.append(&spacer);
    top.append(&lock);
    top.append(&power);
    {
        // GNOME's Screenshot button, through org.gnome.Shell.Screenshot
        // (#61): close the menu first so it is not in the shot.
        let (popover, notify) = (popover.clone(), notify.clone());
        screenshot.connect_clicked(move |_| {
            popover.popdown();
            take_screenshot(false, notify.clone(), Box::new(|_| {}));
        });
    }
    {
        // GNOME opens Settings' Power panel (gnome-power-panel.desktop).
        let popover = popover.clone();
        power_item.connect_clicked(move |_| {
            popover.popdown();
            open_settings_panel("power");
        });
    }
    settings_btn.connect_clicked(|_| {
        let context = tuna_shell_host::apps::application_launch_context();
        let _ = gio::AppInfo::launch_default_for_uri("settings://", Some(&context)).or_else(|_| {
            tuna_shell_host::apps::application_command("gnome-control-center")
                .spawn()
                .map(|_| ())
                .map_err(|e| glib::Error::new(gio::IOErrorEnum::Failed, &e.to_string()))
        });
    });
    {
        let shell = shell.clone();
        let popover = popover.clone();
        lock.connect_clicked(move |_| {
            popover.popdown();
            // Administrative lockdown (#357): a disabled lock screen
            // refuses the click (live read per activation, so no stale
            // shell path can bypass the policy).
            if !lockdown::read().entry_visibility().lock_screen {
                eprintln!("tuna-shell-gtk: lock refused by administrator policy");
                return;
            }
            if let Some(control) = shell.borrow_mut().control.as_mut() {
                if let Err(e) = control.lock() {
                    eprintln!("tuna-shell-gtk: lock failed: {e}");
                }
            }
        });
    }

    // Power: GNOME's shutdown menu (status/system.js ShutdownItem), a
    // quick toggle menu opening in place under the top row.
    let power_menu_box = QsMenu::new("system-shutdown-symbolic", "Power Off");
    // Kept for the lockdown watcher below, which hides the rows
    // `disable-log-out` denies (Restart…, Power Off…, Log Out…, as
    // gnome-session's CanReboot/CanShutdown/Logout refuse them) and the
    // separator once nothing follows it (popupMenu.js hides a trailing
    // separator).
    let mut power_rows: Vec<(power::Action, gtk::Button)> = Vec::new();
    let mut log_out_separator: Option<gtk::Separator> = None;
    for action in power_ui.actions() {
        let label = match action {
            power::Action::Suspend => "Suspend",
            power::Action::Restart => "Restart…",
            power::Action::PowerOff => "Power Off…",
            power::Action::LogOut => "Log Out…",
        };
        // GNOME's menu always separates the session actions, even when
        // no power action sits above them.
        if *action == power::Action::LogOut {
            log_out_separator = Some(power_menu_box.separator());
        }
        let (item, _) = power_menu_box.item(None, label);
        power_rows.push((*action, item.clone()));
        let (power_ui, popover, action) = (power_ui.clone(), popover.clone(), *action);
        item.connect_clicked(move |_| {
            popover.popdown();
            power_ui.activate(action);
        });
    }
    // GNOME 51's last row, under Log Out… (status/system.js ShutdownItem):
    // Switch User…, on a hardware session only. Its rule and the
    // AccountsService/logind facts behind it live in `user_switch.rs`.
    let switch_user = power_ui
        .offers_switch_user()
        .then(|| power_menu_box.item(None, user_switch::LABEL).0);
    let switch_availability = user_switch::Availability::new();
    if let Some(item) = switch_user.as_ref() {
        let (shell, popover, availability) =
            (shell.clone(), popover.clone(), switch_availability.clone());
        item.connect_clicked(move |_| {
            popover.popdown();
            // `activateSwitchUser` refuses an unavailable action; the
            // rule is re-read live, so a stale row cannot bypass it.
            let locked = shell.borrow().control.as_ref().is_some_and(|c| c.locked());
            let allowed = lockdown::read().entry_visibility().user_switch;
            if !user_switch::switch_user_visible(allowed, &availability.facts(), locked) {
                eprintln!("tuna-shell-gtk: switch user is not available");
                return;
            }
            // Lock first (`Main.screenShield.lock(false)`, which declines
            // while `disable-lock-screen` is set). The compositor's locked
            // state then brings the login screen (`LockWait::confirmed`);
            // without it this session stays.
            if !lockdown::read().entry_visibility().lock_screen {
                eprintln!("tuna-shell-gtk: switch user: screen lock is locked down, not locking");
                user_switch::goto_login_session();
                return;
            }
            let mut shell = shell.borrow_mut();
            match shell.control.as_mut().map(|c| c.lock()) {
                Some(Ok(request)) => shell.switch_wait.start(request),
                Some(Err(e)) => {
                    eprintln!("tuna-shell-gtk: switch user: lock failed: {e}; not switching");
                }
                None => {
                    eprintln!("tuna-shell-gtk: switch user: no compositor to lock; not switching");
                }
            }
        });
    }
    let power_menu = power_menu_box.revealer.clone();
    {
        let motion = power_menu_box.motion.clone();
        power.connect_clicked(move |_| motion.set_open(!motion.is_open()));
        // ShutdownItem opens its menu on `popup-menu` (status/system.js).
        let motion = power_menu_box.motion.clone();
        on_popup_menu_key(&power, move || {
            motion.set_open(true);
            true
        });
    }
    {
        let menu = power_menu.clone();
        popover.connect_closed(move |_| menu.set_visible(false));
    }
    // Administrative lockdown (#357): the lock button and the
    // session-ending rows follow the live policy; a nested session
    // with no rows shows no power menu at all. Switch User… follows
    // GNOME's whole rule (`user_switch::switch_user_visible`): the
    // policy, the AccountsService and seat facts, and the lock state.
    {
        let actions = power_ui.actions().to_vec();
        let power_button = power.clone();
        let offers_switch_user = switch_user.is_some();
        let (shell, availability) = (shell.clone(), switch_availability.clone());
        let apply: Rc<dyn Fn(lockdown::EntryVisibility)> =
            Rc::new(move |visible: lockdown::EntryVisibility| {
                lock.set_visible(visible.lock_screen);
                for (action, row) in &power_rows {
                    row.set_visible(power::action_allowed(*action, visible.log_out));
                }
                let locked = shell
                    .try_borrow()
                    .is_ok_and(|shell| shell.control.as_ref().is_some_and(|c| c.locked()));
                let switch_visible = switch_user.is_some()
                    && user_switch::switch_user_visible(
                        visible.user_switch,
                        &availability.facts(),
                        locked,
                    );
                if let Some(row) = switch_user.as_ref() {
                    row.set_visible(switch_visible);
                }
                if let Some(separator) = log_out_separator.as_ref() {
                    separator.set_visible(visible.log_out || switch_visible);
                }
                power.set_visible(
                    power::power_menu_visible_for(&actions, visible.log_out) || switch_visible,
                );
            });
        apply(lockdown::read().entry_visibility());
        {
            let apply = Rc::downgrade(&apply);
            switch_availability.connect_changed(Rc::new(move || {
                if let Some(apply) = apply.upgrade() {
                    apply(lockdown::read().entry_visibility());
                }
            }));
        }
        if offers_switch_user {
            switch_availability.start();
        }
        {
            // Opening the menu re-applies the rule, which also follows
            // the session's lock state (`_sessionUpdated`).
            let apply = apply.clone();
            power_button.connect_clicked(move |_| apply(lockdown::read().entry_visibility()));
        }
        if let Some(lockdown_settings) = settings(lockdown::SCHEMA) {
            lockdown_settings.connect_changed(None, move |_, _| {
                apply(lockdown::read().entry_visibility());
            });
            // Keep the settings object (and its signal) alive.
            std::mem::forget(lockdown_settings);
        }
    }

    // Volume: mute button plus slider (PipeWire via wpctl).
    let volume_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let mute = gtk::Button::from_icon_name("audio-volume-high-symbolic");
    mute.add_css_class("flat");
    mute.update_property(&[gtk::accessible::Property::Label("Mute")]);
    volume_row.append(&mute);
    let slider = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    slider.set_value(100.0);
    slider.set_hexpand(true);
    slider.update_property(&[gtk::accessible::Property::Label("Volume")]);
    volume_row.append(&slider);
    // GNOME's sound output menu (volume.js): an arrow beside the slider,
    // offered with more than one output.
    let sound_menu_ui = QsMenu::new("audio-headphones-symbolic", "Sound Output");
    let sound_list = sound_menu_ui.list();
    sound_menu_ui.separator();
    let (sound_settings, _) = sound_menu_ui.item(None, "Sound Settings");
    sound_settings.connect_clicked(|_| {
        open_settings_panel("sound");
    });
    let sound_arrow = gtk::ToggleButton::new();
    sound_arrow.set_icon_name("go-next-symbolic");
    sound_arrow.add_css_class("qs-slider-menu-button");
    sound_arrow.update_property(&[gtk::accessible::Property::Label("Open sound output menu")]);
    sound_arrow.set_visible(false);
    {
        let motion = sound_menu_ui.motion.clone();
        sound_arrow.connect_toggled(move |a| motion.set_open(a.is_active()));
    }
    {
        let arrow = sound_arrow.clone();
        sound_menu_ui.revealer.connect_visible_notify(move |r| {
            if arrow.is_active() != r.is_visible() {
                arrow.set_active(r.is_visible());
            }
        });
    }
    volume_row.append(&sound_arrow);
    // QuickSlider: `popup-menu` on the slider opens its menu when it has
    // one (quickSettings.js, `menuEnabled`).
    {
        let arrow = sound_arrow.downgrade();
        on_popup_menu_key(&slider, move || {
            arrow
                .upgrade()
                .filter(|arrow| arrow.is_visible())
                .map(|arrow| arrow.set_active(true))
                .is_some()
        });
    }

    // GNOME's microphone slider (volume.js `InputStreamSlider`): shown
    // only while an app records; the icon button mutes.
    let mic_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let mic_mute = gtk::Button::from_icon_name("microphone-sensitivity-medium-symbolic");
    mic_mute.add_css_class("flat");
    mic_mute.update_property(&[gtk::accessible::Property::Label("Mute")]);
    mic_row.append(&mic_mute);
    let mic = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    mic.set_hexpand(true);
    mic.update_property(&[gtk::accessible::Property::Label("Microphone")]);
    mic_row.append(&mic);
    // The input slider has a device menu like the output slider's
    // (volume.js), offered with more than one input.
    let input_menu_ui = QsMenu::new("audio-input-microphone-symbolic", "Sound Input");
    let input_list = input_menu_ui.list();
    let input_arrow = gtk::ToggleButton::new();
    input_arrow.set_icon_name("go-next-symbolic");
    input_arrow.add_css_class("qs-slider-menu-button");
    input_arrow.update_property(&[gtk::accessible::Property::Label("Open sound input menu")]);
    input_arrow.set_visible(false);
    {
        let motion = input_menu_ui.motion.clone();
        input_arrow.connect_toggled(move |a| motion.set_open(a.is_active()));
    }
    {
        let arrow = input_arrow.clone();
        input_menu_ui.revealer.connect_visible_notify(move |r| {
            if arrow.is_active() != r.is_visible() {
                arrow.set_active(r.is_visible());
            }
        });
    }
    mic_row.append(&input_arrow);
    mic_row.set_visible(false);

    // Brightness: hidden without a backlight.
    let brightness_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    brightness_row.append(&gtk::Image::from_icon_name("display-brightness-symbolic"));
    let brightness = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    brightness.set_hexpand(true);
    brightness.update_property(&[gtk::accessible::Property::Label("Brightness")]);
    brightness_row.append(&brightness);
    // Ahead of GNOME (#1723, gnome-shell!4461), off by default: the
    // slider's menu with the Automatic Screen Brightness switch.
    let brightness_menu_ui = QsMenu::new("display-brightness-symbolic", "Brightness");
    auto_brightness::install(&brightness_row, &brightness_menu_ui);

    // GNOME's Wi-Fi menu: the networks, then All Networks (Settings).
    let wifi_menu_ui = QsMenu::new("network-wireless-symbolic", "Wi\u{2013}Fi");
    let wifi_menu = wifi::WifiMenu::new(wifi_menu_ui.list());
    wifi_menu_ui.separator();
    let (all_networks, _) = wifi_menu_ui.item(None, "All Networks");
    all_networks.connect_clicked(|_| {
        open_settings_panel("wifi");
    });
    {
        let wifi_menu = wifi_menu.clone();
        wifi_menu_ui
            .revealer
            .connect_visible_notify(move |r| wifi_menu.set_open(r.is_visible()));
    }
    let wifi = qs_menu_tile("network-wireless-symbolic", "Wi-Fi", None, &wifi_menu_ui);
    wifi_menu.set_tile(wifi.clone());
    // GNOME's wired menu: the devices' profiles, then Wired Settings.
    let wired_menu_ui = QsMenu::new("network-wired-symbolic", "Wired Connections");
    let wired_menu = wired::WiredMenu::new(wired_menu_ui.list());
    wired_menu_ui.separator();
    let (wired_settings, _) = wired_menu_ui.item(None, "Wired Settings");
    wired_settings.connect_clicked(|_| {
        open_settings_panel("network");
    });
    let wired = qs_menu_tile("network-wired-symbolic", "Wired", None, &wired_menu_ui);
    wired_menu.set_tile(wired.clone());
    // GNOME's Bluetooth menu: devices, a placeholder, Bluetooth Settings.
    let bt_menu_ui = QsMenu::new("bluetooth-active-symbolic", "Bluetooth");
    let bt_list = bt_menu_ui.list();
    let bt_placeholder = gtk::Label::new(None);
    bt_placeholder.add_css_class("bt-menu-placeholder");
    bt_placeholder.set_wrap(true);
    bt_placeholder.set_justify(gtk::Justification::Center);
    bt_menu_ui.section.append(&bt_placeholder);
    let bt_menu = bt_menu::BtMenu::new(bt_list, bt_placeholder);
    bt_menu_ui.separator();
    let (bt_settings, _) = bt_menu_ui.item(None, "Bluetooth Settings");
    bt_settings.connect_clicked(|_| {
        open_settings_panel("bluetooth");
    });
    let bluetooth = qs_menu_tile("bluetooth-active-symbolic", "Bluetooth", None, &bt_menu_ui);
    bt_menu.set_tile(bluetooth.clone());
    // Printers (#362 P-ST-10): the live CUPS queue. The tile's
    // subtitle tracks the print service; its menu lists one compact
    // row per printer, refreshed whenever the menu opens. A row, Print
    // Settings or the toggle opens GNOME Settings on Printers; printers
    // have no on/off, so the toggle is momentary.
    let printers_menu_ui = QsMenu::new("printer-symbolic", "Printers");
    let printers_menu = printers::PrintersMenu::new(printers_menu_ui.list());
    printers_menu_ui.separator();
    let (print_settings, _) = printers_menu_ui.item(None, "Print Settings");
    print_settings.connect_clicked({
        let menu = printers_menu.clone();
        move |_| menu.open_settings()
    });
    let printers_tile = qs_menu_tile("printer-symbolic", "Printers", None, &printers_menu_ui);
    printers_menu.set_tile(printers_tile.clone());
    printers_menu.set_on_open({
        let popover = popover.clone();
        move || popover.popdown()
    });
    {
        let menu = printers_menu.clone();
        printers_menu_ui.revealer.connect_visible_notify(move |r| {
            if r.is_visible() {
                menu.refresh();
            }
        });
    }
    printers_tile.on_user_toggle({
        let menu = printers_menu.clone();
        move |on| {
            if on {
                menu.open_settings();
            }
        }
    });
    // GNOME's mobile broadband menu: the modems, then Mobile Network
    // Settings. Opening it re-reads the modems, so a freshly appeared
    // one lists without waiting for a daemon signal.
    let wwan_menu_ui = QsMenu::new(
        "network-cellular-signal-excellent-symbolic",
        "Mobile Network",
    );
    let wwan_menu = wwan::WwanMenu::new(wwan_menu_ui.list());
    wwan_menu_ui.separator();
    let (wwan_settings, _) = wwan_menu_ui.item(None, "Mobile Network Settings");
    wwan_settings.connect_clicked(|_| {
        open_settings_panel("wwan");
    });
    let wwan = qs_menu_tile(
        "network-cellular-signal-excellent-symbolic",
        "Mobile Network",
        None,
        &wwan_menu_ui,
    );
    wwan_menu.set_tile(wwan.clone());
    {
        let wwan_menu = wwan_menu.clone();
        wwan_menu_ui.revealer.connect_visible_notify(move |r| {
            if r.is_visible() {
                wwan_menu.refresh();
            }
        });
    }
    let power_menu_ui = QsMenu::new("power-profile-balanced-symbolic", "Power Mode");
    let power_items: Vec<(&'static str, gtk::Button, gtk::Image)> = [
        ("performance", "Performance"),
        ("balanced", "Balanced"),
        ("power-saver", "Power Saver"),
    ]
    .into_iter()
    .map(|(name, label)| {
        let (button, ornament) = power_menu_ui.item(Some(logic::power_mode_icon(name)), label);
        (name, button, ornament)
    })
    .collect();
    power_menu_ui.separator();
    let (power_settings, _) = power_menu_ui.item(None, "Power Settings");
    power_settings.connect_clicked(|_| {
        open_settings_panel("power");
    });
    let power_mode = qs_menu_tile(
        "power-profile-balanced-symbolic",
        "Power Mode",
        Some("Balanced"),
        &power_menu_ui,
    );
    let night = qs_tile("night-light-symbolic", "Night Light", None);
    let dark = qs_tile("dark-mode-symbolic", "Dark Style", None);
    let dnd_tile = qs_tile("notifications-disabled-symbolic", "Do Not Disturb", None);
    let auto_rotate = qs_tile("rotation-allowed-symbolic", "Auto Rotate", None);
    // Tuna Desktop's window layouts (#1497, #2016):
    // `org.tuna.shell.wm layout-mode`, which the compositor follows live.
    let layout_menu_ui = QsMenu::new(layout_mode::Layout::Windowed.icon(), layout_mode::TITLE);
    let layout_items: Vec<_> = layout_mode::Layout::ALL
        .into_iter()
        .map(|layout| {
            let (button, ornament) = layout_menu_ui.item(Some(layout.icon()), layout.label());
            let popover = popover.clone();
            button.connect_clicked(move |_| popover.popdown());
            (layout, button, ornament)
        })
        .collect();
    layout_menu_ui.separator();
    let layout_tour = layout_tour_window::LayoutTourWindow::new(app.upcast_ref());
    let (take_tour, _) = layout_menu_ui.item(None, layout_mode::TOUR_TITLE);
    take_tour.connect_clicked({
        let (popover, layout_tour) = (popover.clone(), layout_tour.clone());
        move |_| {
            popover.popdown();
            layout_tour.start(layout_mode::Layout::Scrolling);
        }
    });
    let (take_mosaic_tour, _) = layout_menu_ui.item(None, layout_mode::MOSAIC_TOUR_TITLE);
    take_mosaic_tour.connect_clicked({
        let (popover, layout_tour) = (popover.clone(), layout_tour.clone());
        move |_| {
            popover.popdown();
            layout_tour.start(layout_mode::Layout::Mosaic);
        }
    });
    let (layout_settings, _) = layout_menu_ui.item(None, layout_mode::SETTINGS_TITLE);
    layout_settings.connect_clicked(|_| {
        extensions::open_builtin_settings(layout_mode::SETTINGS_PAGE);
    });
    let layout_tile = qs_menu_tile(
        layout_mode::Layout::Windowed.icon(),
        layout_mode::TITLE,
        None,
        &layout_menu_ui,
    );
    // GNOME 51's Keyboard toggle (status/backlight.js): its menu sets no
    // header and holds only the brightness slider or the level buttons.
    let kbd_menu_ui = QsMenu::new(kbd_backlight::ICON, kbd_backlight::TITLE);
    if let Some(header) = kbd_menu_ui.header_icon.parent() {
        header.set_visible(false);
    }
    let kbd_tile = qs_menu_tile(
        kbd_backlight::ICON,
        kbd_backlight::TITLE,
        None,
        &kbd_menu_ui,
    );
    // `menuButtonAccessibleName`: the arrow is the outer box's last child.
    if let Some(arrow) = kbd_tile.outer.last_child() {
        arrow.update_property(&[gtk::accessible::Property::Label(
            kbd_backlight::MENU_BUTTON_NAME,
        )]);
    }
    let keyboard = kbd_backlight::KeyboardBacklight::new(kbd_tile.clone(), &kbd_menu_ui.section);
    // GNOME 51's Airplane Mode toggle (status/rfkill.js) and its panel
    // indicator.
    let airplane_tile = qs_tile(rfkill::ICON, rfkill::TITLE, None);
    let airplane = rfkill::Airplane::new(airplane_tile.clone(), icons.airplane);
    // Caffeine, built in for Dakota's default extension (caffeine.rs).
    let caffeine_menu_ui = QsMenu::new(caffeine::ICON_ON, caffeine::MENU_TITLE);
    let caffeine_tile = qs_menu_tile(caffeine::ICON_OFF, caffeine::TITLE, None, &caffeine_menu_ui);
    let caffeine = caffeine::Caffeine::new(
        caffeine_tile.clone(),
        icons.caffeine,
        caffeine_menu_ui.section.clone(),
    );
    // Cloud Drives follows the cloud drive service, and stays hidden
    // without one (cloud_drives.rs).
    let cloud_menu_ui = QsMenu::new(cloud_drives::ICON, cloud_drives::TITLE);
    let cloud_tile = qs_menu_tile(
        cloud_drives::ICON,
        cloud_drives::TITLE,
        None,
        &cloud_menu_ui,
    );
    let cloud_drives = {
        let popover = popover.clone();
        cloud_drives::CloudDrives::new(
            app.upcast_ref(),
            cloud_tile.clone(),
            &cloud_menu_ui.section,
            notify.clone(),
            move || popover.popdown(),
        )
    };
    {
        let cloud_drives = cloud_drives.clone();
        cloud_menu_ui.revealer.connect_visible_notify(move |r| {
            if r.is_visible() {
                cloud_drives.read_folders();
            }
        });
    }
    // Location services: the GeoClue2 agent behind the panel's in-use
    // indicator. GNOME puts the master switch in Settings, not quick
    // settings, so there is no tile: Settings (and the proof) writes
    // the switch, the agent honors it. First-use consent is the
    // overlay dialog (unknown apps prompt, the answer is saved).
    let location_agent = LocationAgent::new();
    let location_icon = icons.location;
    location_agent.set_indicator(move |icon| {
        location_icon.set_visible(icon.is_some());
        if icon.is_some() {
            location_icon.set_icon_name(icon);
        }
    });
    {
        let prompt = location::LocationPrompt::new(app.upcast_ref());
        let agent = Rc::downgrade(&location_agent);
        location_agent.on_question(move |question| {
            let agent = agent.clone();
            let request = question.request;
            let respond = move |level| {
                let choice = if level == ACC_NONE {
                    Choice::Deny
                } else {
                    Choice::Allow
                };
                if let Some(agent) = agent.upgrade() {
                    agent.answer(request, choice);
                }
            };
            prompt.show(question.app_id, question.level, Rc::new(respond));
        });
    }
    grid.add("wifi", "Connectivity", "Wi-Fi", &wifi, Some(&wifi_menu_ui));
    grid.add(
        "wired",
        "Connectivity",
        "Wired",
        &wired,
        Some(&wired_menu_ui),
    );
    grid.add(
        "bluetooth",
        "Connectivity",
        "Bluetooth",
        &bluetooth,
        Some(&bt_menu_ui),
    );
    grid.add(
        "printers",
        "Device",
        "Printers",
        &printers_tile,
        Some(&printers_menu_ui),
    );
    grid.add(
        "mobile-network",
        "Connectivity",
        "Mobile Network",
        &wwan,
        Some(&wwan_menu_ui),
    );
    grid.add(
        "power-mode",
        "Device",
        "Power Mode",
        &power_mode,
        Some(&power_menu_ui),
    );
    grid.add(
        "night-light",
        "Personalization",
        "Night Light",
        &night,
        None,
    );
    grid.add("dark-style", "Personalization", "Dark Style", &dark, None);
    grid.add(
        "do-not-disturb",
        "Privacy",
        "Do Not Disturb",
        &dnd_tile,
        None,
    );
    // Keyboard, then Airplane Mode, as panel.js adds `_backlight` and
    // `_rfkill` after Do Not Disturb.
    grid.add(
        "keyboard-backlight",
        "Device",
        kbd_backlight::TITLE,
        &kbd_tile,
        Some(&kbd_menu_ui),
    );
    grid.add(
        "airplane-mode",
        "Connectivity",
        "Airplane Mode",
        &airplane_tile,
        None,
    );
    // GNOME 51 panel.js adds `_autoRotate` after `_rfkill`.
    grid.add("auto-rotate", "Device", "Auto Rotate", &auto_rotate, None);
    // Tuna's own toggle after GNOME's. The id is the one the Scrolling
    // toggle before it had: users' stored order and hidden set name it.
    grid.add(
        "scrolling",
        "Device",
        layout_mode::TITLE,
        &layout_tile,
        Some(&layout_menu_ui),
    );
    grid.add(
        "caffeine",
        "Device",
        caffeine::TITLE,
        &caffeine_tile,
        Some(&caffeine_menu_ui),
    );
    grid.add(
        "cloud-drives",
        "Connectivity",
        cloud_drives::TITLE,
        &cloud_tile,
        Some(&cloud_menu_ui),
    );
    // The update indicator's tile: present only while updates wait, and
    // pressing it opens the store (updates.rs).
    let updates_tile = qs_tile(updates::ICON, updates::TITLE, None);
    updates_tile.present(false);
    grid.add("updates", "Device", updates::TITLE, &updates_tile, None);
    let updates = {
        let popover = popover.clone();
        updates::Updates::start(
            icons.updates,
            updates_tile,
            Rc::new(move || popover.popdown()),
        )
    };
    // Extension toggles follow the built-in ones, as GNOME's
    // `addExternalIndicator` items do.
    {
        let (add, remove) = (grid.clone(), grid.clone());
        extension_host.attach_quick_settings(extensions::QsHooks {
            add: Rc::new(move |id, title, tile, menu| {
                add.add(id, "Personalization", title, tile, menu)
            }),
            remove: Rc::new(move |outer| remove.remove(outer)),
        });
    }
    // While a menu is open GNOME dims everything else in the panel
    // (brightness -0.4): `QsGrid` dims for its toggles' menus and the
    // panel's others (`add_panel_menu`). Selecting an item closes
    // the panel, as PopupMenu activation does.
    for (_, button, _) in &power_items {
        let popover = popover.clone();
        button.connect_clicked(move |_| popover.popdown());
    }
    {
        let popover = popover.clone();
        power_settings.connect_clicked(move |_| popover.popdown());
    }
    // The sound output menu hangs off the volume slider, not the grid,
    // and resets on close the same way.
    {
        let menu = sound_menu_ui.revealer.clone();
        popover.connect_closed(move |_| menu.set_visible(false));
    }
    {
        let menu = input_menu_ui.revealer.clone();
        popover.connect_closed(move |_| menu.set_visible(false));
    }
    for settings in [
        &all_networks,
        &wired_settings,
        &bt_settings,
        &wwan_settings,
        &sound_settings,
        &layout_settings,
    ] {
        let popover = popover.clone();
        settings.connect_clicked(move |_| popover.popdown());
    }
    let dnd = dnd_tile.button.clone();

    // GNOME 51 darkMode.js / nightLight.js: the tiles follow their keys
    // whoever changes them (Settings, gsettings), not only the tile.
    if let Some(iface) = settings(INTERFACE_SCHEMA) {
        dark.button
            .set_active(logic::is_dark(&iface.string("color-scheme")));
        {
            let button = dark.button.clone();
            iface.connect_changed(Some("color-scheme"), move |s, key| {
                button.set_active(logic::is_dark(&s.string(key)));
            });
        }
        dark.button.connect_toggled(move |t| {
            if logic::is_dark(&iface.string("color-scheme")) != t.is_active() {
                let _ = iface.set_string("color-scheme", logic::color_scheme_for(t.is_active()));
            }
        });
    }
    let layout = layout_mode::settings();
    strip_position::wire(
        &icons.strip_position,
        settings(STRIP_SCHEMA).as_ref(),
        layout.as_ref(),
    );
    strip_focus_mode::wire(
        &icons.strip_focus_mode,
        settings(STRIP_SCHEMA).as_ref(),
        layout.as_ref(),
    );
    layout_mode::wire(
        &layout_tile,
        &layout_menu_ui.header_icon,
        layout_items,
        layout.as_ref(),
    );
    match settings(COLOR_SCHEMA) {
        Some(color) => {
            night
                .button
                .set_active(color.boolean("night-light-enabled"));
            {
                let button = night.button.clone();
                color.connect_changed(Some("night-light-enabled"), move |s, key| {
                    button.set_active(s.boolean(key));
                });
            }
            night.button.connect_toggled(move |t| {
                if color.boolean("night-light-enabled") != t.is_active() {
                    let _ = color.set_boolean("night-light-enabled", t.is_active());
                }
            });
        }
        None => night.present(false),
    }
    // GNOME 51 autoRotate.js + systemActions.js: shown only while Mutter's
    // DisplayConfig manages the panel orientation; checked is the inverse
    // of the touchscreen orientation-lock key, icon follows the lock.
    auto_rotate.present(false);
    if let Some(touch) = settings(TOUCHSCREEN_SCHEMA) {
        let sync = {
            let tile = auto_rotate.clone();
            move |locked: bool| {
                tile.icon.set_icon_name(Some(if locked {
                    "rotation-locked-symbolic"
                } else {
                    "rotation-allowed-symbolic"
                }));
                if tile.button.is_active() == locked {
                    tile.button.set_active(!locked);
                }
            }
        };
        sync(touch.boolean("orientation-lock"));
        touch.connect_changed(Some("orientation-lock"), move |s, key| sync(s.boolean(key)));
        let managed = Rc::new(Cell::new(false));
        {
            let (touch, managed) = (touch.clone(), managed.clone());
            auto_rotate.button.connect_toggled(move |t| {
                // activateLockOrientation throws while unmanaged: no write.
                let locked = !t.is_active();
                if managed.get() && touch.boolean("orientation-lock") != locked {
                    let _ = touch.set_boolean("orientation-lock", locked);
                }
            });
        }
        let tile = auto_rotate.clone();
        // Asynchronous, never auto-started: DisplayConfig may appear after
        // the shell; the proxy follows its name owner.
        gio::DBusProxy::for_bus(
            gio::BusType::Session,
            gio::DBusProxyFlags::DO_NOT_AUTO_START,
            None,
            "org.gnome.Mutter.DisplayConfig",
            "/org/gnome/Mutter/DisplayConfig",
            "org.gnome.Mutter.DisplayConfig",
            gio::Cancellable::NONE,
            move |proxy| {
                let Ok(proxy) = proxy else { return };
                let update = Rc::new(move |proxy: &gio::DBusProxy| {
                    let on = proxy.name_owner().is_some()
                        && proxy
                            .cached_property("PanelOrientationManaged")
                            .and_then(|v| v.get::<bool>())
                            .unwrap_or(false);
                    managed.set(on);
                    tile.present(on);
                });
                update(&proxy);
                {
                    let update = update.clone();
                    proxy.connect_local("g-properties-changed", false, move |args| {
                        if let Ok(proxy) = args[0].get::<gio::DBusProxy>() {
                            update(&proxy);
                        }
                        None
                    });
                }
                proxy.connect_notify_local(Some("g-name-owner"), move |proxy, _| update(proxy));
                // The handlers live as long as the proxy; keep it for the session.
                std::mem::forget(proxy);
            },
        );
    }
    services::attach(&Rc::new(services::Widgets {
        wifi,
        wifi_menu,
        wired_menu,
        bt_menu,
        wired,
        bluetooth,
        wwan,
        wwan_menu,
        location_agent,
        power_mode,
        power_saver: power_saver.clone(),
        power_header: power_menu_ui.header_icon.clone(),
        power_items,
        panel_mic: icons.mic,
        panel_camera: icons.camera,
        mic,
        mic_mute,
        mic_row: mic_row.clone(),
        panel_network: icons.network,
        panel_volume: icons.volume,
        panel_power_profile: icons.power_profile,
        panel_battery: icons.battery,
        battery_icon: icons.battery_icon,
        battery_gauge: icons.battery_gauge,
        power_item_gauge,
        battery_percentage: icons.battery_percentage,
        panel_shutdown: icons.shutdown,
        power_item,
        power_item_icon,
        power_item_label,
        volume: slider,
        mute,
        brightness_row: brightness_row.clone(),
        sound_list,
        sound_arrow,
        input_list,
        input_arrow,
        brightness,
        brightness_controller: brightness_controller.clone(),
    }));
    keyboard.attach();
    airplane.attach();
    cloud_drives.attach();
    // The toggle and its settings live for the session.
    std::mem::forget(caffeine);
    std::mem::forget(updates);
    // Do Not Disturb drives the shell's notification store (banners
    // held back) and mirrors GNOME's show-banners key.
    let notes_settings = settings(NOTIFICATIONS_SCHEMA).filter(|notes| {
        notes
            .settings_schema()
            .is_some_and(|schema| schema.has_key("show-banners"))
    });
    if let Some(notes) = notes_settings.as_ref() {
        notify.set_dnd(!notes.boolean("show-banners"));
        let notify = notify.clone();
        notes.connect_changed(Some("show-banners"), move |notes, _| {
            notify.set_dnd(!notes.boolean("show-banners"));
        });
    }
    dnd.set_active(notify.dnd());
    {
        let notify = notify.clone();
        dnd.connect_toggled(move |t| {
            notify.set_dnd(t.is_active());
            // This closure retains Settings and its external-change subscription.
            // Write only a user-originated change. An external show-banners
            // flip reaches this toggle through the DND listener below; echoing
            // it back makes the keyfile backend rewrite its whole cached file
            // and can revert other keys written meanwhile (lost break enable).
            if let Some(notes) = notes_settings.as_ref() {
                let banners = !t.is_active();
                if notes.boolean("show-banners") != banners {
                    let _ = notes.set_boolean("show-banners", banners);
                }
            }
        });
    }
    {
        // Keep the tile, and the panel's DND icon, in step when DND
        // changes elsewhere (GNOME's show-banners key).
        let (dnd, dnd_icon) = (dnd.clone(), icons.dnd.clone());
        dnd_icon.set_visible(notify.dnd());
        notify.connect_dnd(move |on| {
            if dnd.is_active() != on {
                dnd.set_active(on);
            }
            dnd_icon.set_visible(on);
        });
    }

    col.append(&top);
    col.append(&power_menu);
    col.append(&volume_row);
    col.append(&sound_menu_ui.revealer);
    col.append(&mic_row);
    col.append(&input_menu_ui.revealer);
    col.append(&brightness_row);
    col.append(&brightness_menu_ui.revealer);
    col.append(&grid.grid);
    col.append(&grid.editor);
    for menu in [
        &power_menu,
        &sound_menu_ui.revealer,
        &input_menu_ui.revealer,
        &brightness_menu_ui.revealer,
    ] {
        grid.add_panel_menu(menu);
    }
    // Everything but an open toggle menu dims with the panel.
    // The toggles dim with the grid that holds them (`QsGrid::add`).
    for widget in [
        top.upcast_ref::<gtk::Widget>(),
        volume_row.upcast_ref(),
        mic_row.upcast_ref(),
        brightness_row.upcast_ref(),
        grid.editor.upcast_ref(),
    ] {
        widget.add_css_class(QS_DIMMABLE);
    }
    // Service-backed tiles may add rows while an inline submenu is open.
    // Keep the popup on its monitor instead of letting GTK dismiss an
    // oversized popup; keyboard focus and scrolling still reach every row.
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .propagate_natural_height(true)
        .max_content_height(600)
        .child(&col)
        .build();
    {
        let scroll = scroll.clone();
        popover.connect_show(move |popup| {
            let parent = popup.parent();
            let surface = parent
                .as_ref()
                .and_then(|widget| widget.native())
                .and_then(|native| native.surface());
            if let Some(monitor) = surface.as_ref().and_then(|surface| {
                gtk::prelude::WidgetExt::display(popup).monitor_at_surface(surface)
            }) {
                // Reserve the panel and the popup's padding, border and gap.
                let panel_height = parent
                    .as_ref()
                    .map_or(tuna_shell_control::PANEL_HEIGHT as i32, |widget| {
                        widget.height()
                    });
                scroll.set_max_content_height(
                    (monitor.geometry().height() - panel_height - 64).max(1),
                );
            }
            scroll.vadjustment().set_value(0.0);
        });
    }
    popover.set_child(Some(&scroll));
    (popover, power_saver, layout_tour)
}

/// Open a GNOME Settings panel, as the quick-settings menus' "… Settings"
/// rows do in GNOME 51.
fn open_settings_panel(panel: &str) {
    if let Err(e) = tuna_shell_host::apps::application_command("gnome-control-center")
        .arg(panel)
        .spawn()
    {
        eprintln!("tuna-shell-gtk: could not open {panel} settings: {e}");
    }
}

/// Save a screenshot of the screen (or the focused window) through
/// org.gnome.Shell.Screenshot and say so in a notification, as GNOME's
/// screenshot button and keys do. Waits a moment so a closing menu is
/// not in the shot.
///
/// Administrative lockdown (#357): while `disable-save-to-disk` denies,
/// the shot goes to the clipboard only, as GNOME 51's
/// `screenshot.js` `_storeScreenshot` does — captured into a private
/// runtime file that is read back and removed at once, never into
/// Pictures.
///
/// `done` is told the saved file. It is told of none, or dropped, when
/// there is none.
fn take_screenshot(window: bool, notify: Rc<notify::NotifyUi>, done: screenshot_request::Done) {
    glib::timeout_add_local_once(Duration::from_millis(400), move || {
        let to_disk = lockdown::read().entry_visibility().save_to_disk;
        let scratch = (!to_disk).then(|| glib::user_runtime_dir().join("tuna-screenshot-clip.png"));
        let target = scratch
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        gio::bus_get(
            gio::BusType::Session,
            None::<&gio::Cancellable>,
            move |conn| {
                let Ok(conn) = conn else {
                    return;
                };
                let (method, args) = if window {
                    (
                        "ScreenshotWindow",
                        (true, false, true, target.as_str()).to_variant(),
                    )
                } else {
                    ("Screenshot", (false, true, target.as_str()).to_variant())
                };
                conn.call(
                    Some("org.gnome.Shell.Screenshot"),
                    "/org/gnome/Shell/Screenshot",
                    "org.gnome.Shell.Screenshot",
                    method,
                    Some(&args),
                    glib::VariantTy::new("(bs)").ok(),
                    gio::DBusCallFlags::NONE,
                    10_000,
                    None::<&gio::Cancellable>,
                    move |reply| match reply {
                        Ok(reply) => {
                            if let Some(scratch) = scratch {
                                let texture = gtk::gdk::Texture::from_filename(&scratch).ok();
                                let _ = std::fs::remove_file(&scratch);
                                let (Some(texture), Some(display)) =
                                    (texture, gtk::gdk::Display::default())
                                else {
                                    eprintln!("tuna-shell-gtk: screenshot failed");
                                    return;
                                };
                                display.clipboard().set_texture(&texture);
                                eprintln!(
                                    "tuna-shell-gtk: screenshot kept on the clipboard (disable-save-to-disk)"
                                );
                                notify.post(
                                    "Screenshot",
                                    "screenshot-recorded-symbolic",
                                    "Screenshot captured",
                                    "You can paste the image from the clipboard.",
                                );
                                return;
                            }
                            let Some(file) = screenshot_request::saved_file(&reply) else {
                                eprintln!("tuna-shell-gtk: screenshot failed");
                                return;
                            };
                            let name = file
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            // Gradia's hand-off when it is installed.
                            gradia::post_saved(
                                &notify,
                                "Screenshot captured",
                                &name,
                                Some(&file),
                            );
                            done(Some(file));
                        }
                        Err(e) => eprintln!("tuna-shell-gtk: screenshot failed: {e}"),
                    },
                );
            },
        );
    });
}

/// org.gnome.mutter `auto-maximize` and `overlay-key` (mutter 51
/// prefs.c:380,423; #1190, #1191) into `out`. A schema without a key
/// leaves `out`'s value, GNOME 51's default.
fn read_auto_maximize_and_overlay_key(
    mutter: &gio::Settings,
    out: &mut tuna_shell_control::InputSettings,
) {
    let Some(schema) = mutter.settings_schema() else {
        return;
    };
    if schema.has_key("auto-maximize") {
        out.auto_maximize = mutter.boolean("auto-maximize");
    }
    if schema.has_key("overlay-key") {
        out.overlay_key = mutter.string("overlay-key").to_string();
    }
}

fn build(app: &adw::Application) {
    accessibility::start_focus_policy();
    magnifier_sync::start_sync();
    // Ahead of GNOME (#1727): store the factor scroll zoom asks for.
    magnifier_sync::start_zoom_requests();
    let provider = gtk::CssProvider::new();
    // Shell CSS starts from the user's interface font, as St's theme
    // context does, and sizes text in GNOME 51's em of it (fonts.rs).
    let apply_font = {
        let provider = provider.clone();
        move |iface: Option<&gio::Settings>| {
            let name = iface
                .filter(|i| i.settings_schema().is_some_and(|s| s.has_key("font-name")))
                .map(|i| i.string("font-name").to_string())
                .unwrap_or_else(|| fonts::DEFAULT_FONT.into());
            provider.load_from_string(&fonts::shell_css(&name));
        }
    };
    let iface = settings(INTERFACE_SCHEMA);
    apply_font(iface.as_ref());
    if let Some(iface) = iface {
        iface.connect_changed(Some("font-name"), move |i, _| apply_font(Some(i)));
        // Keep the live subscription for the shell process lifetime.
        std::mem::forget(iface);
    }
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        high_contrast::install(&display, settings(A11Y_INTERFACE_SCHEMA));
        status_shapes::install(settings(A11Y_INTERFACE_SCHEMA));
        // GNOME Shell's bundled icons (dark-mode, screenshooter...).
        register_resource(bundled_resource!("icons.gresource")).ok();
        gtk::IconTheme::for_display(&display).add_resource_path("/org/tuna/Shell/icons");
    }
    // GNOME Shell's on-screen keyboard layouts and emoji list.
    tuna_osk::register_layouts();
    // GNOME's icon theme key, applied the way gnome-settings-daemon's
    // xsettings plugin applies it to GTK.
    if let (Some(gtk_settings), Some(iface)) =
        (gtk::Settings::default(), settings(INTERFACE_SCHEMA))
    {
        gtk_settings.set_gtk_icon_theme_name(Some(&iface.string("icon-theme")));
        iface.connect_changed(Some("icon-theme"), move |i, _| {
            gtk_settings.set_gtk_icon_theme_name(Some(&i.string("icon-theme")));
        });
        // Keep the live subscription for the shell process lifetime.
        std::mem::forget(iface);
    }
    // Text renders as Clutter renders GNOME Shell's: the font hinting,
    // antialiasing and subpixel-order keys (mutter 51
    // clutter/clutter/clutter-settings.c
    // `clutter_settings_update_font_options`) with hinted metrics and
    // rounded glyph positions (clutter-backend.c sets
    // CAIRO_HINT_METRICS_ON; Pango rounds positions by default). GTK
    // only reads its xft settings under the "manual" font rendering;
    // its automatic mode (the default since 4.16) draws unhinted
    // metrics in grayscale whatever the keys say, which made shell text
    // narrower and lighter than GNOME's (#1481). The text scaling
    // factor is Mutter's font dpi, 96 x the factor, which CSS points
    // and the em sizes built on them resolve at.
    if let Some(gtk_settings) = gtk::Settings::default() {
        let apply = {
            let gtk_settings = gtk_settings.clone();
            move |iface: Option<&gio::Settings>| {
                // Re-asserted on every font key: GDK's Wayland settings
                // also map org.gnome.desktop.interface font-rendering,
                // which is for apps; GNOME Shell never reads it.
                if let Some(rendering) = gtk_settings
                    .find_property("gtk-font-rendering")
                    .and_then(|p| glib::EnumClass::with_type(p.value_type()))
                    .and_then(|class| class.to_value_by_nick("manual"))
                {
                    gtk_settings.set_property_from_value("gtk-font-rendering", &rendering);
                }
                if gtk_settings
                    .find_property("gtk-hint-font-metrics")
                    .is_some()
                {
                    gtk_settings.set_property("gtk-hint-font-metrics", true);
                }
                let key = |name: &str, default: &str| {
                    iface
                        .filter(|i| i.settings_schema().is_some_and(|s| s.has_key(name)))
                        .map(|i| i.string(name).to_string())
                        .unwrap_or_else(|| default.to_owned())
                };
                let (hint, style, aa, rgba) = logic::font_rendering(
                    &key("font-hinting", "slight"),
                    &key("font-antialiasing", "grayscale"),
                    &key("font-rgba-order", "rgb"),
                );
                gtk_settings.set_property("gtk-xft-hinting", hint);
                gtk_settings.set_property("gtk-xft-hintstyle", style);
                gtk_settings.set_property("gtk-xft-antialias", aa);
                gtk_settings.set_property("gtk-xft-rgba", rgba);
                let scale = iface
                    .filter(|i| {
                        i.settings_schema()
                            .is_some_and(|s| s.has_key("text-scaling-factor"))
                    })
                    .map(|i| i.double("text-scaling-factor"))
                    .unwrap_or(1.0);
                let dpi = fonts::xft_dpi(scale);
                if gtk_settings.gtk_xft_dpi() != dpi {
                    gtk_settings.set_gtk_xft_dpi(dpi);
                }
            }
        };
        let iface = settings(INTERFACE_SCHEMA);
        apply(iface.as_ref());
        if let Some(iface) = iface {
            iface.connect_changed(None, move |i, key| {
                if key.starts_with("font-") || key == "text-scaling-factor" {
                    apply(Some(i));
                }
            });
            // GSettings backend watches do not retain the settings object.
            std::mem::forget(iface);
        }
    }
    // GNOME Shell's carets never blink: StEntry shows ClutterText's
    // cursor on key focus in and hides it on focus out (st-entry.c:551,
    // :559, hidden until focus :1086), and ClutterText
    // (clutter/pango/clutter-text.c) has only a static cursor-visible
    // flag; neither reads the desktop's cursor-blink keys, which are for
    // applications. GTK's blink fades the caret on every frame until its
    // timeout, so a focused shell entry (overview search, lock password,
    // run dialog) would redraw and commit at the display rate (#503).
    // The setting is this process's: launched apps keep their own.
    if let Some(gtk_settings) = gtk::Settings::default() {
        gtk_settings.set_gtk_cursor_blink(false);
    }
    // The shell chrome is always dark, as in GNOME.
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);

    let panel_window_widget = panel_fade::PanelWindow::new(app);
    let window: gtk::ApplicationWindow = panel_window_widget.clone().upcast();
    window.add_css_class("tuna-panel");
    window.set_title(Some("Top Bar"));
    window.init_layer_shell();
    window.set_layer(Layer::Top);
    window.set_namespace(Some(tuna_shell_control::GTK_PANEL_NAMESPACE));
    window.set_anchor(Edge::Top, true);
    window.set_anchor(Edge::Left, true);
    window.set_anchor(Edge::Right, true);
    window.auto_exclusive_zone_enable();
    window.set_keyboard_mode(KeyboardMode::OnDemand);
    // A stale AT-SPI child index must resolve to a mapped window (#1077).
    accessibility::keep_last_toplevel(&window);

    let pills = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    pills.set_valign(gtk::Align::Center);
    pills.add_css_class("ws-pills");
    let shell = Rc::new(RefCell::new(Shell {
        control: attach_control(),
        switch_wait: Rc::default(),
        pills: ws_dots::Indicator::new(pills.clone()),
        pill_state: Vec::new(),
    }));
    render_pills(&mut shell.borrow_mut());
    orca::start(shell.clone());
    // The compositor knows the shell on the session bus only by the unique
    // name of GIO's shared session connection (the one every shell D-Bus
    // call and the org.gnome.Shell name use), declared over the pinned
    // control socket and again after every redial (ADR 0010).
    {
        let shell = shell.clone();
        gio::bus_get(
            gio::BusType::Session,
            None::<&gio::Cancellable>,
            move |conn| {
                let Some(name) = conn.ok().and_then(|conn| conn.unique_name()) else {
                    eprintln!("tuna-shell-gtk: no session bus name to declare");
                    return;
                };
                if let Some(control) = shell.borrow_mut().control.as_mut() {
                    if let Err(e) = control.declare_bus_name(name.to_string()) {
                        eprintln!("tuna-shell-gtk: declaring the session bus name failed: {e}");
                    }
                }
            },
        );
    }

    // The compositor toggles the overview on presses over the
    // Activities control (ACTIVITIES_WIDTH_PX); sending a toggle here
    // as well would cancel it out.
    // GNOME's ActivitiesButton: role toggle button, named Activities.
    let activities = gtk::Button::builder()
        .child(&pills)
        .accessible_role(gtk::AccessibleRole::ToggleButton)
        .build();
    activities.add_css_class("panel-button");
    activities.update_property(&[gtk::accessible::Property::Label("Activities")]);
    activities.update_state(&[gtk::accessible::State::Pressed(
        gtk::AccessibleTristate::False,
    )]);

    let notify = notify::NotifyUi::new(app.upcast_ref());
    let clock_label = gtk::Label::new(None);
    // Installed apps, kept current: the date menu's Clocks and Weather
    // cards, the overview and the switcher all follow them.
    let apps = live_apps::LiveApps::new();
    let (cal_popover, calendar_ui) = calendar_popover(notify.pane(), &apps);
    // GNOME's calendar events through its calendar server.
    calendar_ui.set_event_source(events::EventSource::new());
    let clock = panel_menu_button(&clock_label, "Date and Time", &cal_popover);
    {
        let notify = notify.clone();
        cal_popover.connect_visible_notify(move |p| notify.set_banner_blocked(p.is_visible()));
    }
    clock.add_css_class("clock-display");

    // Out-of-process extensions (docs/extensions.md): their toggles go
    // into the grid, their panel indicators left of the tray, and their
    // Quick Settings indicators among the system indicators below.
    let extension_host = extensions::Host::new(notify.clone());

    // System indicators in GNOME's order (panel.js `_indicators`): each
    // shows only while it means something; the power icon always does.
    let indicators = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    indicators.add_css_class("panel-status-indicators-box");
    let status_icon = |icon: &str, visible: bool| {
        let image = gtk::Image::from_icon_name(icon);
        image.add_css_class("system-status-icon");
        image.set_visible(visible);
        indicators.append(&image);
        image
    };
    // Privacy indicators lead: GNOME's remote access applet (an active
    // screen recording other than ours), then the microphone in use
    // (orange unless muted).
    let remote_access = {
        let shell = shell.clone();
        Rc::new(remote_access::RemoteAccessUi::new(Rc::new(
            move |kind, id| {
                if let Some(control) = shell.borrow_mut().control.as_mut() {
                    let _ = control.stop_remote_access(kind, id);
                }
            },
        )))
    };
    indicators.append(&remote_access.recording);
    let panel_mic = status_icon("microphone-sensitivity-medium-symbolic", false);
    panel_mic.update_property(&[gtk::accessible::Property::Label("Microphone in use")]);
    // GNOME 51 status/camera.js: shown while an app holds a camera.
    let panel_camera = status_icon("camera-web-symbolic", false);
    panel_camera.update_property(&[gtk::accessible::Property::Label("Camera in use")]);
    panel_camera.add_css_class("privacy-indicator");
    let panel_network = status_icon("network-wired-symbolic", false);
    let panel_location = status_icon("location-services-active-symbolic", false);
    panel_location.update_property(&[gtk::accessible::Property::Label("Location in use")]);
    // Extensions' system indicators (tailscale-gnome-qs's): GNOME's
    // `addExternalIndicator` puts them after the privacy indicators,
    // before brightness, which shows no icon here.
    indicators.append(&extension_host.system_indicators());
    // GNOME's Thunderbolt indicator: shown while boltd probes.
    let panel_thunderbolt = status_icon(thunderbolt::ICON, false);
    let panel_dnd = status_icon("notifications-disabled-symbolic", false);
    // GNOME 51 rfkill.js `Indicator`: shown while Airplane Mode is on.
    let panel_airplane = status_icon(rfkill::ICON, false);
    panel_airplane.update_property(&[gtk::accessible::Property::Label(rfkill::TITLE)]);
    let panel_caffeine = status_icon(caffeine::ICON_ON, false);
    // Tuna's scroll-mode open-window-position indicator (#2008).
    let panel_strip_position = status_icon(strip_position::icon("right"), false);
    // Tuna's scroll-mode focused-column indicator (#2009).
    let panel_strip_focus_mode = status_icon(strip_focus_mode::icon("never"), false);
    // Tuna's update indicator (#1713): shown while updates wait.
    let panel_updates = status_icon(updates::ICON, false);
    let panel_volume = status_icon("audio-volume-high-symbolic", false);
    let panel_power_profile = status_icon("power-profile-balanced-symbolic", false);
    let panel_battery = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    let battery_icon = gtk::Image::from_icon_name("battery-level-100-symbolic");
    battery_icon.add_css_class("system-status-icon");
    let battery_percentage = gtk::Label::new(None);
    panel_battery.append(&battery_icon);
    panel_battery.append(&battery_percentage);
    let battery_gauge = battery_gauge::Gauge::beside(&panel_battery, &battery_icon);
    panel_battery.set_visible(false);
    indicators.append(&panel_battery);
    // GNOME's system indicator: the battery, or this without one.
    let panel_shutdown = status_icon("system-shutdown-symbolic", true);
    let power_ui = {
        let shell = shell.clone();
        power::PowerUi::new(
            app.upcast_ref(),
            Rc::new(move || {
                // Administrative lockdown (#357): a disabled lock
                // screen suspends unlocked, as in a GNOME kiosk.
                if !lockdown::read().entry_visibility().lock_screen {
                    return;
                }
                if let Some(control) = shell.borrow_mut().control.as_mut() {
                    let _ = control.lock();
                }
            }),
        )
    };
    // Apps' mount prompts (gvfs) come to the shell's dialogs.
    mount_handler::start(app.upcast_ref());
    // gsd-media-keys asks which device an ambiguous jack plug is.
    audio_selection::start(app.upcast_ref(), {
        let shell = shell.clone();
        Rc::new(move || {
            if let Some(control) = shell.borrow_mut().control.as_mut() {
                if control.model().is_overview_open() {
                    let _ = control.toggle_overview();
                }
            }
        })
    });
    // GNOME's lock screen on ext-session-lock (the compositor decides
    // when, draws the blurred background, and runs the authentication
    // conversations).
    let lock_ui = {
        let interface = settings(INTERFACE_SCHEMA);
        // GNOME's login-screen schema may be absent: fingerprint stays on,
        // as its default.
        let login_screen = settings("org.gnome.login-screen").filter(|s| {
            s.settings_schema()
                .is_some_and(|schema| schema.has_key("enable-fingerprint-authentication"))
        });
        // The smart card is offered only where GDM's settings exist to
        // offer it (its default is on there, as GNOME's).
        let smartcard = settings("org.gnome.login-screen").filter(|s| {
            s.settings_schema()
                .is_some_and(|schema| schema.has_key("enable-smartcard-authentication"))
        });
        // Web login too, by GDM's switchable authentication.
        let switchable = settings("org.gnome.login-screen").filter(|s| {
            s.settings_schema()
                .is_some_and(|schema| schema.has_key("enable-switchable-authentication"))
        });
        let port = lock::AuthPort {
            unlock: {
                let shell = shell.clone();
                Rc::new(move |password| {
                    shell
                        .borrow_mut()
                        .control
                        .as_mut()
                        .and_then(|c| c.unlock(password).ok())
                })
            },
            begin: {
                let shell = shell.clone();
                Rc::new(move |service| {
                    shell
                        .borrow_mut()
                        .control
                        .as_mut()
                        .and_then(|c| c.begin_verification(service).ok())
                })
            },
            answer: {
                let shell = shell.clone();
                Rc::new(move |service, sequence, answer| {
                    shell
                        .borrow_mut()
                        .control
                        .as_mut()
                        .and_then(|c| c.answer_query(service, sequence, answer).ok())
                })
            },
            cancel: {
                let shell = shell.clone();
                Rc::new(move || {
                    shell
                        .borrow_mut()
                        .control
                        .as_mut()
                        .and_then(|c| c.cancel_verification().ok())
                })
            },
            fingerprint_enabled: Rc::new(move || {
                login_screen
                    .as_ref()
                    .is_none_or(|s| s.boolean("enable-fingerprint-authentication"))
            }),
            smartcard_enabled: Rc::new(move || {
                smartcard
                    .as_ref()
                    .is_some_and(|s| s.boolean("enable-smartcard-authentication"))
            }),
            restart_enabled: Rc::new(power::restart_enabled),
            web_login_enabled: Rc::new(move || {
                switchable
                    .as_ref()
                    .is_some_and(|s| s.boolean("enable-switchable-authentication"))
            }),
        };
        lock::LockUi::new(
            app.upcast_ref(),
            port,
            Box::new(move || {
                interface
                    .as_ref()
                    .map(|s| ClockFormat::from_setting(&s.string("clock-format")))
                    .unwrap_or(ClockFormat::TwentyFourHour)
            }),
        )
    };
    lock_ui.set_power_ui(power_ui.clone());
    // gsd-smartcard's tokens: a card that comes or goes restarts a
    // smart-card prompt (authServicesLegacy.js `_onSmartcardChanged`).
    {
        let lock_ui = Rc::downgrade(&lock_ui);
        glib::spawn_future_local(async move {
            let Ok(session) = gio::bus_get_future(gio::BusType::Session).await else {
                return;
            };
            let watch = tuna_auth_prompt::smartcard::watch(&session, move |_, any| {
                if let Some(lock_ui) = lock_ui.upgrade() {
                    lock_ui.smartcard_changed(any);
                }
            });
            // As long as the shell runs.
            std::mem::forget(watch);
        });
    }
    // GNOME's lock screen lists unseen notifications by their policy
    // (unlockDialog.js NotificationsBox, #348), live while locked.
    {
        let notify = notify.clone();
        lock_ui.set_notifications(Rc::new(move || notify.lock_entries()));
    }
    {
        let lock_ui = Rc::downgrade(&lock_ui);
        notify.connect_lock_changed(move || {
            if let Some(lock_ui) = lock_ui.upgrade() {
                lock_ui.refresh_notifications();
            }
        });
    }
    // org.gtk.Notifications (notificationDaemon.js, #1531): a notification
    // without a default action opens its app (`source.open()`, which is
    // `Shell.App.activate()`), and every activation hides the overview and
    // closes the calendar.
    {
        let (shell, popover) = (shell.clone(), cal_popover.downgrade());
        notify.on_gtk_activated(Rc::new(move |app_id: &str, open_app: bool| {
            if open_app {
                if let Some(entry) = notify::desktop_app(app_id) {
                    activate_app(&shell, &entry);
                }
            }
            overview::OverviewActions::close_overview(&ShellActions(shell.clone()));
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
        }));
    }
    // GNOME 51's media players, one MediaMessage each (js/ui/mpris.js):
    // above the calendar's notifications (messageList.js
    // `MessageView._setupMpris`, #1037) and on the lock screen
    // (unlockDialog.js `_addPlayer`, #348), from one MPRIS client.
    {
        let mpris = mpris::Mpris::start();
        let (source, act) = (mpris.clone(), mpris.clone());
        lock_ui.set_media(
            Rc::new(move || source.lock_entries()),
            Rc::new(move |bus_name, action| act.act(bus_name, action)),
        );
        let (source, act, raiser) = (mpris.clone(), mpris.clone(), mpris.clone());
        let (shell, popover) = (shell.clone(), cal_popover.downgrade());
        notify.set_media(
            Rc::new(move || {
                source
                    .players()
                    .into_iter()
                    .map(|player| {
                        let visible = mpris::media_visible(&player.policy, false);
                        (player.entry, visible)
                    })
                    .collect::<Vec<_>>()
            }),
            Rc::new(move |bus_name: &str, action| act.act(bus_name, action)),
            Rc::new(move |bus_name: &str| {
                raiser.raise(bus_name, &|app| activate_app(&shell, app));
                // `Main.panel.closeCalendar()`.
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
            }),
        );
        let (lock_ui, notify) = (Rc::downgrade(&lock_ui), Rc::downgrade(&notify));
        mpris.connect_changed(move || {
            if let Some(lock_ui) = lock_ui.upgrade() {
                lock_ui.refresh_media();
            }
            if let Some(notify) = notify.upgrade() {
                notify.refresh_media();
            }
        });
    }
    // Proofs only: answers which value of a setting the shell has seen.
    settings_probe::start();
    let brightness_policy_settings =
        settings("org.gnome.settings-daemon.plugins.power").filter(|s| {
            s.settings_schema()
                .is_some_and(|schema| schema.has_key("idle-brightness"))
        });
    let brightness_controller = brightness_service::start(
        {
            let weak = Rc::downgrade(&shell);
            Rc::new(move || {
                weak.upgrade()
                    .and_then(|shell| {
                        let shell = shell.try_borrow().ok()?;
                        shell.control.as_ref().map(|c| c.native_outputs().to_vec())
                    })
                    .unwrap_or_default()
            })
        },
        brightness_policy_settings
            .as_ref()
            .map(|s| f64::from(s.int("idle-brightness")) / 100.0)
            .unwrap_or(0.3),
    );
    if let Some(settings) = brightness_policy_settings {
        brightness_controller.settings(settings);
    }
    // Tuna's opt-in lower floor (GNOME's by default).
    if let Some(settings) = settings("org.tuna.shell.brightness") {
        brightness_controller.floor_settings(settings);
    }
    {
        // Leave GNOME's floor behind for the greeter at a clean exit.
        let controller = Rc::downgrade(&brightness_controller);
        app.connect_shutdown(move |_| {
            if let Some(controller) = controller.upgrade() {
                controller.restore_gnome_floor_sync();
            }
        });
    }
    let (qs, power_saver, layout_tour) = quick_settings_popover(
        app,
        &shell,
        &notify,
        &power_ui,
        &brightness_controller,
        PanelIcons {
            mic: panel_mic,
            camera: panel_camera,
            network: panel_network,
            location: panel_location,
            dnd: panel_dnd,
            airplane: panel_airplane,
            caffeine: panel_caffeine,
            strip_position: panel_strip_position,
            strip_focus_mode: panel_strip_focus_mode,
            updates: panel_updates,
            volume: panel_volume,
            power_profile: panel_power_profile,
            battery: panel_battery,
            battery_icon,
            battery_gauge,
            battery_percentage,
            shutdown: panel_shutdown,
        },
        &extension_host,
    );
    connect_tour(&layout_tour, &shell);
    layout_tour.watch_closed(&qs, layout_tour::DesktopEvent::QuickSettingsClosed);
    layout_tour.watch_closed(&cal_popover, layout_tour::DesktopEvent::CalendarClosed);
    let system = panel_menu_button(&indicators, "System", &qs);

    // GNOME's screen recorder (org.gnome.Shell.Screencast) and its
    // indicator, first in the panel's right box as in panel.js.
    let recorder = {
        let notify = notify.clone();
        screencast::Recorder::new(Rc::new(move |summary: &str, body: &str| {
            notify.post("Screenshot", "screencast-recorded-symbolic", summary, body);
        }))
    };
    screencast::serve(recorder.clone());

    // Ctrl+Alt+Tab panel focus (P-A11Y-02): `held` while the bar
    // owns exclusive keyboard; `escape_guard` banks one credit per
    // Escape popdown so the matching `closed` signal keeps focus
    // whenever it lands (G-PANEL-FOCUS).
    let panel_held: Rc<Cell<bool>> = Rc::default();
    let panel_escape_guard: Rc<Cell<panel_focus::EscapeGuard>> = Rc::default();
    // GNOME's hover-click chooser (dwellClick.js), before the system
    // indicators.
    // The clipboard history (#1556): the compositor keeps it, the panel
    // shows it while org.tuna.shell.clipboard is on.
    let clipboard_settings = clipboard::settings();
    let clipboard_ui = {
        let shell = shell.clone();
        clipboard::Clipboard::new(Rc::new(move |action| {
            if let Some(control) = shell.borrow_mut().control.as_mut() {
                let _ = control.clipboard_history(action);
            }
        }))
    };
    clipboard_ui.set_enabled(clipboard::wire_settings(clipboard_settings.as_ref()).0);
    if let Some(interface) = settings(INTERFACE_SCHEMA) {
        clipboard_ui.set_clock(ClockFormat::from_setting(&interface.string("clock-format")));
    }
    let dwell_chooser = {
        let shell = shell.clone();
        pointer_a11y::DwellChooser::new(Rc::new(move |click| {
            if let Some(control) = shell.borrow_mut().control.as_mut() {
                let _ = control.set_dwell_click_type(click);
            }
        }))
    };
    // GNOME's three panel boxes (panel.js `_leftBox`, `_centerBox`,
    // `_rightBox`): extensions may add their menus into any of them
    // (`addToStatusArea`).
    let bar = gtk::CenterBox::new();
    let panel_left = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    panel_left.append(&activities);
    // Scroll mode's workspace name (#2006), beside the button so that
    // Activities keeps its name and its press area.
    let workspace_label = workspace_names::label();
    let workspace_swatch = workspace_names::Swatch::new();
    panel_left.append(workspace_swatch.widget());
    panel_left.append(&workspace_label);
    let workspace_names = workspace_names::WorkspaceNames::new(
        workspace_names::settings(),
        layout_mode::settings(),
        settings(STRIP_SCHEMA),
        move |text, color| {
            workspace_names::show(&workspace_label, text);
            workspace_swatch.set(color);
        },
    );
    workspace_names.set_active(active_workspace_position(&shell.borrow()));
    // A workspace switch runs this with `shell` borrowed.
    workspace_names.connect_directory(|directory| {
        tuna_shell_host::apps::set_launch_directory(directory.map(Into::into));
    });
    // Scroll mode's position bar (#2010).
    let strip_view_bar = strip_view::Bar::new();
    panel_left.append(strip_view_bar.widget());
    // The wheel over the top bar moves between scroll mode's columns, as in
    // PaperWM (#2010). It bubbles, so items with a scroll of their own (the
    // tray's) keep it.
    {
        let scroll = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE,
        );
        let (shell, strip_view_bar) = (shell.clone(), strip_view_bar.clone());
        scroll.connect_scroll(move |scroll, _, dy| {
            // Not a scroll in a menu, whose popover is a child of its button.
            let panel = scroll.widget().and_then(|bar| bar.native()?.surface());
            if scroll.current_event().and_then(|event| event.surface()) != panel {
                return glib::Propagation::Proceed;
            }
            let Some(step) = strip_view::wheel_step(dy, strip_view_bar.view()) else {
                return glib::Propagation::Proceed;
            };
            let mut shell = shell.borrow_mut();
            let sent = shell.control.as_mut().map(|c| c.focus_strip_column(step));
            match sent {
                Some(Ok(Some(_))) => glib::Propagation::Stop,
                // Not sent: no compositor, or one too old for the command.
                _ => glib::Propagation::Proceed,
            }
        });
        bar.add_controller(scroll);
        // Activities is left out, as in PaperWM. Not DISCRETE: part of a
        // detent must not reach the bar either.
        let ignored = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        ignored.connect_scroll(|_, _, _| glib::Propagation::Stop);
        activities.add_controller(ignored);
    }
    bar.set_start_widget(Some(&panel_left));
    let panel_center = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    panel_center.append(&clock);
    bar.set_center_widget(Some(&panel_center));
    // GNOME's input-source policy (#346): MRU switching with its popup,
    // per-window sources, saved order. It drives the compositor's keymap
    // layouts by index and adopts the ones XKB group toggles choose.
    let input_sources = {
        let shell = shell.clone();
        input_sources::InputSources::new(
            app.upcast_ref(),
            Rc::new(move |index| {
                if let Some(control) = shell.borrow_mut().control.as_mut() {
                    let _ = control.set_input_source(index);
                }
            }),
        )
    };
    // AppIndicator items sit left of the system indicators.
    let end = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    end.append(&screencast::indicator(&recorder));
    let a11y = accessibility::menu();
    let ibus_properties = ibus_property_menu::PropertyMenu::new({
        let shell = shell.clone();
        // No action while compositor identity/lock state is unavailable.
        Rc::new(move || {
            shell
                .borrow()
                .control
                .as_ref()
                .is_none_or(|c| !c.input_method_actions_allowed())
        })
    });
    // IBus input sources: their engines' names, and the global engine.
    input_sources.connect_ibus(&ibus_properties);
    let input = ibus_properties.button.clone();
    // Escape inside a tray popover: the popover's grab delivers the key
    // to the popover, never to our window controller — each tray menu
    // calls this instead of closing natively, so the hold survives and
    // focus returns to the tray button (G-PANEL-FOCUS). Other menus
    // cannot be open under the grab, but the built-ins close too.
    let on_tray_escape = {
        let (window, held, guard) = (
            window.clone(),
            panel_held.clone(),
            panel_escape_guard.clone(),
        );
        let (clock, system, a11y, input, input_source) = (
            clock.clone(),
            system.clone(),
            a11y.clone(),
            input.clone(),
            input_sources.button(),
        );
        Rc::new(move |button: &gtk::MenuButton| {
            if !held.get() {
                return glib::Propagation::Proceed;
            }
            for other in [&clock, &system, &a11y, &input, &input_source] {
                if other.is_active() {
                    if let Some(popover) = other.popover() {
                        if popover.is_visible() {
                            let mut state = guard.get();
                            state.note_escape_close();
                            guard.set(state);
                        }
                    }
                    other.popdown();
                }
            }
            if let Some(popover) = button.popover() {
                if popover.is_visible() {
                    let mut state = guard.get();
                    state.note_escape_close();
                    guard.set(state);
                }
            }
            button.popdown();
            button.grab_focus();
            assert_panel_hold(&window, &held);
            glib::Propagation::Stop
        })
    };
    let tray_box = {
        let (window, held, guard) = (
            window.clone(),
            panel_held.clone(),
            panel_escape_guard.clone(),
        );
        tray::tray(
            Rc::new(move || {
                let mut state = guard.get();
                let release = state.closed(held.get());
                guard.set(state);
                if release {
                    release_panel_focus(&window, &held);
                }
            }),
            panel_escape_guard.clone(),
            on_tray_escape.clone(),
        )
    };
    // AppIndicator items sit right after the screen-recording indicator
    // (`addToStatusArea(id, icon, 1)` in the extension), ahead of GNOME's
    // screen-sharing indicator and the dwell-click chooser.
    end.append(&extension_host.panel());
    // The tray shows only when turned on (org.tuna.shell.tray) or the
    // user's own GNOME list enables AppIndicator; GNOME 51 has none. The
    // watcher behind it runs either way.
    let tray_slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    tray_slot.append(&tray_box);
    tray_switch::bind(&tray_slot);
    end.append(&tray_slot);
    extension_host.start();
    // The host lives for the session: its callbacks hold it weakly, so
    // without this its settings watch and connections went with this
    // function's frame.
    std::mem::forget(extension_host.clone());
    end.append(&remote_access.sharing);
    end.append(&dwell_chooser.button);
    end.append(&input);
    end.append(&a11y);
    // GNOME's session-mode panel.right order: ... a11y, keyboard,
    // quickSettings. The keyboard indicator hides with one source.
    let input_source = input_sources.button();
    end.append(&input_source);
    // The clipboard indicator (#1556), beside the system status as in
    // GNOME's mockup; hidden unless org.tuna.shell.clipboard is on and
    // the clipboard holds something.
    end.append(&clipboard_ui.button);
    end.append(&system);
    bar.set_end_widget(Some(&end));
    extension_host.set_panel_boxes(&panel_left, &panel_center, &end);
    window.set_child(Some(&bar));
    // A panel menu closing any other way (item activation, outside
    // click) returns focus to the client, as in GNOME. No-op unless
    // Ctrl+Alt+Tab holds the bar.
    for button in [&clock, &system, &a11y, &input, &input_source] {
        if let Some(popover) = button.popover() {
            // Cloned before the shadowing bindings below are moved
            // into the signal closures.
            let (window_e, held_e, guard_e) = (
                window.clone(),
                panel_held.clone(),
                panel_escape_guard.clone(),
            );
            let (clock_e, system_e, a11y_e, input_e, input_source_e, tray_box_e) = (
                clock.clone(),
                system.clone(),
                a11y.clone(),
                input.clone(),
                input_source.clone(),
                tray_box.clone(),
            );
            // The date menu's message list takes Escape first while a
            // group is expanded (calendar.js `_keyController`).
            let collapse_e = (*button == clock).then(|| notify.clone());
            let (bar_m, window_m, held_m, guard_m) = (
                bar.clone(),
                window.clone(),
                panel_held.clone(),
                panel_escape_guard.clone(),
            );
            let (clock_m, system_m, a11y_m, input_m, input_source_m, tray_box_m) = (
                clock.clone(),
                system.clone(),
                a11y.clone(),
                input.clone(),
                input_source.clone(),
                tray_box.clone(),
            );
            let guard = panel_escape_guard.clone();
            popover.connect_show(move |_| {
                let mut state = guard.get();
                state.note_shown();
                guard.set(state);
            });
            let (window, held, guard) = (
                window.clone(),
                panel_held.clone(),
                panel_escape_guard.clone(),
            );
            popover.connect_closed(move |_| {
                let mut state = guard.get();
                let release = state.closed(held.get());
                guard.set(state);
                if release {
                    release_panel_focus(&window, &held);
                }
            });
            // Escape inside the popover: its grab delivers the key here,
            // never to our window controller — intercept it or the menu
            // closes natively, the hold is lost, and focus leaves the
            // bar (G-PANEL-FOCUS). Without the hold, Proceed: normal
            // popover behavior is unchanged.
            let escape_keys = gtk::EventControllerKey::new();
            escape_keys.set_propagation_phase(gtk::PropagationPhase::Capture);
            escape_keys.connect_key_pressed(move |_, key, _, _| {
                use gtk::gdk::Key;
                if key != Key::Escape {
                    return glib::Propagation::Proceed;
                }
                if collapse_e
                    .as_ref()
                    .is_some_and(|notify| notify.collapse_expanded())
                {
                    return glib::Propagation::Stop;
                }
                if !held_e.get() {
                    return glib::Propagation::Proceed;
                }
                close_panel_menus(
                    &clock_e,
                    &system_e,
                    &a11y_e,
                    &input_e,
                    &input_source_e,
                    &tray_box_e,
                    &guard_e,
                );
                assert_panel_hold(&window_e, &held_e);
                glib::Propagation::Stop
            });
            popover.add_controller(escape_keys);
            // Left/Right that move nowhere inside the open menu go to the
            // neighbouring panel control and open its menu (panelMenu.js
            // `_onMenuKeyPress`, then PopupMenuManager's key-focus
            // `_changeMenu`). GTK's own arrow binding moves inside first.
            let focus_before: Rc<RefCell<Option<gtk::Widget>>> = Rc::new(RefCell::new(None));
            {
                let focus_before = focus_before.clone();
                popover.connect_move_focus(move |popover, _| {
                    *focus_before.borrow_mut() = popover.root().and_then(|root| root.focus());
                });
            }
            popover.connect_local("move-focus", true, move |args| {
                let popover = args[0].get::<gtk::Popover>().ok()?;
                let direction = args[1].get::<gtk::DirectionType>().ok()?;
                let forward = match direction {
                    gtk::DirectionType::Left => false,
                    gtk::DirectionType::Right => true,
                    _ => return None,
                };
                let now = popover.root().and_then(|root| root.focus());
                if !popover.is_visible() || *focus_before.borrow() != now {
                    return None;
                }
                close_panel_menus(
                    &clock_m,
                    &system_m,
                    &a11y_m,
                    &input_m,
                    &input_source_m,
                    &tray_box_m,
                    &guard_m,
                );
                if held_m.get() {
                    assert_panel_hold(&window_m, &held_m);
                }
                bar_m.child_focus(if forward {
                    gtk::DirectionType::TabForward
                } else {
                    gtk::DirectionType::TabBackward
                });
                let mut buttons = vec![
                    clock_m.clone(),
                    system_m.clone(),
                    a11y_m.clone(),
                    input_m.clone(),
                    input_source_m.clone(),
                ];
                buttons.extend(tray_menu_buttons(&tray_box_m));
                if let Some(next) = buttons.into_iter().find(|b| b.focus_child().is_some()) {
                    next.popup();
                }
                None
            });
        }
    }
    // Panel-focus keys: Escape unwinds the open panel menu, then
    // returns focus to the client; Enter/Space on Activities toggles
    // the overview (the pointer path stays the compositor's press
    // region); Left/Right walk the bar while no menu owns the arrows.
    {
        let (
            window,
            bar,
            activities,
            clock,
            system,
            a11y,
            input,
            input_source,
            tray_box,
            held,
            guard,
        ) = (
            window.clone(),
            bar.clone(),
            activities.clone(),
            clock.clone(),
            system.clone(),
            a11y.clone(),
            input.clone(),
            input_source.clone(),
            tray_box.clone(),
            panel_held.clone(),
            panel_escape_guard.clone(),
        );
        let shell = shell.clone();
        let keys = gtk::EventControllerKey::new();
        // Fallback for Escape with no popover shown (no grab in the
        // way): unwind or release. An open popover's grab delivers
        // Escape to the popover instead, which carries its own
        // interceptor above — this controller never sees those keys.
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let window_keys = window.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            use gtk::gdk::Key;
            if !held.get() {
                return glib::Propagation::Proceed;
            }
            match key {
                Key::Escape => {
                    match panel_focus::escape(
                        true,
                        panel_menu_open(&clock, &system, &a11y, &input, &input_source, &tray_box),
                    ) {
                        panel_focus::EscapeOutcome::CloseMenus => {
                            close_panel_menus(
                                &clock,
                                &system,
                                &a11y,
                                &input,
                                &input_source,
                                &tray_box,
                                &guard,
                            );
                            // Closing keeps panel focus by contract: the
                            // hold is re-asserted unconditionally (a no-op
                            // when the guard already held it), so the bar
                            // keeps exclusive keyboard on every path out
                            // of this branch (G-PANEL-FOCUS).
                            assert_panel_hold(&window_keys, &held);
                            glib::Propagation::Stop
                        }
                        panel_focus::EscapeOutcome::Release => {
                            release_panel_focus(&window_keys, &held);
                            glib::Propagation::Stop
                        }
                        panel_focus::EscapeOutcome::Ignore => glib::Propagation::Proceed,
                    }
                }
                Key::Return | Key::KP_Enter | Key::space
                    if gtk::prelude::GtkWindowExt::focus(&window_keys).as_ref()
                        == Some(activities.upcast_ref()) =>
                {
                    if let Some(control) = shell.borrow_mut().control.as_mut() {
                        let _ = control.toggle_overview();
                    }
                    glib::Propagation::Stop
                }
                Key::Left | Key::Right
                    if panel_focus::arrows_walk_bar(
                        true,
                        panel_menu_open(&clock, &system, &a11y, &input, &input_source, &tray_box),
                    ) =>
                {
                    bar.child_focus(if key == Key::Left {
                        gtk::DirectionType::TabBackward
                    } else {
                        gtk::DirectionType::TabForward
                    });
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        window.add_controller(keys);
    }

    // Clock: GNOME's panel text, redrawn on each minute (each second
    // with clock-show-seconds), after any wall-clock change, and when
    // its settings change.
    let interface = settings(INTERFACE_SCHEMA);
    let clock_button = clock.clone();
    let refresh_clock: Rc<dyn Fn()> = {
        let interface = interface.clone();
        let shown = RefCell::new(String::new());
        Rc::new(move || {
            let now = wall_clock::now().datetime();
            let format = interface
                .as_ref()
                .map(|s| ClockFormat::from_setting(&s.string("clock-format")))
                .unwrap_or(ClockFormat::TwentyFourHour);
            // GNOME's clock keys; without the schema, weekday and date.
            let parts = interface
                .as_ref()
                .map(|s| logic::ClockParts {
                    weekday: s.boolean("clock-show-weekday"),
                    date: s.boolean("clock-show-date"),
                    seconds: s.boolean("clock-show-seconds"),
                })
                .unwrap_or_default();
            let text = logic::clock_text(&now, format, parts);
            if *shown.borrow() != text {
                clock_label.set_label(&text);
                panel_clock::describe(&clock, &text);
                *shown.borrow_mut() = text;
            }
            calendar_ui.set_clock_format(format);
            calendar_ui.set_today(now.date());
            calendar_ui.clock_tick();
        })
    };
    refresh_clock();
    let wall_clock = {
        let seconds = interface
            .as_ref()
            .is_some_and(|s| s.boolean("clock-show-seconds"));
        let refresh_clock = refresh_clock.clone();
        Rc::new(wall_clock::WallClock::new(seconds, move || refresh_clock()))
    };
    if let Some(interface) = interface {
        let (wall_clock, lock_ui) = (wall_clock.clone(), lock_ui.clone());
        interface.connect_changed(None, move |s, key| {
            if key.starts_with("clock-") {
                wall_clock.set_seconds(s.boolean("clock-show-seconds"));
                refresh_clock();
                lock_ui.refresh_clock();
            }
        });
        // `refresh_clock` holds the settings, so the handler lives as
        // long as the shell.
    }
    // The clock ticks for the shell's life.
    std::mem::forget(wall_clock);

    // Overview search, dash, and app grid (#54, #57).
    let favorites = app_favorites::AppFavorites::new(apps.clone());
    // appFavorites.js `_showNotification`: pinning and unpinning say so,
    // with an Undo.
    {
        let notices = notify.clone();
        favorites.set_notifier(Rc::new(move |summary, undo| {
            let Some(id) = notices.post_with_actions(
                "System",
                "emblem-system-symbolic",
                &summary,
                "",
                &[("undo".to_owned(), "Undo".to_owned())],
                tuna_shell_host::notifications::Urgency::Normal,
                None,
            ) else {
                return;
            };
            notices.on_notification_action(id, "undo", undo);
        }));
    }
    let dash_favorites = favorites.clone();
    let overview_ui = overview::OverviewUi::new(
        app.upcast_ref(),
        apps.clone(),
        favorites,
        switcheroo::Switcheroo::new(),
        Rc::new(ShellActions(shell.clone())),
    );
    {
        let overview = overview_ui.clone();
        extension_host.set_show_applications(move || overview::OverviewUi::show_apps(&overview));
    }
    overview_ui
        .borrow()
        .attach_extension_search(extension_host.clone());
    // Tuna's opt-in Blur my Shell (org.tuna.shell.blur, off by default).
    let shell_blur = blur::ShellBlur::new(&window, &overview_ui.borrow().dash_background(), &qs);
    {
        // Blur my Shell's `power-saver`: no blur in the Power Saver profile.
        let blur = Rc::downgrade(&shell_blur);
        power_saver.follow(move |on| {
            if let Some(blur) = blur.upgrade() {
                blur.set_power_saver(on);
            }
        });
    }
    let switcher_ui = switcher::SwitcherUi::new(app.upcast_ref(), apps.clone());
    // Keep both switcher policies live, including while a popup is open.
    {
        let app_settings = settings("org.gnome.shell.app-switcher");
        let window_settings = settings("org.gnome.shell.window-switcher");
        let apply: Rc<dyn Fn()> = {
            let shell = shell.clone();
            let app_settings = app_settings.clone();
            let window_settings = window_settings.clone();
            Rc::new(move || {
                let defaults = tuna_shell_host::model::SwitcherWorkspacePolicy::default();
                let read = |settings: &Option<gio::Settings>, fallback| {
                    settings
                        .as_ref()
                        .filter(|settings| {
                            settings
                                .settings_schema()
                                .is_some_and(|schema| schema.has_key("current-workspace-only"))
                        })
                        .map(|settings| settings.boolean("current-workspace-only"))
                        .unwrap_or(fallback)
                };
                if let Some(control) = shell.borrow_mut().control.as_mut() {
                    control.set_switcher_workspace_policy(
                        tuna_shell_host::model::SwitcherWorkspacePolicy {
                            applications_current_workspace_only: read(
                                &app_settings,
                                defaults.applications_current_workspace_only,
                            ),
                            windows_current_workspace_only: read(
                                &window_settings,
                                defaults.windows_current_workspace_only,
                            ),
                        },
                    );
                }
            })
        };
        let watched = [app_settings, window_settings];
        live_settings::watch_and_apply(
            watched.iter().flatten(),
            Some("current-workspace-only"),
            apply,
        );
        watched.into_iter().flatten().for_each(std::mem::forget);
    }
    // GNOME's WindowTracker: a window belongs to the desktop entry its
    // app id or its sandbox names, shown in the grid or not; a window no
    // desktop file claims is an app of its own.
    if let Some(control) = shell.borrow_mut().control.as_mut() {
        let apps = apps.clone();
        let on_disk: RefCell<std::collections::HashMap<String, bool>> = RefCell::default();
        control.set_app_resolver(move |app_id, sandbox| {
            if let Some(entry) = apps.get().window_app(app_id, sandbox) {
                return Some(entry.app_id.clone());
            }
            // A desktop file that cannot be launched still names its app.
            let id = sandbox.or(app_id)?.trim_end_matches(".desktop");
            let found = *on_disk
                .borrow_mut()
                .entry(id.to_owned())
                .or_insert_with(|| tuna_shell_host::apps::desktop_file_exists(id));
            found.then(|| id.to_owned())
        });
    }
    // The folder dialog's shade reaches under the top bar, as GNOME's.
    {
        let panel = window.clone();
        let panel_fade = panel_window_widget.clone();
        overview::OverviewUi::set_folder_shade(
            &overview_ui,
            Rc::new(move |on| {
                if on {
                    panel.add_css_class("shaded");
                } else {
                    panel.remove_css_class("shaded");
                }
                panel_fade.set_shaded(on);
            }),
        );
    }
    // org.gnome.Shell for the rest of GNOME: the OSD gnome-settings-daemon
    // shows for volume and brightness keys, search and the app grid.
    let osd_ui = osd::OsdUi::new(app.upcast_ref());
    {
        let osd = osd_ui.clone();
        caffeine::set_osd(Rc::new(move |icon, label| {
            osd.show(&osd::OsdRequest {
                icon: Some(icon.into()),
                label: Some(label.into()),
                ..Default::default()
            });
        }));
    }
    let media_keys = media_keys::MediaKeys::new({
        let osd = osd_ui.clone();
        let sound = media_keys::sound_settings();
        Rc::new(move |percent, muted, microphone| {
            osd.show(&osd::OsdRequest {
                icon: Some(
                    if microphone {
                        logic::mic_icon(percent, muted)
                    } else {
                        logic::volume_icon(percent, muted)
                    }
                    .into(),
                ),
                level: Some(if muted { 0.0 } else { percent / 100.0 }),
                max_level: Some(if microphone {
                    1.0
                } else {
                    media_keys::output_limit(sound.as_ref()) / 100.0
                }),
                ..Default::default()
            });
        })
    });
    let screensaver = screensaver::start(
        {
            let shell = shell.clone();
            Rc::new(move || {
                // Administrative lockdown (#357): a disabled lock
                // screen refuses screensaver and D-Bus lock requests.
                // gsd-media-keys turns the installed session's Super+L
                // into this call, so it logs as the other lock paths do.
                if !lockdown::read().entry_visibility().lock_screen {
                    eprintln!("tuna-shell-gtk: lock refused by administrator policy");
                    return Err("lock screen disabled by administrator");
                }
                let mut shell = shell.borrow_mut();
                let control = shell.control.as_mut().ok_or("compositor disconnected")?;
                control
                    .lock()
                    .map(|_| ())
                    .map_err(|_| "lock request failed")
            })
        },
        {
            let shell = shell.clone();
            Rc::new(move || {
                shell
                    .borrow()
                    .control
                    .as_ref()
                    .is_some_and(|c| c.lock_screen_shown())
            })
        },
    );
    // A notification reaching the lock screen's list wakes the blanked
    // screen unless banners are off (unlockDialog.js
    // `_wakeUpScreenForSource`; screenShield.js `_wakeUpScreen`, #348).
    {
        let shell = shell.clone();
        let screensaver = Rc::downgrade(&screensaver);
        let banners = settings("org.gnome.desktop.notifications");
        lock_ui.set_wake(Rc::new(move || {
            if banners.as_ref().is_some_and(|s| !s.boolean("show-banners")) {
                return;
            }
            let woke = shell
                .borrow_mut()
                .control
                .as_mut()
                .filter(|c| c.locked())
                .is_some_and(|c| c.wake_up_screen().is_ok());
            if let Some(screensaver) = woke.then(|| screensaver.upgrade()).flatten() {
                screensaver.wake_up_screen();
            }
        }));
    }
    // Wellbeing (#354): screen-time history/limits and break reminders.
    // The module owns its timers and settings watches; the shell only
    // lends it the message list, the OSD countdown and the lock action.
    // Test builds compile the module for its unit tests but never start
    // the live runtime (it owns process timers and the real history file).
    // The 0.35 control client reconciles effects with Applied responses.
    #[cfg(test)]
    let session_limits_enabled: Rc<dyn Fn() -> bool> = Rc::new(|| false);
    #[cfg(not(test))]
    let session_limits_enabled = {
        let notices = notify.clone();
        let (show_countdown, hide_countdown) = osd_ui.countdown_hooks();
        let lock_shell = shell.clone();
        let effect_shell = shell.clone();
        let parental_shell = shell.clone();
        let shield_ui = Rc::downgrade(&lock_ui);
        let action_notices = notify.clone();
        let register_notices = notify.clone();
        let drop_notices = notify.clone();
        let remove_notices = notify.clone();
        // GNOME's wellbeing sources post `Urgency.HIGH`, or `LOW` for a
        // break type whose `notify` toggle is off.
        let notice_urgency = |urgent: bool| {
            if urgent {
                tuna_shell_host::notifications::Urgency::High
            } else {
                tuna_shell_host::notifications::Urgency::Low
            }
        };
        let break_queue: Rc<RefCell<Vec<wellbeing::BreakActionKind>>> =
            Rc::new(RefCell::new(Vec::new()));
        let break_push = break_queue.clone();
        let parental_controls = wellbeing::start(
            app.upcast_ref(),
            wellbeing::ShellHooks {
                post_notice: Rc::new(
                    move |title: String, body: String, urgent: bool, replaces: Option<u64>| {
                        notices.post_replacing(
                            "Wellbeing",
                            "alarm-symbolic",
                            &title,
                            &body,
                            notice_urgency(urgent),
                            replaces,
                        )
                    },
                ),
                remove_notice: Rc::new(move |id: u64| remove_notices.remove_notification(id)),
                post_action_notice: Rc::new(
                    move |title: String,
                          body: String,
                          actions: Vec<(String, String)>,
                          urgent: bool,
                          replaces: Option<u64>| {
                        action_notices.post_with_actions(
                            "Wellbeing",
                            "alarm-symbolic",
                            &title,
                            &body,
                            &actions,
                            notice_urgency(urgent),
                            replaces,
                        )
                    },
                ),
                on_notice_action: Rc::new(move |id: u64, key: String, handler: Rc<dyn Fn()>| {
                    register_notices.on_notification_action(id, &key, handler);
                }),
                drop_notice_actions: Rc::new(move |id: u64| {
                    drop_notices.drop_notification_actions(id);
                }),
                break_action: Rc::new(move |kind: wellbeing::BreakActionKind| {
                    break_push.borrow_mut().push(kind);
                }),
                // Reconcile on every wellbeing tick. ControlClient bounds
                // outstanding sends, correlates Applied, and invalidates the
                // pair when it replaces a dead connection.
                effect_hook: Rc::new(move |grayscale: bool, fade: bool| {
                    if let Some(control) = effect_shell.borrow_mut().control.as_mut() {
                        match control.reconcile_wellbeing_effects(grayscale, fade) {
                            Ok(applied) => applied,
                            Err(e) => {
                                eprintln!("tuna-shell-gtk: wellbeing: effects send failed: {e}");
                                false
                            }
                        }
                    } else {
                        false
                    }
                }),
                // Reconciled like the effects. Before the compositor's Hello
                // there is nobody to send it to; the next tick tries again.
                parental_lock: Rc::new(move |locked: bool| {
                    let mut shell = parental_shell.borrow_mut();
                    let Some(control) = shell.control.as_mut() else {
                        return false;
                    };
                    match control.reconcile_parental_lock(locked) {
                        Ok(applied) => applied,
                        Err(e) if is_would_block(&e) => false,
                        Err(e) => {
                            eprintln!("tuna-shell-gtk: wellbeing: parental lock send failed: {e}");
                            false
                        }
                    }
                }),
                // Not from `parental_lock`: the lock screen sends commands of
                // its own through the shell that hook borrows.
                parental_shield: Rc::new(move |reached: bool| {
                    if let Some(lock_ui) = shield_ui.upgrade() {
                        lock_ui.set_parental_limit(reached);
                    }
                }),
                show_countdown,
                hide_countdown,
                lock: Rc::new(move || {
                    if let Some(control) = lock_shell.borrow_mut().control.as_mut() {
                        if let Err(e) = control.lock() {
                            eprintln!("tuna-shell-gtk: wellbeing: lock failed: {e}");
                        }
                    }
                }),
            },
            break_queue,
        );
        lock_ui.set_extension_request(parental_controls.request_extension);
        parental_controls.session_limits_enabled
    };
    let gnome_shell = shell_dbus::start(
        Rc::new(GnomeShellDbus {
            osd: osd_ui.clone(),
            monitor_labels: monitor_labels::MonitorLabels::new(app.upcast_ref()),
            overview: overview_ui.clone(),
            shell: shell.clone(),
        }),
        Rc::new(CompassWindows {
            shell: shell.clone(),
            consent: windows_consent::Consent::new(app.upcast_ref(), windows_consent::settings()),
            workspace_names: workspace_names.clone(),
        }),
    );

    // GNOME's screenshot UI (Print).
    let screenshot_ui = {
        let notify_shot = notify.clone();
        let notify_post = notify.clone();
        let pointer_shell = shell.clone();
        screenshot_ui::ScreenshotUi::new(
            app.upcast_ref(),
            Rc::new(move |done| take_screenshot(true, notify_shot.clone(), done)),
            Rc::new(
                move |summary: &str, body: &str, file: Option<&std::path::Path>| {
                    gradia::post_saved(&notify_post, summary, body, file);
                },
            ),
            recorder.clone(),
            Rc::new(move |(x, y)| {
                if let Some(control) = pointer_shell.borrow_mut().control.as_mut() {
                    let _ = control.move_screenshot_pointer(x, y);
                }
            }),
        )
    };
    // Apps' interactive screenshots and colour picks, asked for through the
    // portal.
    let color_picker = color_picker::ColorPicker::new(app.upcast_ref(), &screenshot_ui);
    screenshot_request::serve(&screenshot_ui, &color_picker);

    // GNOME Shell is the session's polkit agent.
    let polkit_agent = polkit::start(app.upcast_ref());
    lock_ui.host_polkit(&polkit_agent);
    // GNOME's NetworkManager secret agent (Wi-Fi passwords).
    network_agent::start(app.upcast_ref());
    // GNOME's keyring system prompter (components/keyring.js): password
    // prompts for gnome-keyring and gcr clients.
    let keyring_prompter = keyring_prompter::start(app.upcast_ref());
    // The confirmation of a share change (ADR 0020), for the cloud drive
    // service only.
    let share_prompter = share_prompter::start(app.upcast_ref());
    // GNOME's captive-portal sign-in through its portal helper (#1042).
    captive_portal::start(notify.clone());
    // GNOME's automount and autorun components (#361); off until the
    // compositor says the session is unlocked.
    let removable_media = removable_media::RemovableMedia::start(app.upcast_ref(), notify.clone());
    // GNOME's Thunderbolt client and auto-enrolment robot (#1041) on
    // boltd; silent while boltd is not on the system bus.
    let thunderbolt = thunderbolt::Thunderbolt::start(notify.clone(), panel_thunderbolt);

    // GNOME Shell is IBus's panel: it draws the candidate window.
    ibus_panel::start(app.upcast_ref(), ibus_properties.clone());

    // GNOME's workspace switcher popup.
    let workspace_popup = ws_popup::WorkspacePopup::new(app.upcast_ref(), layout_mode::settings());
    // Scroll mode's minimap while Super is held (#2010).
    let strip_minimap_ui = strip_minimap::Minimap::new(app.upcast_ref(), apps.clone());
    // GNOME's Run a Command dialog (Alt+F2, #357 lockdown gate inside).
    let run_dialog = run_dialog::RunDialog::new(app.upcast_ref(), session_limits_enabled);
    // Tuna's Super+? keyboard shortcuts overlay.
    let shortcuts_overlay = shortcuts_overlay::ShortcutsOverlay::new(app.upcast_ref());
    let whole_tour = layout_tour.available().then(|| {
        let layout_tour = layout_tour.clone();
        Rc::new(move |ended| layout_tour.start_then(layout_mode::Layout::Windowed, ended))
            as welcome::Tour
    });
    if layout_tour.available() {
        let layout_tour = layout_tour.clone();
        shortcuts_overlay.set_tour(move |layout| layout_tour.start(layout));
    }

    // GNOME's on-screen keyboard (#349): typed through the compositor,
    // following its input-method focus and the current input source.
    let osk = {
        let shell = shell.clone();
        osk::Osk::new(
            input_sources.clone(),
            Rc::new(move |input| {
                if let Some(control) = shell.borrow_mut().control.as_mut() {
                    if let Err(e) = control.osk_input(input) {
                        eprintln!("tuna-shell-gtk: on-screen keyboard input: {e}");
                    }
                }
            }),
        )
    };
    lock_ui.set_osk(osk.clone());

    // Keys an extension Tuna replaces (Tiling Shell, PaperWM) cleared
    // and never put back: restore them once, before they are grabbed.
    extension_restore::run_at_session_start();
    // GNOME's Ctrl+Alt+Tab popup (ctrlAltTab.js): its chosen group takes
    // the keyboard.
    let ctrl_alt_tab = ctrl_alt_tab::CtrlAltTab::new(app.upcast_ref());
    {
        let (shell, overview_ui) = (shell.clone(), overview_ui.clone());
        let (panel_window, panel_left, activities, held) = (
            window.clone(),
            panel_left.clone(),
            activities.clone(),
            panel_held.clone(),
        );
        ctrl_alt_tab.set_choose(Rc::new(move |group| {
            use ctrl_alt_tab::Group;
            if group == Group::TopBar {
                focus_panel(&panel_window, &panel_left, &activities, &held);
                return;
            }
            // Every other group takes the keyboard from the bar.
            if held.get() {
                release_panel_focus(&panel_window, &held);
            }
            if group == Group::Windows {
                // `focus_default_window`
                let mut shell = shell.borrow_mut();
                if let Some(control) = shell.control.as_mut() {
                    if let Some(id) = control.model().default_window() {
                        let _ = control.activate_window(id);
                    }
                }
            } else {
                overview::OverviewUi::focus_group(&overview_ui, group);
            }
        }));
    }

    // GNOME's switch-monitor popup (Super+P, XF86Display, #1195): the
    // compositor applies the choice as mutter's `switch_config`.
    let monitor_switch_popup = {
        let shell = shell.clone();
        monitor_switch::MonitorSwitchPopup::new(
            app.upcast_ref(),
            Rc::new(move |config| {
                if let Some(control) = shell.borrow_mut().control.as_mut() {
                    if let Err(e) = control.switch_monitor(config) {
                        eprintln!("tuna-shell-gtk: switch monitor: {e}");
                    }
                }
            }),
        )
    };
    // GNOME Shell's own keybindings (org.gnome.shell.keybindings).
    {
        // The accelerator that fired, for the input-source popup's
        // modifier (SwitcherPopup.show's binding mask).
        let fired_accelerator: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
        let run: Rc<dyn Fn(keybindings::Action, u32)> = {
            let input_sources = input_sources.clone();
            let layout_tour = layout_tour.clone();
            let monitor_switch_popup = monitor_switch_popup.clone();
            let fired_accelerator = fired_accelerator.clone();
            let (shell, overview_ui, clock, system) = (
                shell.clone(),
                overview_ui.clone(),
                clock_button.clone(),
                system.clone(),
            );
            let (apps, notify, osd_ui) = (apps.clone(), notify.clone(), osd_ui.clone());
            let screenshot_ui = screenshot_ui.clone();
            let brightness_controller = brightness_controller.clone();
            let workspace_popup_keys = workspace_popup.clone();
            let run_dialog = run_dialog.clone();
            let shortcuts_overlay = shortcuts_overlay.clone();
            let (panel_window_keys, panel_held_keys) = (window.clone(), panel_held.clone());
            let ctrl_alt_tab_keys = ctrl_alt_tab.clone();
            let clipboard_keys = clipboard_ui.clone();
            Rc::new(move |action, mode| {
                use keybindings::Action;
                // The Scrolling tour's proof tells a lost key from an
                // overlay that did not open by this line (#2980).
                if action == Action::ShowKeyboardShortcuts {
                    eprintln!(
                        "tuna-shell-gtk: show-keyboard-shortcuts key: mode={mode} panel_held={}",
                        panel_held_keys.get()
                    );
                }
                // Ctrl+Alt+Tab owns the keyboard while held: a session
                // chord that fires then is spurious (G-PANEL-FOCUS).
                if panel_held_keys.get() && !keybindings::runs_while_panel_held(action, mode) {
                    eprintln!("tuna-shell-gtk: accelerator ignored, panel held: {action:?}");
                    return;
                }
                let toggle = |button: &gtk::MenuButton| {
                    if button.is_active() {
                        button.popdown();
                    } else {
                        button.popup();
                        // Opened from the keyboard: GNOME shows the
                        // first item's focus.
                        if let Some(window) = button.root().and_downcast::<gtk::Window>() {
                            window.set_focus_visible(true);
                        }
                    }
                };
                let dash_entry = |n: u8| {
                    let id = dash_favorites.ids().get(usize::from(n) - 1)?.clone();
                    let id = id.trim_end_matches(".desktop");
                    apps.get().entry(id).cloned()
                };
                if media_keys::trace_enabled()
                    && matches!(
                        action,
                        Action::VolumeUp { .. }
                            | Action::VolumeDown { .. }
                            | Action::VolumeUpQuiet
                            | Action::VolumeDownQuiet
                            | Action::VolumeMute
                            | Action::VolumeMuteQuiet
                            | Action::MicrophoneMute
                    )
                {
                    let locked = shell.borrow().control.as_ref().is_some_and(|c| c.locked());
                    media_keys::trace(
                        "media-action",
                        serde_json::json!({
                            "action": format!("{action:?}"), "mode": mode,
                        }),
                        locked,
                    );
                }
                match action {
                    Action::LockScreen => {
                        // Administrative lockdown (#357): the keybinding
                        // refuses too, so no alternate shell path bypasses
                        // the hidden button.
                        if !lockdown::read().entry_visibility().lock_screen {
                            eprintln!("tuna-shell-gtk: lock refused by administrator policy");
                            return;
                        }
                        if let Some(control) = shell.borrow_mut().control.as_mut() {
                            if let Err(e) = control.lock() {
                                eprintln!("tuna-shell-gtk: lock failed: {e}");
                            }
                        }
                    }
                    Action::ToggleOverview => {
                        if let Some(control) = shell.borrow_mut().control.as_mut() {
                            let _ = control.toggle_overview();
                        }
                    }
                    Action::ToggleApplicationView => {
                        overview::OverviewUi::toggle_apps(&overview_ui);
                    }
                    Action::FocusActiveNotification => notify.focus_active(),
                    Action::ToggleClipboardHistory => clipboard_keys.toggle_from_keyboard(),
                    Action::ShiftOverviewUp | Action::ShiftOverviewDown => {
                        overview::OverviewUi::shift(
                            &overview_ui,
                            action == Action::ShiftOverviewUp,
                        );
                    }
                    Action::ToggleMessageTray => toggle(&clock),
                    Action::ToggleQuickSettings => toggle(&system),
                    Action::FocusPanel { backward } => {
                        // GNOME's CtrlAltTabPopup over the focus groups
                        // on screen; its choice moves the keyboard.
                        let monitor_width = gtk::gdk::Display::default()
                            .and_then(|d| d.monitors().item(0))
                            .and_downcast::<gtk::gdk::Monitor>()
                            .map_or(1280, |m| m.geometry().width());
                        let scene = ctrl_alt_tab::Scene {
                            overview: overview::OverviewUi::is_open(&overview_ui),
                            panel: panel_window_keys.is_mapped(),
                            search_x: overview::OverviewUi::search_entry_x(
                                &overview_ui,
                                monitor_width,
                            ),
                        };
                        let accelerator = fired_accelerator.borrow().clone();
                        ctrl_alt_tab_keys.popup(
                            ctrl_alt_tab::groups(scene),
                            backward,
                            &accelerator,
                        );
                    }
                    Action::SwitchToApplication(n) => {
                        let Some(entry) = dash_entry(n) else { return };
                        // Its window when it runs, else a launch;
                        // the overview steps aside either way.
                        let window = shell
                            .borrow()
                            .control
                            .as_ref()
                            .and_then(|c| c.model().app_window(&entry.app_id));
                        let mut shell = shell.borrow_mut();
                        if let Some(control) = shell.control.as_mut() {
                            match window {
                                Some(id) => {
                                    let _ = control.activate_window(id);
                                }
                                None => {
                                    let _ = tuna_shell_host::apps::launch(&entry);
                                }
                            }
                            if control.model().is_overview_open() {
                                let _ = control.toggle_overview();
                            }
                        }
                    }
                    Action::OpenNewWindow(n) => {
                        if let Some(entry) = dash_entry(n) {
                            let _ = tuna_shell_host::apps::launch(&entry);
                        }
                    }
                    // A practice window of scroll mode's tour has no app.
                    Action::NewWindowOfFocusedApp if layout_tour.new_window() => {}
                    Action::NewWindowOfFocusedApp => {
                        let app_id = shell.borrow().control.as_ref().and_then(|control| {
                            let model = control.model();
                            let focused = model.windows().iter().find(|w| w.active)?;
                            model.window_app(focused.id)
                        });
                        let entry =
                            keybindings::new_window_app(&apps.get(), app_id.as_deref()).cloned();
                        if let Some(entry) = entry {
                            if let Err(e) = tuna_shell_host::apps::open_new_window(&entry) {
                                eprintln!("tuna-shell-gtk: new window {}: {e}", entry.app_id);
                            }
                        }
                    }
                    Action::RunDialog => {
                        run_dialog.open();
                    }
                    Action::ShowKeyboardShortcuts => shortcuts_overlay.toggle(),
                    Action::OpenAgent => default_agent::open(&notify),
                    Action::SwitchMonitor => {
                        let accelerator = fired_accelerator.borrow().clone();
                        monitor_switch_popup.binding(&accelerator);
                    }
                    Action::RotateMonitor => {
                        let mut shell = shell.borrow_mut();
                        if let Some(control) = shell.control.as_mut() {
                            let _ = control.rotate_monitor();
                        }
                    }
                    Action::PowerOffMonitors => {
                        let mut shell = shell.borrow_mut();
                        if let Some(control) = shell.control.as_mut() {
                            let _ = control.power_off_monitors();
                        }
                    }
                    Action::ShowScreenshotUi => screenshot_ui.open(),
                    Action::ShowScreenRecordingUi => screenshot_ui.open_recording(),
                    Action::Screenshot => take_screenshot(false, notify.clone(), Box::new(|_| {})),
                    Action::ScreenshotWindow => {
                        take_screenshot(true, notify.clone(), Box::new(|_| {}))
                    }
                    Action::NextInputSource | Action::PreviousInputSource => {
                        let accelerator = fired_accelerator.borrow().clone();
                        input_sources.binding(
                            action == Action::PreviousInputSource,
                            mode,
                            &accelerator,
                        );
                    }
                    Action::Close => {
                        let mut shell = shell.borrow_mut();
                        if let Some(control) = shell.control.as_mut() {
                            let focused = control
                                .model()
                                .windows()
                                .iter()
                                .find(|w| w.active)
                                .map(|w| w.id);
                            if let Some(id) = focused {
                                let _ = control.close_window(id);
                            }
                        }
                    }
                    Action::WindowMenu
                    | Action::ToggleMaximized
                    | Action::Unmaximize
                    | Action::Maximize
                    | Action::Minimize
                    | Action::ToggleAbove
                    | Action::ToggleSticky
                    | Action::TileLeft
                    | Action::TileRight
                    | Action::BeginMove
                    | Action::BeginResize => {
                        use tuna_shell_control::WindowAction as W;
                        let what = match action {
                            Action::WindowMenu => W::ShowMenu,
                            Action::ToggleMaximized => W::ToggleMaximize,
                            Action::Unmaximize => W::Unmaximize,
                            Action::Maximize => W::Maximize,
                            Action::Minimize => W::Minimize,
                            Action::ToggleAbove => W::ToggleAbove,
                            Action::ToggleSticky => W::ToggleSticky,
                            Action::TileLeft => W::ToggleTiledLeft,
                            Action::TileRight => W::ToggleTiledRight,
                            Action::BeginMove => W::Move,
                            _ => W::Resize,
                        };
                        let mut shell = shell.borrow_mut();
                        if let Some(control) = shell.control.as_mut() {
                            let focused = control
                                .model()
                                .windows()
                                .iter()
                                .find(|w| w.active)
                                .map(|w| w.id);
                            if let Some(id) = focused {
                                let _ = control.window_action(id, what);
                            }
                        }
                    }
                    // `resolve_layout_actions` leaves no InColumn action.
                    Action::Swallow
                    | Action::WorkspaceInColumn(_)
                    | Action::MoveToWorkspaceInColumn(_) => {}
                    Action::Window(what) => {
                        let mut shell = shell.borrow_mut();
                        if let Some(control) = shell.control.as_mut() {
                            let focused = control
                                .model()
                                .windows()
                                .iter()
                                .find(|w| w.active)
                                .map(|w| w.id);
                            // show-desktop acts with no window focused.
                            let target = match what {
                                tuna_shell_control::WindowAction::ToggleShowDesktop => {
                                    Some(focused.unwrap_or(0))
                                }
                                _ => focused,
                            };
                            if let Some(id) = target {
                                let _ = control.window_action(id, what);
                            }
                        }
                    }
                    Action::Workspace(target) | Action::MoveToWorkspace(target) => {
                        let mut shell = shell.borrow_mut();
                        let Some(control) = shell.control.as_mut() else {
                            return;
                        };
                        let model = control.model();
                        let occupied: Vec<u32> = model
                            .windows()
                            .iter()
                            .filter(|w| !w.on_all_workspaces)
                            .map(|w| w.workspace)
                            .collect();
                        let active = model.active_workspace();
                        let workspace = target.destination(
                            active,
                            model.workspaces(),
                            &occupied,
                            model.fixed_workspace_count(),
                        );
                        let focused = model.windows().iter().find(|w| w.active).map(|w| w.id);
                        let prepend = matches!(action, Action::MoveToWorkspace(t)
                        if keybindings::prepends_on_move(
                            t,
                            active,
                            model.workspaces(),
                            model.fixed_workspace_count(),
                        )) && focused.is_some();
                        if prepend {
                            // GNOME prepends a workspace; the compositor does
                            // the insert, move and follow.
                            if let Some(id) = focused {
                                let _ = control.window_action(
                                    id,
                                    tuna_shell_control::WindowAction::MoveToWorkspaceLeft,
                                );
                            }
                        } else if workspace != active {
                            if matches!(action, Action::MoveToWorkspace(_)) {
                                // Mutter moves the window and follows it.
                                let Some(id) = focused else { return };
                                let _ = control.window_action(
                                    id,
                                    tuna_shell_control::WindowAction::MoveToWorkspace { workspace },
                                );
                            }
                            let _ = control.focus_workspace(workspace);
                        }
                        // A key into the first or last workspace: the compositor
                        // bumps the strip when `edge-feedback` is on (#1726).
                        if let (Action::Workspace(target), false) = (action, prepend) {
                            if let Some(direction) =
                                keybindings::edge_direction(target, active, workspace)
                            {
                                let _ = control.workspace_edge(direction);
                            }
                        }
                        // GNOME's switcher popup, outside the overview.
                        if !control.model().is_overview_open() {
                            let moved = matches!(action, Action::MoveToWorkspace(_));
                            let occupied = control
                                .model()
                                .windows()
                                .iter()
                                .map(|w| {
                                    if prepend {
                                        keybindings::prepended_workspace(w.workspace, w.active)
                                    } else if moved && w.active {
                                        workspace
                                    } else {
                                        w.workspace
                                    }
                                })
                                .max();
                            workspace_popup_keys.display(
                                workspace,
                                control.model().fixed_workspace_count().unwrap_or_else(|| {
                                    tuna_shell_control::dynamic_workspace_count(occupied, workspace)
                                }),
                            );
                        }
                    }
                    Action::VolumeUp { .. }
                    | Action::VolumeDown { .. }
                    | Action::VolumeUpQuiet
                    | Action::VolumeDownQuiet => {
                        let up = matches!(action, Action::VolumeUp { .. } | Action::VolumeUpQuiet);
                        let precise = matches!(
                            action,
                            Action::VolumeUp { precise: true }
                                | Action::VolumeDown { precise: true }
                        );
                        let quiet =
                            matches!(action, Action::VolumeUpQuiet | Action::VolumeDownQuiet);
                        let step = if precise {
                            2.0
                        } else {
                            keybindings::volume_step(keybindings::media_settings().as_ref())
                        };
                        media_keys.change(
                            if up {
                                media_keys::VolumeKey::Up
                            } else {
                                media_keys::VolumeKey::Down
                            },
                            step,
                            false,
                            quiet,
                        );
                    }
                    Action::ToggleMagnifier => magnifier_sync::toggle(),
                    Action::ToggleScreenReader => orca::toggle(),
                    Action::MagnifierZoom { zoom_in } => magnifier_sync::zoom(zoom_in),
                    Action::VolumeMute | Action::VolumeMuteQuiet | Action::MicrophoneMute => {
                        media_keys.change(
                            media_keys::VolumeKey::Mute,
                            0.0,
                            action == Action::MicrophoneMute,
                            action == Action::VolumeMuteQuiet,
                        );
                    }
                    Action::BrightnessUp
                    | Action::BrightnessDown
                    | Action::BrightnessUpMonitor
                    | Action::BrightnessDownMonitor
                    | Action::BrightnessCycle
                    | Action::BrightnessCycleMonitor => {
                        let monitor = matches!(
                            action,
                            Action::BrightnessUpMonitor
                                | Action::BrightnessDownMonitor
                                | Action::BrightnessCycleMonitor
                        );
                        let output = shell
                            .borrow()
                            .control
                            .as_ref()
                            .and_then(|c| c.pointer_output().map(str::to_owned));
                        // No pointer-output/backlight match means no write to a different screen.
                        if monitor && output.is_none() {
                            return;
                        }
                        let step = match action {
                            Action::BrightnessUp | Action::BrightnessUpMonitor => {
                                services::BrightnessStep::Up
                            }
                            Action::BrightnessDown | Action::BrightnessDownMonitor => {
                                services::BrightnessStep::Down
                            }
                            _ => services::BrightnessStep::Cycle,
                        };
                        let output = output.as_deref().filter(|_| monitor);
                        let osd = osd_ui.clone();
                        let show = move |result: Result<f64, String>| match result {
                            Ok(level) => osd.show(&osd::OsdRequest {
                                icon: Some("display-brightness-symbolic".into()),
                                level: Some(level),
                                ..Default::default()
                            }),
                            Err(e) => eprintln!("tuna-shell-gtk: brightness key: {e}"),
                        };
                        if brightness_controller.has_output(output) {
                            brightness_controller.step(output, step, Box::new(show));
                        } else if monitor {
                            eprintln!(
                                "tuna-shell-gtk: no authoritative native pointer-output backlight"
                            );
                        } else {
                            // Preserve explicitly global legacy access, but this
                            // fallback cannot establish the new interface capability.
                            services::step_brightness_for(
                                step,
                                output,
                                brightness_controller.floor(),
                                Box::new(show),
                            );
                        }
                    }
                }
            })
        };
        let settings = keybindings::settings();
        let wm_settings = keybindings::wm_settings();
        let mutter_settings = keybindings::mutter_settings();
        let media_settings = keybindings::media_settings();
        let shortcuts_settings = shortcuts_overlay::settings();
        let layout_settings = layout_mode::settings();
        // gsd-media-keys owns the media-keys schema's bindings whenever it
        // runs (every hardware session, tuna-session.target). Until the
        // watch has answered the shell binds none of them, so a daemon
        // that grabs first never meets a key the shell reserved; its
        // NameOwnerChanged reaches the shell before its GrabAccelerators.
        let gsd_media_keys: Rc<Cell<Option<bool>>> = Rc::new(Cell::new(None));
        let apply: Rc<dyn Fn()> = {
            let (settings, wm_settings, mutter_settings, media_settings, gnome_shell) = (
                settings.clone(),
                wm_settings.clone(),
                mutter_settings.clone(),
                media_settings.clone(),
                gnome_shell.clone(),
            );
            let shortcuts_settings = shortcuts_settings.clone();
            let layout_settings = layout_settings.clone();
            let shell = shell.clone();
            let gsd_media_keys = gsd_media_keys.clone();
            let clipboard_keys_settings = clipboard_settings.clone();
            let layout_tour = layout_tour.clone();
            Rc::new(move || {
                // The switcher's chords go to the compositor, which holds
                // the popup open while their modifiers are held.
                let switcher: Vec<tuna_shell_control::SwitcherKey> =
                    keybindings::switcher_keys(wm_settings.as_ref())
                        .iter()
                        .filter_map(|(a, kind)| keybindings::parse_switcher_key(a, *kind))
                        .take(tuna_shell_control::MAX_SWITCHER_KEYS)
                        .collect();
                if let Some(control) = shell.borrow_mut().control.as_mut() {
                    let _ = control.set_switcher_keys(switcher);
                }
                let list = keybindings::bindings(
                    settings.as_ref(),
                    wm_settings.as_ref(),
                    mutter_settings.as_ref(),
                    media_settings.as_ref(),
                    gsd_media_keys.get().unwrap_or(true),
                    &clipboard::accelerators(clipboard_keys_settings.as_ref()),
                );
                let mut list = list;
                list.extend(shortcuts_overlay::own_bindings(shortcuts_settings.as_ref()));
                let scrolling = layout_settings.as_ref().is_some_and(layout_mode::scrolling);
                // The Mosaic tour's steps open windows with the same key.
                keybindings::add_scroll_bindings(&mut list, scrolling || layout_tour.mosaic_tour());
                keybindings::resolve_layout_actions(&mut list, scrolling);
                let accels: Vec<(String, u32, u32)> = list
                    .iter()
                    .map(|b| (b.accelerator.clone(), b.modes, b.flags))
                    .collect();
                eprintln!(
                    "tuna-shell-gtk: keybindings: {} grabs, maximize on {:?}",
                    accels.len(),
                    list.iter()
                        .filter(|b| b.action == keybindings::Action::Maximize)
                        .map(|b| b.accelerator.as_str())
                        .collect::<Vec<_>>()
                );
                let actions: Vec<keybindings::Action> = list.iter().map(|b| b.action).collect();
                let accels_for_run = accels.clone();
                let run = run.clone();
                let fired_accelerator = fired_accelerator.clone();
                gnome_shell.set_internal(
                    &accels,
                    Rc::new(move |i, mode| {
                        if let Some(action) = actions.get(i) {
                            eprintln!("tuna-shell-gtk: accelerator runs {action:?}, mode {mode}");
                            if let Some((accelerator, _, _)) = accels_for_run.get(i) {
                                *fired_accelerator.borrow_mut() = accelerator.clone();
                            }
                            run(*action, mode);
                        }
                    }),
                );
            })
        };
        apply();
        {
            let owner_changed = {
                let (gsd_media_keys, apply) = (gsd_media_keys.clone(), apply.clone());
                move |running: bool| {
                    if gsd_media_keys.replace(Some(running)) == Some(running) {
                        return;
                    }
                    eprintln!(
                        "tuna-shell-gtk: media keys: {}",
                        if running {
                            "gsd-media-keys owns the media-keys bindings"
                        } else {
                            "no gsd-media-keys, native volume and lock bindings"
                        }
                    );
                    apply();
                }
            };
            let vanished = owner_changed.clone();
            // Watched for the whole session (a NameWatch unwatches
            // nothing when it drops): a restarted daemon takes its keys
            // back, a crashed one leaves the native subset.
            let _ = services::bus_watch_name(
                services::WatchBus::Type(gio::BusType::Session),
                keybindings::MEDIA_KEYS_DAEMON,
                gio::BusNameWatcherFlags::NONE,
                move || owner_changed(true),
                move || vanished(false),
            );
        }
        for settings in [
            settings,
            wm_settings,
            mutter_settings,
            media_settings,
            // The clipboard history's shortcut is grabbed only while
            // the history is on (#1556).
            clipboard::settings(),
            shortcuts_settings,
        ]
        .into_iter()
        .flatten()
        {
            let apply = apply.clone();
            settings.connect_changed(None, move |_, _| apply());
            std::mem::forget(settings);
        }
        // The Mosaic tour takes and gives back its key with no setting
        // changed: it can start and end with Mosaic already on.
        layout_tour.connect_mosaic_tour({
            let apply = apply.clone();
            move || apply()
        });
        // Scroll mode's own bindings come and go with it, and the up and
        // down workspace keys act only there.
        if let Some(layout) = layout_settings {
            layout.connect_changed(Some(layout_mode::KEY), move |_, _| apply());
            std::mem::forget(layout);
        }
    }

    // GNOME's background settings: the picture (the dark variant under
    // the dark style, as GNOME picks it) and primary-color, published to
    // the compositor's wallpaper drop file now and on every change. Scroll
    // mode's active workspace can replace the picture (#2006).
    {
        let background = settings("org.gnome.desktop.background");
        let interface = settings(INTERFACE_SCHEMA);
        let screensaver = settings(SCREENSAVER_SCHEMA);
        let publish: Rc<dyn Fn()> = {
            let (background, interface, screensaver) =
                (background.clone(), interface.clone(), screensaver.clone());
            let workspace_names = workspace_names.clone();
            // A workspace switch runs this with `shell` borrowed.
            Rc::new(move || {
                let Some(bg) = background.as_ref() else {
                    return;
                };
                let Some(text) = background_settings::drop_text(
                    bg,
                    interface.as_ref(),
                    screensaver.as_ref(),
                    workspace_names.background().as_deref(),
                ) else {
                    return;
                };
                let dir = std::env::var_os("XDG_RUNTIME_DIR")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(std::env::temp_dir);
                let _ = background_settings::publish_drop(&dir, &text);
            })
        };
        publish();
        {
            let publish = publish.clone();
            workspace_names.connect_background_changed(move || publish());
        }
        for s in [background, interface, screensaver].into_iter().flatten() {
            let publish = publish.clone();
            // `publish` holds both settings objects, so they live as long
            // as this handler does.
            s.connect_changed(None, move |_, _| publish());
        }
    }

    // GNOME's input settings (#60): keymap, repeat, touchpad, mouse and
    // hot corner, sent now and on every change.
    {
        let all = Rc::new(tuna_shell_control::gsettings::input_schemas());
        // Tuna's colour-vision filter (#1643) rides along; the greeter
        // does not read it.
        let color_filter = Rc::new(tuna_shell_control::gsettings::settings(
            tuna_shell_control::gsettings::COLOR_FILTER_SCHEMA,
        ));
        // Tuna's shake to find the pointer (#1647) rides along too.
        let pointer = Rc::new(tuna_shell_control::gsettings::settings(
            tuna_shell_control::gsettings::POINTER_SCHEMA,
        ));
        let send: Rc<dyn Fn()> = {
            let (shell, all) = (shell.clone(), all.clone());
            let color_filter = color_filter.clone();
            let pointer = pointer.clone();
            let input_sources = input_sources.clone();
            Rc::new(move || {
                let mut out = tuna_shell_control::gsettings::input_settings(
                    &all,
                    gtk::Widget::default_direction() == gtk::TextDirection::Rtl,
                );
                if let Some(mutter) = all[8].as_ref() {
                    read_auto_maximize_and_overlay_key(mutter, &mut out);
                }
                out.color_filter =
                    tuna_shell_control::gsettings::color_filter(color_filter.as_ref().as_ref());
                out.shake_to_find =
                    tuna_shell_control::gsettings::shake_to_find(pointer.as_ref().as_ref());
                motion::set(out.motion);
                if let Some(control) = shell.borrow_mut().control.as_mut() {
                    let _ = control.set_input_settings(out);
                }
                // After the keymap it may have changed: MRU, per-window.
                input_sources.sync();
            })
        };
        live_settings::watch_and_apply(
            all.iter()
                .chain(std::iter::once(&*color_filter))
                .chain(std::iter::once(&*pointer))
                .flatten(),
            None,
            send,
        );
        std::mem::forget(all);
        std::mem::forget(color_filter);
        std::mem::forget(pointer);
    }

    // GNOME's idle and lock settings drive the compositor's idle lock
    // (#63): sent now and on every change.
    {
        let session = settings(SESSION_SCHEMA);
        let screensaver = settings(SCREENSAVER_SCHEMA);
        let interface = settings(INTERFACE_SCHEMA);
        let a11y = settings(A11Y_INTERFACE_SCHEMA);
        let lockdown_settings = settings(lockdown::SCHEMA);
        let send: Rc<dyn Fn()> = {
            let (shell, session, screensaver, interface, a11y) = (
                shell.clone(),
                session.clone(),
                screensaver.clone(),
                interface.clone(),
                a11y.clone(),
            );
            Rc::new(move || {
                let idle = session
                    .as_ref()
                    .map(|s| s.uint("idle-delay"))
                    .unwrap_or(300);
                let (enabled, delay) = screensaver
                    .as_ref()
                    .map(|s| (s.boolean("lock-enabled"), s.uint("lock-delay")))
                    .unwrap_or((true, 0));
                // GNOME's idle shield is a fade: reduced motion keeps it,
                // and the slow-down factor stretches it (screenShield.js).
                let fade_ms =
                    tuna_shell_control::gsettings::motion_policy(interface.as_ref(), a11y.as_ref())
                        .adjust_ms(logic::IDLE_FADE_MS as f64)
                        .round() as u64;
                let ms = logic::idle_lock_ms(idle, enabled, delay, fade_ms);
                // Administrative lockdown (#357): a disabled lock screen
                // never locks on idle (the compositor backstops this
                // mapping by denying `Lock` and idle engagement itself).
                let ms = if lockdown::read().entry_visibility().lock_screen {
                    ms
                } else {
                    0
                };
                if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
                    let dir = std::path::PathBuf::from(dir);
                    let temporary = dir.join(".tuna-idle-blank.tmp");
                    let policy = format!("{}\n{}\n", u64::from(idle) * 1000, fade_ms);
                    if std::fs::write(&temporary, policy).is_ok() {
                        let _ = std::fs::rename(temporary, dir.join("tuna-idle-blank"));
                    }
                }
                if let Some(control) = shell.borrow_mut().control.as_mut() {
                    let _ = control.set_idle_timeout(ms);
                }
            })
        };
        send();
        for settings in [session, screensaver, interface, a11y, lockdown_settings]
            .into_iter()
            .flatten()
        {
            let send = send.clone();
            settings.connect_changed(None, move |_, _| send());
            // Keep the settings object (and its signal) alive.
            std::mem::forget(settings);
        }
    }

    // PanelMenu.Button.vfunc_hide: a panel button hidden under its open
    // menu closes it without BoxPointer's close, which the compositor
    // draws, so it hears first (CloseMenuUnanimated).
    {
        let shell = shell.clone();
        transient::on_unanimated_menu_close(move || {
            let send = |shell: &mut Shell| {
                if let Some(control) = shell.control.as_mut() {
                    let _ = control.close_menu_unanimated();
                }
            };
            match shell.try_borrow_mut() {
                Ok(mut shell) => send(&mut shell),
                // Hidden while the shell state is borrowed: send it next;
                // the compositor pairs it with the popup either way.
                Err(_) => {
                    let shell = shell.clone();
                    glib::idle_add_local_once(move || send(&mut shell.borrow_mut()));
                }
            }
        });
    }

    // GNOME's window menu (header-bar right click).
    let window_menu = {
        let (shell, notify) = (shell.clone(), notify.clone());
        window_menu::WindowMenu::new(
            app.upcast_ref(),
            Rc::new(move |window, item| {
                let mut shell = shell.borrow_mut();
                let Some(control) = shell.control.as_mut() else {
                    return;
                };
                match item {
                    window_menu::Item::Screenshot => {
                        // The menu's window is the focused one.
                        let _ = control.activate_window(window);
                        take_screenshot(true, notify.clone(), Box::new(|_| {}));
                    }
                    window_menu::Item::Action(action) => {
                        let _ = control.window_action(window, action);
                    }
                    window_menu::Item::Close => {
                        let _ = control.close_window(window);
                    }
                }
            }),
        )
    };

    let shortcut_consent = {
        let shell = shell.clone();
        shortcut_consent::Consent::new(
            app.upcast_ref(),
            Rc::new(move |request, allow| {
                if let Some(control) = shell.borrow_mut().control.as_mut() {
                    let _ = control.shortcut_consent(request, allow);
                }
            }),
        )
    };
    let clipboard_consent = {
        let shell = shell.clone();
        clipboard_consent::Consent::new(
            app.upcast_ref(),
            clipboard_consent::settings(),
            Rc::new(move |request, allow| {
                if let Some(control) = shell.borrow_mut().control.as_mut() {
                    let _ = control.clipboard_consent(request, allow);
                }
            }),
        )
    };
    let display_change_dialog = {
        let shell = shell.clone();
        display_change::DisplayChange::new(
            app.upcast_ref(),
            Rc::new(move |keep| {
                if let Some(control) = shell.borrow_mut().control.as_mut() {
                    let _ = control.complete_display_change(keep);
                }
            }),
        )
    };
    // gnome-shell's close dialog over a window that stopped answering
    // pings: Force Quit or Wait go back to the compositor.
    let close_dialogs = {
        let shell = shell.clone();
        close_dialog::CloseDialogs::new(
            app.upcast_ref(),
            Rc::new(move |window, response| {
                if let Some(control) = shell.borrow_mut().control.as_mut() {
                    let _ = control.respond_close_dialog(window, response);
                }
            }),
        )
    };
    // gnome-shell's resize popup: the size of an X11 terminal being resized.
    let resize_popup_ui = resize_popup::ResizePopupUi::new(app.upcast_ref());
    let resize_popup_generation = Cell::new(None);
    // gnome-shell's pad OSD and its org.gnome.Shell.Wacom.PadOsd service.
    let pad_osd_ui = {
        let (closed_shell, request_shell) = (shell.clone(), shell.clone());
        pad_osd::PadOsdUi::new(
            app.upcast_ref(),
            pad_osd::Callbacks {
                closed: Rc::new(move |pad| {
                    if let Some(control) = closed_shell.borrow_mut().control.as_mut() {
                        let _ = control.pad_osd_closed(pad);
                    }
                }),
                request: Rc::new(move |pad, edition_mode| {
                    if let Some(control) = request_shell.borrow_mut().control.as_mut() {
                        let _ = control.request_pad_osd(
                            tuna_shell_control::PadOsdTarget::Pad(pad),
                            edition_mode,
                        );
                    }
                }),
            },
        )
    };
    let pad_osd_service = {
        let shell = shell.clone();
        pad_osd_dbus::start(Rc::new(move |target, edition_mode| {
            shell
                .borrow_mut()
                .control
                .as_mut()?
                .request_pad_osd(target, edition_mode)
                .ok()
        }))
    };
    let kbd_a11y_dialog = kbd_a11y::KbdA11yDialog::new(app.upcast_ref());
    let pie_timer = pointer_a11y::PieTimer::new(app.upcast_ref());
    // Compositor state: the control socket is drained whenever it is
    // readable, then mirrored into the views. Nothing runs while the
    // session idles: the views re-sync after the compositor said
    // something, on every frame while the switcher is open (its layout
    // and thumbnail delay move with time), and when the app list or the
    // icon theme changes what the overview shows.
    {
        let shell = shell.clone();
        let notify = notify.clone();
        let overview_ui = overview_ui.clone();
        let switcher_ui = switcher_ui.clone();
        let panel_window = window.clone();
        let panel_fade_loop = panel_window_widget.clone();
        let shell_blur = shell_blur.clone();
        let panel_focus_window = window.clone();
        let panel_focus_held = panel_held.clone();
        let last_open = Cell::new(false);
        let chrome = {
            let shell = shell.clone();
            let actions = ShellActions(shell.clone());
            let chrome = preview_chrome::PreviewChrome::new(
                app.upcast_ref(),
                Rc::new(move |id| {
                    if let Some(control) = shell.borrow_mut().control.as_mut() {
                        let _ = control.close_window(id);
                    }
                }),
                // A preview activated by keyboard: its window, as a click
                // on the compositor's preview picks it.
                Rc::new(move |id| {
                    overview::OverviewActions::activate_window(&actions, id);
                    overview::OverviewActions::close_overview(&actions);
                }),
            );
            overview::OverviewUi::set_previews(&overview_ui, chrome.clone());
            chrome
        };
        // gnome-shell's windowAttentionHandler.js: "“%s” is ready" for
        // a window that demands attention, which activates it.
        let window_attention = {
            let actions = ShellActions(shell.clone());
            window_attention::WindowAttention::new(
                notify.clone(),
                Rc::new(move |id| overview::OverviewActions::activate_window(&actions, id)),
            )
        };
        let chrome_apps = apps.clone();
        let shell_rc = shell.clone();
        let blur_windows_sent: Rc<RefCell<Option<(u64, blur::WindowBlur)>>> = Rc::default();
        let blur_style_sent: Rc<Cell<Option<SentBlurStyle>>> = Rc::default();
        let blur_parts_sent: Rc<RefCell<Option<SentBlurParts>>> = Rc::default();
        let static_blur_sent: Rc<Cell<Option<SentStaticBlur>>> = Rc::default();
        let overview_window_blur_sent: Rc<Cell<Option<SentOverviewWindowBlur>>> = Rc::default();
        let refraction_sampling_sent: Rc<Cell<Option<SentRefractionSampling>>> = Rc::default();
        let refraction_shape_sent: Rc<Cell<Option<SentRefractionShape>>> = Rc::default();
        let refraction_lighting_sent: Rc<Cell<Option<SentRefractionLighting>>> = Rc::default();
        let blur_effects_sent: Rc<Cell<Option<(u64, tuna_shell_control::BlurEffects)>>> =
            Rc::default();
        let overview_blur_sent: Rc<Cell<Option<SentOverviewBlur>>> = Rc::default();
        let lock_blur_sent: Rc<Cell<Option<SentLockBlur>>> = Rc::default();
        let lock_effects_sent: Rc<Cell<Option<SentLockEffects>>> = Rc::default();
        let dock_pressure_sent: Rc<Cell<Option<(u64, u32)>>> = Rc::default();
        let clipboard_sent: Rc<Cell<Option<(u64, ClipboardWire)>>> = Rc::default();
        let clipboard_clients_sent: Rc<RefCell<Option<SentClipboardClients>>> = Rc::default();
        let activities_button = activities.clone();
        // Where Activities is, for the compositor's Activities press:
        // after each panel frame (an extension menu placed ahead of it
        // moves it) and on each connection.
        let activities_sent: Rc<Cell<Option<SentActivitiesBounds>>> = Rc::default();
        {
            let (shell, activities, sent) =
                (shell.clone(), activities.clone(), activities_sent.clone());
            let watch = move |window: &gtk::ApplicationWindow| {
                let Some(clock) = window.frame_clock() else {
                    return;
                };
                let (shell, activities, sent) = (shell.clone(), activities.clone(), sent.clone());
                clock.connect_after_paint(move |_| {
                    if let Ok(mut shell) = shell.try_borrow_mut() {
                        if let Some(control) = shell.control.as_mut() {
                            send_activities_bounds(control, &activities, &sent);
                        }
                    }
                });
            };
            if window.is_realized() {
                watch(&window);
            } else {
                window.connect_realize(watch);
            }
        }
        let last_frames: RefCell<Vec<tuna_shell_control::SwitcherThumbnail>> = RefCell::default();
        // A later re-sync, however often it is asked for before it runs
        // (filled in below, once `sync` exists).
        let resync = Rc::new(RefCell::new(None::<Rc<dyn Fn()>>));
        let resync_pending: Rc<Cell<bool>> = Rc::default();
        let resync_after = {
            let (resync, pending) = (resync.clone(), resync_pending.clone());
            move |delay: Duration| {
                if pending.replace(true) {
                    return;
                }
                let (resync, pending) = (resync.clone(), pending.clone());
                glib::timeout_add_local_once(delay, move || {
                    pending.set(false);
                    let sync = resync.borrow().clone();
                    if let Some(sync) = sync {
                        sync();
                    }
                });
            }
        };
        // The compositor's pressure barrier takes the dock's threshold
        // from a sync; a settings change brings no compositor frame.
        {
            let resync_after = resync_after.clone();
            overview_ui
                .borrow()
                .watch_dock_prefs(Rc::new(move || resync_after(Duration::ZERO)));
        }
        // The dock's window previews move with their menu, not with the
        // compositor's model (#1950).
        let dock_previews = overview_ui.borrow().dock_previews();
        {
            let resync_after = resync_after.clone();
            dock_previews.on_frames(Rc::new(move || resync_after(Duration::ZERO)));
        }
        // So do the blur's styles, pipelines and windows (#1945).
        {
            let resync_after = resync_after.clone();
            shell_blur.watch(Rc::new(move || resync_after(Duration::ZERO)));
        }
        // The clipboard history's settings reach the compositor from a
        // sync, and its indicator follows `enabled` (#1556).
        if let Some(settings) = clipboard_settings.as_ref() {
            let resync_after = resync_after.clone();
            let clipboard_ui = clipboard_ui.clone();
            settings.connect_changed(None, move |settings, _| {
                clipboard_ui.set_enabled(clipboard::wire_settings(Some(settings)).0);
                resync_after(Duration::ZERO);
            });
        }
        // So do the clipboard history's grant lists (#1651): a revocation
        // takes effect on the client's next call.
        {
            let resync_after = resync_after.clone();
            clipboard_consent.watch(move || resync_after(Duration::ZERO));
        }
        // Compass's WindowsChanged comes from a sync too.
        {
            let resync_after = resync_after.clone();
            workspace_names.connect_names_changed(move || resync_after(Duration::ZERO));
        }
        let sync: Rc<dyn Fn(Drained)> = {
            let workspace_names = workspace_names.clone();
            let strip_view_bar = strip_view_bar.clone();
            let (chrome, notify, switcher_ui) =
                (chrome.clone(), notify.clone(), switcher_ui.clone());
            let switcher_was_open = Rc::new(Cell::new(false));
            let input_sources = input_sources.clone();
            let monitor_switch_popup = monitor_switch_popup.clone();
            let shell_rc = shell_rc.clone();
            let (osd_ui, pad_osd_ui, pad_osd_service) =
                (osd_ui.clone(), pad_osd_ui.clone(), pad_osd_service.clone());
            let resync_after = resync_after.clone();
            let gnome_shell = gnome_shell.clone();
            let window_attention = window_attention.clone();
            let brightness_controller = brightness_controller.clone();
            let (clipboard_ui, clipboard_settings, clipboard_consent) = (
                clipboard_ui.clone(),
                clipboard_settings.clone(),
                clipboard_consent.clone(),
            );
            Rc::new(move |drained: Drained| {
                let Drained {
                    results,
                    auth_events,
                    accelerators,
                    menus,
                    background_menus,
                    consent,
                    clipboard_consent: clipboard_consent_update,
                    input_sources: input_source_changes,
                    display_change,
                    close_dialogs: close_dialog_updates,
                    popups,
                    workspace_progress,
                    overview_swipes,
                    aid_switches,
                    dwell_click,
                    pointer_timeouts,
                    tablet,
                    osk: osk_updates,
                    touch_mode,
                    window_near_panel,
                    strip_view,
                    strip_minimap,
                    overview_window_drag,
                    window_attention: attention_updates,
                    dock_overlaps,
                    dock_pressures,
                    clipboard: clipboard_update,
                    clipboard_reveals,
                    osk_gestures,
                    remote_access: remote_access_update,
                    outputs_changed,
                    monitor_switch: monitor_switch_state,
                    resize_popup: resize_popup_update,
                    layout_events,
                } = drained;
                if outputs_changed {
                    brightness_controller.refresh_soon();
                }
                let mut shell = shell.borrow_mut();
                let locked = shell.control.as_ref().is_some_and(|c| c.locked());
                brightness_controller.set_locked(locked);
                let lock_shown = shell
                    .control
                    .as_ref()
                    .is_some_and(|c| c.lock_screen_shown());
                let auth_generation = shell.control.as_ref().map(|c| c.connection_generation());
                let switch_wait = shell.switch_wait.clone();
                let authoritative_lock = shell
                    .control
                    .as_ref()
                    .filter(|c| !c.needs_snapshot())
                    .map(|c| c.locked());
                render_pills(&mut shell);
                workspace_names.set_active(active_workspace_position(&shell));
                if let Some(view) = strip_view {
                    strip_view_bar.set(view);
                }
                strip_minimap_ui.sync(
                    strip_minimap,
                    auth_generation,
                    shell.control.as_ref().map(|c| c.model()),
                );
                // After the model: a swipe's release retimes the switch
                // the model just reported.
                if let Some((position, duration_us)) = workspace_progress {
                    shell.pills.follow(
                        f64::from(position)
                            / f64::from(tuna_shell_control::WORKSPACE_PROGRESS_SCALE),
                        f64::from(duration_us) / 1000.0,
                    );
                }
                if let Some(control) = shell.control.as_ref() {
                    switcher_ui.sync(control.model());
                    // Alt+Tab dismisses the workspace popup as it opens
                    // (windowManager.js:1733).
                    let open = control.model().is_switcher_open();
                    if open && !switcher_was_open.replace(true) {
                        workspace_popup.dismiss();
                    } else if !open {
                        switcher_was_open.set(false);
                    }
                }
                // The switcher's window thumbnails: the compositor draws the
                // windows into the frames, sent whenever they move. The
                // dock's window previews share the list while the switcher
                // has no use for it; they close as it opens.
                let switcher_open = shell
                    .control
                    .as_ref()
                    .is_some_and(|c| c.model().is_switcher_open());
                let mut frames = switcher_ui.thumbnail_frames();
                if frames.is_empty() && !switcher_open && !locked {
                    frames = dock_previews.frames();
                }
                if *last_frames.borrow() != frames {
                    if let Some(control) = shell.control.as_mut() {
                        match control.set_switcher_thumbnails(frames.clone()) {
                            Ok(_) => *last_frames.borrow_mut() = frames,
                            // The socket is full: try again a frame later.
                            Err(e) if is_would_block(&e) => resync_after(Duration::from_millis(16)),
                            Err(_) => {}
                        }
                    }
                }
                let open = shell
                    .control
                    .as_ref()
                    .is_some_and(|c| c.model().is_overview_open());
                // GNOME's per-window source follows the focus window, the
                // overview counting as one more (`_getCurrentWindow`).
                let holder = if open {
                    Some(input_sources::Holder::Overview)
                } else {
                    shell.control.as_ref().and_then(|c| {
                        c.model()
                            .windows()
                            .iter()
                            .find(|w| w.active)
                            .map(|w| input_sources::Holder::Window(w.id))
                    })
                };
                let attention_windows: Vec<window_attention::WindowView> = shell
                    .control
                    .as_ref()
                    .map(|c| {
                        c.model()
                            .windows()
                            .iter()
                            .map(|w| window_attention::WindowView {
                                id: w.id,
                                title: w.title.clone(),
                                app_id: c.model().window_app(w.id),
                                focused: w.active,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                drop(shell);
                // A group toggle belongs to the window it was made in, so
                // before the focus moves on.
                for index in input_source_changes {
                    input_sources.adopt(index);
                }
                input_sources.sync_connection(auth_generation);
                dock_previews.sync(locked, switcher_open, open);
                dock_previews.refresh();
                input_sources.focus(holder);
                for (window, demands_attention, urgent) in attention_updates {
                    dock_previews.set_attention(window, demands_attention || urgent);
                    window_attention.update(window, demands_attention, urgent);
                }
                {
                    // `Shell.WindowTracker`'s app: its desktop entry, else
                    // the window-backed app (generic policy).
                    let apps = chrome_apps.get();
                    window_attention.sync(&attention_windows, &|app_id| {
                        let entry = app_id.and_then(|id| providers::window_entry(&apps, id));
                        window_attention::Source {
                            name: close_dialog::app_name(
                                entry.map(|entry| entry.name.as_str()),
                                app_id,
                            ),
                            icon: entry
                                .and_then(|entry| entry.icon.clone())
                                .unwrap_or_else(|| "application-x-executable".to_owned()),
                            desktop_id: entry.map(|entry| entry.app_id.clone()).unwrap_or_default(),
                        }
                    });
                }
                // No banners while locked (GNOME's lock screen session
                // mode); the lock screen lists what arrives instead.
                notify.set_locked(locked);
                if locked {
                    notify.release_focus();
                    release_panel_focus(&panel_focus_window, &panel_focus_held);
                }
                ibus_properties.sync_lock();
                if let Some(touch_mode) = touch_mode {
                    lock_ui.set_touch_mode(touch_mode);
                }
                if let Some((can_switch, has_builtin, current)) = monitor_switch_state {
                    monitor_switch_popup.set_monitors(can_switch, has_builtin, current);
                }
                lock_ui.sync_connection_generation(auth_generation);
                if let Some(locked) = authoritative_lock {
                    lock_ui.sync(locked);
                    polkit_agent.set_limited(lock_ui.parental_limit());
                    polkit_agent.set_locked(locked);
                    lock_ui.resume_verification();
                    if switch_wait.confirmed(locked) {
                        user_switch::goto_login_session();
                    }
                }
                // GNOME runs automount and autorun only in the `user`
                // session mode, never under the lock screen.
                if let Some(media) = removable_media.as_ref() {
                    media.sync_lock(authoritative_lock);
                }
                // Thunderbolt devices enrol only in an unlocked session.
                thunderbolt.sync_lock(authoritative_lock);
                // A lock closes the screenshot UI and drops its frozen screen.
                screenshot_ui.sync_lock(authoritative_lock);
                color_picker.sync_lock(authoritative_lock);
                // The keyring's prompts work only in an unlocked session
                // (keyring.js `enable`/`disable` by session mode).
                keyring_prompter.sync_lock(authoritative_lock);
                // Share confirmations too.
                share_prompter.sync_lock(authoritative_lock);
                // Active once the curtain has landed, as gnome-shell's
                // `_lockScreenShown`: gnome-settings-daemon blanks the
                // screen on ActiveChanged(true), which mid-slide would
                // freeze the curtain off screen. Each confirmed unlock
                // wakes the screen first, as `_continueDeactivate` does.
                screensaver.sync(authoritative_lock, lock_shown);
                // The session keyboard never shows over the lock screen.
                osk.set_locked(locked);
                for update in osk_updates {
                    match update {
                        OskUpdate::State(focus, show, touch_auto) => {
                            osk.update(focus, show, touch_auto);
                        }
                        OskUpdate::HidePanel => osk.hide_panel(),
                        OskUpdate::AutoShift(shift) => osk.auto_shift(shift),
                    }
                }
                for phase in osk_gestures {
                    osk.gesture(phase);
                }
                if locked {
                    shortcut_consent.dismiss();
                    clipboard_consent.dismiss();
                } else {
                    if let Some(request) = consent {
                        shortcut_consent.sync(request);
                    }
                    if let Some(request) = clipboard_consent_update {
                        clipboard_consent.sync(request);
                    }
                }
                // Compass's WindowsChanged, once per batch (#1687).
                gnome_shell.sync_compass_windows();
                if locked {
                    display_change_dialog.close();
                } else if let Some(secs) = display_change {
                    display_change_dialog.show(secs);
                }
                // A new connection replays what is still shown.
                close_dialogs.sync_connection(auth_generation);
                if locked {
                    close_dialogs.hide_all();
                } else {
                    let apps = chrome_apps.get();
                    close_dialogs.apply(close_dialog_updates, |request| {
                        let app_id = shell_rc
                            .borrow()
                            .control
                            .as_ref()
                            .and_then(|c| c.model().window_app(request.window))
                            .or_else(|| request.app_id.clone());
                        let app_id = app_id.as_deref();
                        let entry = app_id.and_then(|id| providers::window_entry(&apps, id));
                        close_dialog::app_name(entry.map(|entry| entry.name.as_str()), app_id)
                    });
                }
                // A new connection replays the popup only while it shows.
                if resize_popup_generation.replace(auth_generation) != auth_generation || locked {
                    resize_popup_ui.set(None);
                }
                if let Some(popup) = resize_popup_update.filter(|_| !locked) {
                    resize_popup_ui.set(popup.as_ref());
                }
                // The tour goes on with what the user did.
                let apps_shown = overview::OverviewUi::shows_apps(&overview_ui);
                let tour_desktop = shell_rc
                    .borrow()
                    .control
                    .as_ref()
                    .map(|c| tour_desktop(c.model(), apps_shown));
                if let Some(desktop) = tour_desktop {
                    layout_tour.observe(desktop);
                }
                layout_tour.set_locked(locked);
                layout_tour.handle(layout_events);
                layout_tour.command_results(&results);
                // GNOME's remote access indicators: a new connection
                // replays the grants still active.
                remote_access.sync_connection(auth_generation);
                if let Some(handles) = remote_access_update {
                    remote_access.update(&handles);
                }
                if locked {
                    pad_osd_ui.close();
                }
                for request in tablet {
                    match request {
                        TabletUi::Osd {
                            connector,
                            icon,
                            label,
                        } => osd_ui.show_on(
                            &osd::OsdRequest {
                                icon: Some(icon),
                                label: (!label.is_empty()).then_some(label),
                                ..Default::default()
                            },
                            connector.as_deref(),
                        ),
                        // The lock screen holds the keyboard: no modal OSD
                        // over it, and the compositor learns it closed.
                        TabletUi::ShowPad(info) if locked => pad_osd_ui.refuse(info.pad),
                        TabletUi::ShowPad(info) => pad_osd_ui.show(*info),
                        TabletUi::Labels { pad, labels } => pad_osd_ui.labels(pad, labels),
                        TabletUi::Input { pad, event } => pad_osd_ui.input(pad, event),
                        TabletUi::Close(pad) => pad_osd_ui.close_pad(pad),
                    }
                }
                for (action, time, mode, released) in accelerators {
                    if released {
                        gnome_shell.accelerator_deactivated(action, time, mode);
                    } else {
                        gnome_shell.accelerator_activated(action, time, mode);
                    }
                }
                for request in menus {
                    window_menu.open(&request);
                }
                // The wallpaper's menu is no business of the lock screen.
                if !locked {
                    for request in &background_menus {
                        background_menu::show(
                            &window_menu,
                            request,
                            Rc::new(background_menu::open_panel),
                        );
                    }
                }
                for (index, count) in popups {
                    workspace_popup.display(index, count);
                }
                for (aid, enabled) in aid_switches {
                    kbd_a11y_dialog.switched(aid, enabled, locked);
                }
                if let Some(click) = dwell_click {
                    dwell_chooser.set_click_type(click);
                }
                for (kind, duration_ms, clicked, x, y) in pointer_timeouts {
                    pointer_a11y::on_timeout(&pie_timer, kind, duration_ms, clicked, x, y);
                }
                if locked {
                    kbd_a11y_dialog.dismiss();
                }
                // Conversation steps first: a step and the result ending its
                // conversation can arrive in one drain, in that order.
                for (request, service, event) in auth_events {
                    lock_ui.auth_event(request, service, &event);
                }
                for (id, applied) in results {
                    // Receipt of Applied precedes the runtime manager replacement.
                    media_keys::trace(
                        "control-ack-not-runtime-application",
                        serde_json::json!({
                            "request_id": id, "applied": applied,
                        }),
                        locked,
                    );
                    lock_ui.command_result(id, applied);
                    switch_wait.answered(id, applied);
                    pad_osd_service.command_result(id, applied);
                    // The compositor installs a grab table before it answers.
                    gnome_shell.command_result(id, applied);
                }
                // The bar goes see-through and Activities shows as checked
                // while the overview is open, as GNOME draws them; it is a
                // toggle button (panel.js), pressed while the overview is open.
                let was_blurred = panel_window.has_css_class("tuna-blur");
                if open {
                    panel_window.add_css_class("overview");
                    activities_button.add_css_class("checked");
                } else {
                    panel_window.remove_css_class("overview");
                    activities_button.remove_css_class("checked");
                }
                shell_blur.set_overview(open);
                panel_fade_loop.set_overview(open, was_blurred);
                if let Some(near) = window_near_panel {
                    shell_blur.set_window_near_panel(near);
                }
                // Blur my Shell's applications: the compositor blurs these
                // windows behind as a whole, sent again on each connection.
                {
                    let want = shell_blur.window_blur();
                    if let Ok(mut shell) = shell_rc.try_borrow_mut() {
                        if let Some(control) = shell.control.as_mut() {
                            let key = (control.connection_generation(), want.clone());
                            if blur_windows_sent.borrow().as_ref() != Some(&key)
                                && control
                                    .set_blur_windows(want.apps, want.all, want.except)
                                    .is_ok()
                            {
                                *blur_windows_sent.borrow_mut() = Some(key);
                            }
                            let style = shell_blur.blur_style();
                            let key = (control.connection_generation(), style);
                            if blur_style_sent.get() != Some(key)
                                && control.set_blur_style(style.0, style.1).is_ok()
                            {
                                blur_style_sent.set(Some(key));
                            }
                            // Its colour, noise and saturation.
                            let key = (control.connection_generation(), shell_blur.blur_effects());
                            if blur_effects_sent.get() != Some(key)
                                && control.set_blur_effects(key.1).is_ok()
                            {
                                blur_effects_sent.set(Some(key));
                            }
                            // Each part's own pipeline.
                            let key = (control.connection_generation(), shell_blur.part_styles());
                            if blur_parts_sent.borrow().as_ref() != Some(&key) {
                                let sent = key
                                    .1
                                    .iter()
                                    .all(|style| control.set_blur_part_style(*style).is_ok());
                                if sent {
                                    *blur_parts_sent.borrow_mut() = Some(key);
                                }
                            }
                            // Where its refraction looks up the backdrop,
                            // sent as the static blur is.
                            let key = (
                                control.connection_generation(),
                                shell_blur.refraction_sampling(),
                            );
                            if refraction_sampling_sent.get() != Some(key)
                                && control.send_feature(&key.1).is_ok()
                            {
                                refraction_sampling_sent.set(Some(key));
                            }
                            // How its refraction's glass is shaped, the
                            // same way.
                            let key = (
                                control.connection_generation(),
                                shell_blur.refraction_shape(),
                            );
                            if refraction_shape_sent.get() != Some(key)
                                && control.send_feature(&key.1).is_ok()
                            {
                                refraction_shape_sent.set(Some(key));
                            }
                            // How its refraction lights the glass, the
                            // same way.
                            let key = (
                                control.connection_generation(),
                                shell_blur.refraction_lighting(),
                            );
                            if refraction_lighting_sent.get() != Some(key)
                                && control.send_feature(&key.1).is_ok()
                            {
                                refraction_lighting_sent.set(Some(key));
                            }
                            // Its static blur. A compositor without the
                            // feature is sent nothing and blurs live; one
                            // that has not listed its features yet
                            // (`WouldBlock`) is asked again next time.
                            let key = (control.connection_generation(), shell_blur.static_blur());
                            if static_blur_sent.get() != Some(key)
                                && control.send_feature(&key.1).is_ok()
                            {
                                static_blur_sent.set(Some(key));
                            }
                            // Whether blurred windows stay so in the overview,
                            // sent as the static blur is.
                            let key = (
                                control.connection_generation(),
                                shell_blur.overview_window_blur(),
                            );
                            if overview_window_blur_sent.get() != Some(key)
                                && control.send_feature(&key.1).is_ok()
                            {
                                overview_window_blur_sent.set(Some(key));
                            }
                            // Blur my Shell's overview: the compositor
                            // blurs the wallpaper behind the overview.
                            let key = (control.connection_generation(), shell_blur.overview_blur());
                            if overview_blur_sent.get() != Some(key)
                                && control.set_overview_blur(key.1).is_ok()
                            {
                                overview_blur_sent.set(Some(key));
                            }
                            // Its lockscreen's colour, noise and luminosity,
                            // sent as the static blur is.
                            let key = (control.connection_generation(), shell_blur.lock_effects());
                            if lock_effects_sent.get() != Some(key)
                                && control.send_feature(&key.1).is_ok()
                            {
                                lock_effects_sent.set(Some(key));
                            }
                            // Its lockscreen: the lock background's look,
                            // while locked too.
                            let key = (control.connection_generation(), shell_blur.lock_blur());
                            if lock_blur_sent.get() != Some(key)
                                && control.set_lock_blur(key.1).is_ok()
                            {
                                lock_blur_sent.set(Some(key));
                            }
                        }
                    }
                }
                if let Some(dragging) = overview_window_drag {
                    overview::OverviewUi::set_window_drag(&overview_ui, dragging);
                }
                activities_button.update_state(&[gtk::accessible::State::Pressed(if open {
                    gtk::AccessibleTristate::True
                } else {
                    gtk::AccessibleTristate::False
                })]);
                overview::OverviewUi::set_open(&overview_ui, open);
                for (output, overlap) in dock_overlaps {
                    overview_ui.borrow().set_dock_overlap(output, overlap);
                }
                for output in dock_pressures {
                    overview_ui.borrow().dock_pressure(&output);
                }
                if let Some((current, items)) = clipboard_update {
                    clipboard_ui.update(current, items);
                }
                for (id, text) in clipboard_reveals {
                    clipboard_ui.revealed(id, text.into_text());
                }
                // The clipboard history's settings, sent again on each
                // connection (#1556).
                if let Ok(mut shell) = shell_rc.try_borrow_mut() {
                    if let Some(control) = shell.control.as_mut() {
                        let wire = clipboard::wire_settings(clipboard_settings.as_ref());
                        let key = (control.connection_generation(), wire);
                        if clipboard_sent.get() != Some(key)
                            && control
                                .set_clipboard_history(wire.0, wire.1, wire.2, wire.3)
                                .is_ok()
                        {
                            clipboard_sent.set(Some(key));
                        }
                        let (allowed, denied) = clipboard_consent.clients();
                        let clients_key = (control.connection_generation(), allowed, denied);
                        if clipboard_clients_sent.borrow().as_ref() != Some(&clients_key)
                            && control
                                .set_clipboard_history_clients(
                                    clients_key.1.clone(),
                                    clients_key.2.clone(),
                                )
                                .is_ok()
                        {
                            *clipboard_clients_sent.borrow_mut() = Some(clients_key);
                        }
                    }
                }
                // Dash to Dock's pressure barrier, sent again on each
                // connection.
                if let Ok(mut shell) = shell_rc.try_borrow_mut() {
                    if let Some(control) = shell.control.as_mut() {
                        let key = (
                            control.connection_generation(),
                            overview_ui.borrow().dock_pressure_threshold(),
                        );
                        if dock_pressure_sent.get() != Some(key)
                            && control.set_dock_pressure(key.1).is_ok()
                        {
                            dock_pressure_sent.set(Some(key));
                        }
                        send_activities_bounds(control, &activities_button, &activities_sent);
                    }
                }
                // After the open state: a release that opened or closed the
                // overview has already reached the grid.
                for (state, settle_us) in overview_swipes {
                    overview::OverviewUi::follow_swipe(
                        &overview_ui,
                        f64::from(state) / f64::from(tuna_shell_control::OVERVIEW_STATE_SCALE),
                        settle_us.map(|us| f64::from(us) / 1000.0),
                    );
                }
                if open != last_open.replace(open) {
                    // Panel focus follows the overview: opening hands the
                    // keyboard over; closing releases a hold that never won
                    // it (the overview kept the keyboard), while a hold the
                    // bar actually won survives.
                    if open || !panel_focus_window.is_active() {
                        release_panel_focus(&panel_focus_window, &panel_focus_held);
                    }
                }
                // GNOME's preview chrome over the compositor's previews.
                let shell = shell_rc.borrow();
                if let Some(control) = shell.control.as_ref() {
                    let (previews, hovered) = control.overview_previews();
                    let model = control.model();
                    let apps = chrome_apps.get();
                    let lookup = |id: u64| {
                        let window = model.windows().iter().find(|w| w.id == id)?;
                        let app_id = model.window_app(id);
                        let entry = app_id
                            .as_deref()
                            .and_then(|app| providers::window_entry(&apps, app));
                        let icon = entry
                            .and_then(|entry| entry.icon.clone())
                            .or_else(|| {
                                entry
                                    .is_none()
                                    .then(|| {
                                        window.icon.clone().filter(|icon| usable_window_icon(icon))
                                    })
                                    .flatten()
                            })
                            .map(|icon| -> gio::Icon {
                                if icon.starts_with('/') {
                                    gio::FileIcon::new(&gio::File::for_path(&icon)).upcast()
                                } else {
                                    gio::ThemedIcon::new(&icon).upcast()
                                }
                            })
                            .unwrap_or_else(|| {
                                gio::ThemedIcon::new("application-x-executable").upcast()
                            });
                        Some(preview_chrome::PreviewWindow {
                            title: window.title.clone(),
                            icon,
                        })
                    };
                    chrome.update(previews, hovered, &lookup);
                }
            })
        };
        *resync.borrow_mut() = Some({
            let sync = sync.clone();
            Rc::new(move || sync(Drained::default()))
        });
        {
            let sync = sync.clone();
            switcher_ui.on_frame(move || sync(Drained::default()));
        }
        // The overview's dash and preview chrome look icons up in the app
        // list and the icon theme.
        {
            let resync_after = resync_after.clone();
            apps.connect_changed(move || {
                chrome.forget_windows();
                resync_after(Duration::ZERO);
            });
        }
        if let Some(display) = gtk::gdk::Display::default() {
            let resync_after = resync_after.clone();
            gtk::IconTheme::for_display(&display).connect_changed(move |_| {
                resync_after(Duration::ZERO);
            });
        }
        // GTK can learn of a plugged monitor after the compositor's frame
        // that reported it, and an idle compositor sends no other: the
        // docks place again when GTK's monitor list changes.
        if let Some(display) = gtk::gdk::Display::default() {
            let resync_after = resync_after.clone();
            display.monitors().connect_items_changed(move |_, _, _, _| {
                resync_after(Duration::ZERO);
            });
        }
        sync(Drained::default());
        // Every frame the socket holds, then what the connection is now.
        let pump = {
            let (shell, notify, sync, gnome_shell) = (
                shell_rc.clone(),
                notify.clone(),
                sync.clone(),
                gnome_shell.clone(),
            );
            move || {
                let mut drained = Drained::default();
                let mut shell = shell.borrow_mut();
                let Some(control) = shell.control.as_mut() else {
                    return Link::Lost;
                };
                let (before, was_closed) = (control.connection_generation(), control.is_closed());
                let (handled, usable) = drain(control, &notify, &mut drained);
                let (generation, closed) = (control.connection_generation(), control.is_closed());
                let link = if closed {
                    Link::Redial
                } else if usable {
                    Link::Open {
                        generation,
                        fd: control.as_raw_fd(),
                    }
                } else {
                    Link::Lost
                };
                drop(shell);
                // A hang-up or a redial changes what the views may trust
                // (lock authority, input-method admission) without a frame.
                if closed {
                    gnome_shell.release_replies();
                } else {
                    // A send may have redialed between pump calls already.
                    gnome_shell.control_changed(Some(generation));
                }
                if handled || generation != before || closed != was_closed {
                    sync(drained);
                }
                link
            }
        };
        // One readability watch on the current stream. A redial (a poll
        // after the compositor hung up, or a send that met a dead peer)
        // replaces the stream and its descriptor: the old watch ends and
        // the new stream gets its own. While the compositor is gone, a
        // one-shot timeout redials on the client's spacing. The watch
        // lives as long as the shell.
        let watched: Rc<Cell<Option<u64>>> = Rc::default();
        let redial_pending: Rc<Cell<bool>> = Rc::default();
        let tend = Rc::new(RefCell::new(None::<Rc<dyn Fn(Link)>>));
        let pump: Rc<dyn Fn() -> Link> = Rc::new(pump);
        *tend.borrow_mut() = Some({
            let (pump, tend) = (pump.clone(), tend.clone());
            Rc::new(move |link: Link| match link {
                Link::Open { generation, fd } => {
                    if watched.replace(Some(generation)) == Some(generation) {
                        return;
                    }
                    let (pump, tend, watched) = (pump.clone(), tend.clone(), watched.clone());
                    let hangup = glib::IOCondition::HUP | glib::IOCondition::ERR;
                    fd_watch::add_local(fd, glib::IOCondition::IN | hangup, move |_, condition| {
                        if watched.get() != Some(generation) {
                            // A newer stream has its own watch.
                            return glib::ControlFlow::Break;
                        }
                        let link = pump();
                        if matches!(link, Link::Open { generation: now, .. } if now == generation) {
                            if !condition.intersects(hangup) {
                                return glib::ControlFlow::Continue;
                            }
                            eprintln!("tuna-shell-gtk: control error: the socket hung up");
                            watched.set(None);
                            return glib::ControlFlow::Break;
                        }
                        watched.set(None);
                        let next = tend.borrow().clone();
                        if let Some(next) = next {
                            next(link);
                        }
                        glib::ControlFlow::Break
                    });
                }
                Link::Redial => {
                    watched.set(None);
                    if redial_pending.replace(true) {
                        return;
                    }
                    let (pump, tend, pending) =
                        (pump.clone(), tend.clone(), redial_pending.clone());
                    glib::timeout_add_local_once(
                        tuna_shell_host::control::REDIAL_INTERVAL,
                        move || {
                            pending.set(false);
                            let link = pump();
                            let next = tend.borrow().clone();
                            if let Some(next) = next {
                                next(link);
                            }
                        },
                    );
                }
                Link::Lost => watched.set(None),
            })
        });
        // The handshake may have read frames past the first snapshot: the
        // socket will not report those as readable.
        let link = pump();
        let first = tend.borrow().clone();
        if let Some(first) = first {
            first(link);
        }
    }

    // GNOME's `startup-complete` welcome dialog (main.js
    // `_handleShowWelcomeScreen`), once the panel is up.
    {
        let app = app.clone();
        let shell = shell.clone();
        glib::idle_add_local_once(move || {
            let hide_overview: Rc<dyn Fn()> = Rc::new(move || {
                if let Some(control) = shell.borrow_mut().control.as_mut() {
                    if control.model().is_overview_open() {
                        let _ = control.toggle_overview();
                    }
                }
            });
            welcome::handle_startup(
                app.upcast_ref(),
                settings(SHELL_SCHEMA).as_ref(),
                shell_dbus::SHELL_VERSION,
                hide_overview,
                whole_tour,
            );
        });
    }

    window.present();
}

fn usable_window_icon(icon: &str) -> bool {
    if icon.starts_with('/') {
        std::path::Path::new(icon).is_file()
    } else {
        gtk::gdk::Display::default().is_some_and(|d| gtk::IconTheme::for_display(&d).has_icon(icon))
    }
}

fn main() -> glib::ExitCode {
    // Before GTK: these must work with no display (#1622).
    match cli::parse(std::env::args().skip(1)) {
        cli::Invocation::Run => {}
        cli::Invocation::Help => {
            print!("{}", cli::usage());
            return glib::ExitCode::SUCCESS;
        }
        cli::Invocation::Version => {
            println!("tuna-shell-gtk {}", release_version());
            return glib::ExitCode::SUCCESS;
        }
        // D-Bus activation of org.kde.StatusNotifierWatcher before the shell
        // runs (share/dbus-1/services): keep item registrations until the
        // shell takes the name over, then exit.
        cli::Invocation::StatusNotifierWatcher => {
            let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
            if !tuna_shell_host::watcher::early_watcher_wanted(desktop.as_deref()) {
                return glib::ExitCode::SUCCESS;
            }
            return match tuna_shell_host::watcher::serve_until_replaced(
                None,
                std::time::Duration::from_secs(10),
            ) {
                Ok(_) => glib::ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("tuna-shell-gtk: status notifier watcher: {err}");
                    glib::ExitCode::FAILURE
                }
            };
        }
        cli::Invocation::Unknown(arg) => {
            eprintln!("tuna-shell-gtk: unknown option {arg:?}; see tuna-shell-gtk --help");
            return glib::ExitCode::from(2);
        }
    }
    glib::set_prgname(Some("tuna-shell-gtk"));
    // GTK and libadwaita must not block startup on portal activation.
    portal_opt_out::disable();
    // Before any window is realized, so GSK's first renderer follows it.
    // Without a display every widget `build` makes would crash in GTK's
    // style code (#1622): stop here instead.
    if gtk::init().is_err() {
        let var = |name| std::env::var(name).ok();
        eprintln!(
            "{}",
            cli::no_display_message(var("WAYLAND_DISPLAY").as_deref(), var("DISPLAY").as_deref())
        );
        return glib::ExitCode::FAILURE;
    }
    if let Some(display) = gtk::gdk::Display::default() {
        renderer::prefer_cairo_on_software_gl(&display);
    }
    let app = adw::Application::builder()
        .application_id("org.tuna.Shell")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    // GApplication's RUN_FIRST startup handler completes GTK/libadwaita's
    // VFS initialization before this worker can construct dconf settings.
    // Otherwise GTK can own the VFS once-init and wait for GIO's module
    // mutex while dconf owns that mutex and waits for the same VFS once-init.
    app.connect_startup(privacy_portal::start);
    app.connect_activate(build);
    let code = app.run_with_args::<&str>(&[]);
    if run_dialog::restart_requested() {
        // The compositor starts the shell again at once (supervise.rs).
        return glib::ExitCode::from(tuna_shell_control::SHELL_RESTART_EXIT_CODE as u8);
    }
    code
}

#[cfg(test)]
mod qs_grid_tests {
    use super::*;

    #[test]
    fn configured_layout_reorders_known_items_and_appends_unknown_items() {
        let registered = [
            "wifi",
            "night-light",
            "dark-style",
            "extension:example:toggle",
        ]
        .map(str::to_owned);
        let configured = ["dark-style", "wifi", "removed-item"].map(str::to_owned);
        let hidden = ["night-light"].map(str::to_owned);

        assert_eq!(
            quick_settings_order(&registered, &configured, &hidden),
            ["dark-style", "wifi", "extension:example:toggle"]
        );
    }

    #[test]
    fn stored_layout_applies_only_while_editable() {
        let registered = [
            "wifi".to_owned(),
            "night-light".to_owned(),
            "dark-style".to_owned(),
            extensions::toggle_id("org.example.Two", "first"),
            extensions::toggle_id("org.example.Two", "second"),
        ];
        let layout = ["dark-style", "wifi", "removed-item"].map(str::to_owned);
        let hidden = ["night-light"].map(str::to_owned);

        assert_eq!(
            quick_settings_grid_ids(&registered, false, &layout, &hidden),
            registered,
            "editing off is the fixed grid"
        );
        assert_eq!(
            quick_settings_grid_ids(&registered, true, &layout, &hidden),
            [
                "dark-style",
                "wifi",
                "extension:org.example.Two:first",
                "extension:org.example.Two:second",
            ],
            "unlisted toggles append, and both of one extension's survive"
        );
    }

    /// Toggles whose categories interleave, as the shipped ones do.
    fn interleaved() -> Vec<(String, &'static str)> {
        [
            ("wifi", "Connectivity"),
            ("bluetooth", "Connectivity"),
            ("printers", "Device"),
            ("mobile-network", "Connectivity"),
            ("ext", "Personalization"),
        ]
        .map(|(id, category)| (id.to_owned(), category))
        .to_vec()
    }

    #[test]
    fn a_move_steps_over_other_categories() {
        let toggles = interleaved();
        let down = quick_settings_move(&toggles, &[], "bluetooth", QsMove::Down).unwrap();
        assert_eq!(
            down,
            ["wifi", "mobile-network", "printers", "bluetooth", "ext"]
        );
        let up = quick_settings_move(&toggles, &down, "bluetooth", QsMove::Up).unwrap();
        assert_eq!(
            up,
            ["wifi", "bluetooth", "printers", "mobile-network", "ext"]
        );
    }

    #[test]
    fn a_move_keeps_an_absent_toggles_place() {
        let mut toggles = interleaved();
        let ext = toggles.pop().unwrap();
        let stored = ["ext", "wifi", "bluetooth", "printers", "mobile-network"].map(str::to_owned);
        let saved = quick_settings_move(&toggles, &stored, "bluetooth", QsMove::Up).unwrap();
        assert_eq!(
            saved,
            ["ext", "bluetooth", "wifi", "printers", "mobile-network"]
        );
        toggles.push(ext);
        let registered: Vec<_> = toggles.into_iter().map(|(id, _)| id).collect();
        assert_eq!(quick_settings_order(&registered, &saved, &[]), saved);
    }

    #[test]
    fn a_move_past_the_end_of_a_category_changes_nothing() {
        let toggles = interleaved();
        for (id, direction) in [
            ("wifi", QsMove::Up),
            ("mobile-network", QsMove::Down),
            ("printers", QsMove::Up),
            ("printers", QsMove::Down),
            ("absent", QsMove::Down),
        ] {
            assert_eq!(quick_settings_move(&toggles, &[], id, direction), None);
        }
    }

    /// A grid of plain Device toggles over fixture settings, with
    /// editing on.
    struct EditorFixture {
        _settings: crate::test_settings::SettingsFixture,
        settings: gio::Settings,
        panel: gtk::Popover,
        grid: Rc<QsGrid>,
        tiles: Vec<services::Tile>,
    }

    impl EditorFixture {
        fn new(toggles: &[(&str, &str)]) -> Self {
            let fixture = crate::test_settings::SettingsFixture::new(include_str!(
                "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
            ));
            let settings = fixture.settings("org.tuna.shell.quick-settings");
            settings.set_boolean("editable", true).unwrap();
            let panel = gtk::Popover::new();
            let grid = QsGrid::new(&panel, Some(settings.clone()));
            let mut this = Self {
                _settings: fixture,
                settings,
                panel,
                grid,
                tiles: Vec::new(),
            };
            for (id, title) in toggles {
                this.add(id, "Device", title, None);
            }
            this
        }

        fn add(&mut self, id: &str, category: &'static str, title: &str, menu: Option<&QsMenu>) {
            let tile = match menu {
                Some(menu) => qs_menu_tile("night-light-symbolic", title, None, menu),
                None => qs_tile("night-light-symbolic", title, None),
            };
            self.grid.add(id, category, title, &tile, menu);
            self.tiles.push(tile);
        }

        /// The editor's rows: title, whether checked, and the row.
        fn rows(&self) -> Vec<(String, bool, gtk::Widget)> {
            std::iter::successors(self.grid.editor.first_child(), |row| row.next_sibling())
                .filter_map(|row| {
                    let check = row.first_child().and_downcast::<gtk::CheckButton>()?;
                    Some((check.label()?.to_string(), check.is_active(), row))
                })
                .collect()
        }

        fn titles(&self) -> Vec<String> {
            self.rows().into_iter().map(|(title, ..)| title).collect()
        }

        /// Toggle `title`'s Move up or Move down button.
        fn button(&self, title: &str, label: &str) -> gtk::Button {
            let (.., row) = self
                .rows()
                .into_iter()
                .find(|(other, ..)| other == title)
                .unwrap_or_else(|| panic!("no {title} row in the editor"));
            std::iter::successors(row.first_child(), |child| child.next_sibling())
                .filter_map(|child| child.downcast::<gtk::Button>().ok())
                .find(|button| button.label().as_deref() == Some(label))
                .unwrap_or_else(|| panic!("no {label} button for {title}"))
        }

        fn layout(&self) -> String {
            self.settings.strv("layout").join(Some(",")).to_string()
        }

        fn dimmed(&self) -> bool {
            self.panel.has_css_class(QS_DIMMED)
        }
    }

    /// Let GTK paint: it moves the focus off a removed widget, and lays
    /// a moved row out, only in a frame.
    fn paint() {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(200);
        while std::time::Instant::now() < until {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    fn focus(window: &gtk::Window) -> gtk::Widget {
        paint();
        gtk::prelude::GtkWindowExt::focus(window).expect("the keyboard focus was lost")
    }

    /// Moving a toggle keeps the keyboard focus on the same toggle's same
    /// button, to the end of its group and back, and keeps it in view.
    fn editor_move_keeps_the_keyboard_focus() {
        let fixture = EditorFixture::new(&[("a", "A"), ("b", "B"), ("c", "C"), ("d", "D")]);
        fixture.grid.open_editor();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&fixture.grid.editor)
            .build();
        // About two rows high.
        let window = gtk::Window::builder()
            .child(&scroll)
            .default_height(90)
            .build();
        window.present();
        let focused = |label: &str| {
            let focus = focus(&window).downcast::<gtk::Button>().unwrap();
            assert_eq!(focus, fixture.button("A", label));
            // GTK animates the scroll there.
            let in_view = || {
                let bounds = focus.compute_bounds(&scroll).unwrap();
                bounds.y() >= 0.0 && bounds.y() + bounds.height() <= scroll.height() as f32
            };
            assert!(
                (0..10).any(|_| in_view() || {
                    paint();
                    false
                }),
                "{label} was moved out of view"
            );
            focus
        };

        // A's Move down, from the first row to the last.
        assert!(fixture.button("A", "Move down").grab_focus());
        for expected in ["b,a,c,d", "b,c,a,d", "b,c,d,a"] {
            focused("Move down").emit_clicked();
            assert_eq!(
                fixture.layout(),
                expected,
                "the focus left the moved toggle"
            );
        }
        // Then its Move up, back to the first.
        focused("Move down");
        assert!(fixture.button("A", "Move up").grab_focus());
        for expected in ["b,c,a,d", "b,a,c,d", "a,b,c,d"] {
            focused("Move up").emit_clicked();
            assert_eq!(
                fixture.layout(),
                expected,
                "the focus left the moved toggle"
            );
        }
        focused("Move up");
        window.destroy();
    }

    /// A Move button with nowhere to go is announced and drawn as
    /// unavailable, and still takes the keyboard focus.
    fn editor_marks_moves_with_nowhere_to_go() {
        let mut fixture = EditorFixture::new(&[("a", "A"), ("b", "B")]);
        fixture.add("dnd", "Privacy", "DND", None);
        fixture.grid.open_editor();
        let available = |title: &str| {
            ["Move up", "Move down"].map(|label| {
                let button = fixture.button(title, label);
                assert!(button.is_sensitive(), "{title}'s {label} cannot take focus");
                let marked = button.has_css_class("qs-move-unavailable");
                assert_eq!(
                    gtk::test_accessible_has_state(&button, gtk::AccessibleState::Disabled),
                    marked,
                    "{title}'s {label} looks and reads differently"
                );
                !marked
            })
        };
        assert_eq!(available("A"), [false, true]);
        assert_eq!(available("B"), [true, false]);
        assert_eq!(available("DND"), [false, false], "a group of one");
        fixture.button("DND", "Move up").emit_clicked();
        fixture.button("A", "Move up").emit_clicked();
        assert_eq!(fixture.layout(), "", "an unavailable move saved a layout");
        fixture.button("A", "Move down").emit_clicked();
        assert_eq!(available("A"), [true, false]);
        assert_eq!(available("B"), [false, true]);
    }

    /// The editor opens with every menu closed, in the grid and out of
    /// it, so its panel is not dimmed.
    fn editor_opens_with_every_menu_closed() {
        let mut fixture = EditorFixture::new(&[]);
        let wifi = QsMenu::new("network-wireless-symbolic", "Wi-Fi");
        fixture.add("wifi", "Connectivity", "Wi-Fi", Some(&wifi));
        let sound = QsMenu::new("audio-headphones-symbolic", "Sound Output");
        fixture.grid.add_panel_menu(&sound.revealer);
        for menu in [&wifi, &sound] {
            menu.revealer.set_visible(true);
        }
        assert!(fixture.dimmed());
        fixture.grid.edit_button.emit_clicked();
        assert!(fixture.grid.editor.get_visible());
        for menu in [&wifi, &sound] {
            assert!(!menu.revealer.get_visible(), "a menu outlived the grid");
        }
        assert!(!fixture.dimmed(), "the editor opened dimmed");
    }

    /// A toggle that leaves the grid, hidden by the user or because its
    /// service went away, takes its open menu with it.
    fn a_toggle_leaving_the_grid_closes_its_menu() {
        let mut fixture = EditorFixture::new(&[]);
        let wifi = QsMenu::new("network-wireless-symbolic", "Wi-Fi");
        fixture.add("wifi", "Connectivity", "Wi-Fi", Some(&wifi));
        let hide = |hidden: &[&str]| fixture.settings.set_strv("hidden", hidden).unwrap();

        wifi.revealer.set_visible(true);
        assert!(fixture.dimmed());
        hide(&["wifi"]);
        assert!(!wifi.revealer.get_visible(), "hidden, with its menu open");
        assert!(!fixture.dimmed(), "a hidden toggle's menu dims the panel");
        hide(&[]);
        assert!(!wifi.revealer.get_visible());

        wifi.revealer.set_visible(true);
        assert!(fixture.dimmed());
        fixture.tiles[0].present(false);
        assert!(!wifi.revealer.get_visible(), "absent, with its menu open");
        assert!(!fixture.dimmed(), "an absent toggle's menu dims the panel");
    }

    /// The open editor follows extension toggles that come and go and
    /// settings changed elsewhere, and keeps the keyboard focus.
    fn open_editor_follows_toggles_and_settings() {
        let mut fixture = EditorFixture::new(&[("a", "A"), ("b", "B"), ("c", "C")]);
        fixture.grid.open_editor();
        let window = gtk::Window::builder().child(&fixture.grid.editor).build();
        window.present();
        let b_down = fixture.button("B", "Move down");
        assert!(b_down.grab_focus());

        fixture.add("extension:e:1", "Personalization", "One", None);
        fixture.add("extension:e:2", "Personalization", "Two", None);
        assert_eq!(fixture.titles(), ["A", "B", "C", "One", "Two"]);
        assert_eq!(focus(&window), b_down, "a new toggle took the focus");

        fixture.settings.set_strv("layout", ["c", "b"]).unwrap();
        fixture.settings.set_strv("hidden", ["a"]).unwrap();
        assert_eq!(fixture.titles(), ["C", "B", "A", "One", "Two"]);
        let checked: Vec<_> = fixture.rows().iter().map(|(_, on, _)| *on).collect();
        assert_eq!(checked, [true, true, false, true, true]);
        assert_eq!(focus(&window), b_down, "a settings change took the focus");

        // The user's own check keeps the focus too, and is saved.
        let check = b_down.parent().unwrap().first_child().unwrap();
        let check = check.downcast::<gtk::CheckButton>().unwrap();
        assert!(check.grab_focus());
        check.set_active(false);
        assert_eq!(fixture.settings.strv("hidden").join(Some(",")), "a,b");
        assert_eq!(focus(&window), check.clone().upcast::<gtk::Widget>());

        // A focused row that goes away hands the focus to the one beside it.
        assert!(fixture.button("Two", "Move up").grab_focus());
        fixture.grid.remove(&fixture.tiles[4].outer);
        assert_eq!(fixture.titles(), ["C", "B", "A", "One"]);
        let one = fixture.button("One", "Move up").parent().unwrap();
        assert!(focus(&window).is_ancestor(&one), "the focus left the group");
        window.destroy();
    }

    /// Assistive technology operates a row's check box through its
    /// exposed action, which hides the toggle and shows it again.
    fn editor_check_boxes_toggle_through_their_accessible_action() {
        let fixture = EditorFixture::new(&[("a", "A"), ("b", "B")]);
        fixture.grid.open_editor();
        let window = gtk::Window::builder().child(&fixture.grid.editor).build();
        window.present();
        let row = fixture.button("B", "Move up").parent().unwrap();
        let check = row.first_child().and_downcast::<gtk::CheckButton>();
        let check = check.unwrap();
        for (shown, hidden) in [(false, "b"), (true, "")] {
            check
                .activate_action("property.toggle", None)
                .expect("the check box exposes no toggle action");
            assert_eq!(check.is_active(), shown);
            assert_eq!(fixture.settings.strv("hidden").join(Some(",")), hidden);
        }
        window.destroy();
    }

    /// Closing the panel leaves the editor: it opens on the toggles.
    fn closing_the_panel_leaves_the_editor() {
        let fixture = EditorFixture::new(&[("a", "A")]);
        let grid = &fixture.grid;
        grid.edit_button.emit_clicked();
        assert!(grid.editor.get_visible() && !grid.grid.get_visible());
        assert_eq!(grid.edit_button.label().as_deref(), Some("Done"));
        fixture.panel.emit_by_name::<()>("closed", &[]);
        assert!(!grid.editor.get_visible() && grid.grid.get_visible());
        assert_eq!(grid.edit_button.label().as_deref(), Some("Edit"));

        // So does turning editing off, which takes the button away.
        grid.edit_button.emit_clicked();
        fixture.settings.set_boolean("editable", false).unwrap();
        assert!(!grid.editor.get_visible() && grid.grid.get_visible());
        assert!(!grid.edit_button.get_visible());
    }

    /// The menus outside the grid (power, sound output and input,
    /// brightness) dim the panel as the grid's do: until they start to
    /// close, and never brightening it under another open menu.
    fn panel_menus_dim_like_the_grids(grid: &Rc<QsGrid>, panel: &gtk::Popover, wifi: &QsMenu) {
        let power = QsMenu::new("system-shutdown-symbolic", "Power Off");
        let sound = QsMenu::new("audio-headphones-symbolic", "Sound Output");
        for menu in [&power, &sound] {
            grid.add_panel_menu(&menu.revealer);
        }
        let dimmed = || panel.has_css_class(QS_DIMMED);
        for menu in [&power, &sound] {
            menu.revealer.set_visible(true);
            assert!(dimmed(), "an open panel menu leaves the panel bright");
            menu.motion.set_open(false);
            assert!(menu.revealer.is_visible(), "the menu closed at once");
            assert!(!dimmed(), "a closing panel menu still dims the panel");
            menu.motion.set_open(true);
            assert!(dimmed(), "reopened while closing, the panel is bright");
            menu.revealer.set_visible(false);
            assert!(!dimmed(), "a closed panel menu leaves the panel dimmed");
        }
        for (closed, open) in [(&sound, wifi), (wifi, &sound), (&power, &sound)] {
            open.revealer.set_visible(true);
            closed.revealer.set_visible(true);
            closed.motion.set_open(false);
            assert!(dimmed(), "closing one menu brightens another's panel");
            closed.revealer.set_visible(false);
            assert!(dimmed(), "a closed menu brightens another's panel");
            open.revealer.set_visible(false);
            assert!(!dimmed());
        }
    }

    /// GNOME's slow-down factor stretches the dim as it does every ease:
    /// the pixels style.css draws are still on their way at twice the
    /// unslowed 400 ms.
    fn the_dim_follows_the_slow_down_factor() {
        let display = gtk::gdk::Display::default().unwrap();
        let style = gtk::CssProvider::new();
        style.load_from_string(concat!(
            include_str!("style.css"),
            "\n.qs-dim-probe { background-color: #ffffff; min-width: 16px; min-height: 16px; }"
        ));
        gtk::style_context_add_provider_for_display(
            &display,
            &style,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        crate::motion::set(tuna_shell_control::gsettings::derive_motion(
            Some(true),
            None,
            Some("4"),
        ));
        let probe = gtk::Box::new(gtk::Orientation::Vertical, 0);
        probe.add_css_class("qs-dim-probe");
        probe.add_css_class(QS_DIMMABLE);
        let window = gtk::Window::new();
        window.add_css_class("tuna-qs");
        window.set_child(Some(&probe));
        window.present();
        let pump = |ms| {
            let until = std::time::Instant::now() + std::time::Duration::from_millis(ms);
            while std::time::Instant::now() < until {
                glib::MainContext::default().iteration(false);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        // The red channel of the probe's middle pixel, as drawn.
        let drawn = || {
            let (width, height) = (probe.width(), probe.height());
            let paintable = gtk::WidgetPaintable::new(Some(&probe));
            let snapshot = gtk::Snapshot::new();
            paintable.snapshot(&snapshot, f64::from(width), f64::from(height));
            let texture = window
                .renderer()
                .unwrap()
                .render_texture(snapshot.to_node().unwrap(), None);
            let stride = texture.width() as usize * 4;
            let mut pixels = vec![0; stride * texture.height() as usize];
            texture.download(&mut pixels, stride);
            // Cairo's ARGB32, little-endian: blue, green, red, alpha.
            pixels[stride * (texture.height() as usize / 2) + stride / 2 + 2]
        };
        pump(300);
        assert_eq!(drawn(), 255);
        window.add_css_class(QS_DIMMED);
        pump(800);
        let halfway = drawn();
        assert!(
            (165..250).contains(&halfway),
            "800 ms into a 1600 ms dim the toggle draws {halfway}"
        );
        pump(1400);
        assert_eq!(drawn(), 153, "60% brightness");
        window.destroy();
        gtk::style_context_remove_provider_for_display(&display, &style);
        crate::motion::set(tuna_shell_control::MotionPolicy::default());
    }

    /// The gtk-shell job runs this under private Xvfb/D-Bus with
    /// `TUNA_REQUIRE_QS_DIM=1` and requires its pass marker; anywhere
    /// else it skips.
    #[test]
    fn actual_gtk_every_grid_toggle_dims_under_any_open_menu() {
        if std::env::var("TUNA_REQUIRE_QS_DIM").as_deref() != Ok("1") {
            eprintln!("skipping actual_gtk_every_grid_toggle_dims_under_any_open_menu: needs TUNA_REQUIRE_QS_DIM=1");
            return;
        }
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
        gtk::init().expect("actual GTK display required");
        crate::motion::set(tuna_shell_control::MotionPolicy::default());
        editor_move_keeps_the_keyboard_focus();
        editor_marks_moves_with_nowhere_to_go();
        editor_opens_with_every_menu_closed();
        a_toggle_leaving_the_grid_closes_its_menu();
        open_editor_follows_toggles_and_settings();
        editor_check_boxes_toggle_through_their_accessible_action();
        closing_the_panel_leaves_the_editor();
        let panel = gtk::Popover::new();
        let grid = QsGrid::new(&panel, None);
        let wifi_menu = QsMenu::new("network-wireless-symbolic", "Wi-Fi");
        let printers_menu = QsMenu::new("printer-symbolic", "Printers");
        let wifi = qs_menu_tile("network-wireless-symbolic", "Wi-Fi", None, &wifi_menu);
        let printers = qs_menu_tile("printer-symbolic", "Printers", None, &printers_menu);
        let night = qs_tile("night-light-symbolic", "Night Light", None);
        // Hidden until Mutter manages the orientation; it dims all the same.
        let auto_rotate = qs_tile("rotation-allowed-symbolic", "Auto Rotate", None);
        auto_rotate.present(false);
        grid.add("wifi", "Connectivity", "Wi-Fi", &wifi, Some(&wifi_menu));
        grid.add(
            "printers",
            "Device",
            "Printers",
            &printers,
            Some(&printers_menu),
        );
        grid.add(
            "night-light",
            "Personalization",
            "Night Light",
            &night,
            None,
        );
        grid.add("auto-rotate", "Device", "Auto Rotate", &auto_rotate, None);
        // An extension's toggle and menu, added once the panel exists.
        let ext_menu = QsMenu::new("application-x-addon-symbolic", "Extension");
        let ext = qs_menu_tile("application-x-addon-symbolic", "Extension", None, &ext_menu);
        grid.add(
            "extension:example:toggle",
            "Personalization",
            "Extension",
            &ext,
            Some(&ext_menu),
        );
        let tiles = [&wifi, &printers, &night, &auto_rotate, &ext];
        for tile in tiles {
            assert!(
                tile.outer.has_css_class(QS_DIMMABLE),
                "a toggle the grid holds is left out of the dimming"
            );
        }
        assert!(!panel.has_css_class(QS_DIMMED));
        for menu in [&wifi_menu, &printers_menu, &ext_menu] {
            menu.revealer.set_visible(true);
            assert!(
                panel.has_css_class(QS_DIMMED),
                "an open menu leaves the panel bright"
            );
            menu.revealer.set_visible(false);
            assert!(
                !panel.has_css_class(QS_DIMMED),
                "a closed menu leaves the panel dimmed"
            );
        }
        // GNOME starts undimming as the menu starts to close, not once it
        // has closed (popup-motion-reference.json, quick-submenu-close).
        wifi_menu.revealer.set_visible(true);
        wifi_menu.motion.set_open(false);
        assert!(wifi_menu.revealer.is_visible(), "the menu closed at once");
        assert!(
            !panel.has_css_class(QS_DIMMED),
            "a closing menu still holds the panel dimmed"
        );
        wifi_menu.motion.set_open(true);
        assert!(
            panel.has_css_class(QS_DIMMED),
            "a menu reopened while closing leaves the panel bright"
        );
        wifi_menu.revealer.set_visible(false);
        panel_menus_dim_like_the_grids(&grid, &panel, &wifi_menu);
        // Closing the panel closes its open menu and undims it.
        printers_menu.revealer.set_visible(true);
        panel.emit_by_name::<()>("closed", &[]);
        assert!(!printers_menu.revealer.is_visible());
        assert!(!panel.has_css_class(QS_DIMMED));
        // An extension's toggle going away with its menu open undims.
        ext_menu.revealer.set_visible(true);
        assert!(panel.has_css_class(QS_DIMMED));
        grid.remove(&ext.outer);
        assert!(!panel.has_css_class(QS_DIMMED));
        the_dim_follows_the_slow_down_factor();
        println!("QS-DIM pass every quick-settings toggle the grid holds (Printers, Auto Rotate and extensions' included) carries the dim class, and any of its menus dims the panel until it closes or the panel does, over 400 ms times the slow-down factor");
    }

    /// glib-build-tools registers the manifest as a build-script input, so one
    /// the script has just written makes the next cargo command rebuild (#3190).
    #[test]
    fn shell_resource_manifest_leaves_the_build_fresh() {
        let path = std::path::Path::new(env!("OUT_DIR")).join("icons.gresource.xml");
        let modified = std::fs::metadata(path).unwrap().modified().unwrap();
        assert_eq!(modified, std::time::UNIX_EPOCH);
    }
}

#[cfg(test)]
mod orientation_lock_tests {
    use super::*;
    use crate::test_settings::SettingsFixture;
    use tuna_shell_control::gsettings::orientation_lock;

    #[test]
    fn orientation_lock_reads_the_settings_daemon_key() {
        let fixture = SettingsFixture::new(include_str!(
            "../../../tests/settings/gnome51-peripherals-touchscreen.gschema.xml"
        ));
        let touch = fixture.settings(TOUCHSCREEN_SCHEMA);
        assert!(
            !orientation_lock(Some(&touch)),
            "GNOME's default is unlocked"
        );
        touch.set_boolean("orientation-lock", true).unwrap();
        assert!(orientation_lock(Some(&touch)));
        touch.set_boolean("orientation-lock", false).unwrap();
        assert!(!orientation_lock(Some(&touch)));
        assert!(!orientation_lock(None), "no schema: unlocked");
    }
}

#[cfg(test)]
mod mutter_prefs_tests {
    use super::read_auto_maximize_and_overlay_key;
    use gio::prelude::*;
    use tuna_shell_control::InputSettings;

    /// org.gnome.mutter from `xml`, compiled into a private directory,
    /// over a memory backend.
    fn mutter(xml: &str) -> (tempfile::TempDir, gio::Settings) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("org.gnome.mutter.gschema.xml"), xml).unwrap();
        assert!(std::process::Command::new("glib-compile-schemas")
            .arg("--strict")
            .arg(dir.path())
            .status()
            .unwrap()
            .success());
        let source = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        let schema = source.lookup("org.gnome.mutter", false).unwrap();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        (dir, settings)
    }

    /// The GNOME 51 keys the nested proofs install where mutter's schema
    /// is missing: their defaults are InputSettings', and live values
    /// replace them, `''` (no overlay key) included.
    #[test]
    fn auto_maximize_and_overlay_key_are_read_from_org_gnome_mutter() {
        let (_dir, settings) = mutter(include_str!(
            "../../../tests/settings/gnome51-mutter.gschema.xml"
        ));
        let mut out = InputSettings {
            auto_maximize: false,
            overlay_key: "stale".into(),
            ..InputSettings::default()
        };
        read_auto_maximize_and_overlay_key(&settings, &mut out);
        let defaults = InputSettings::default();
        assert_eq!(
            (out.auto_maximize, out.overlay_key.as_str()),
            (defaults.auto_maximize, defaults.overlay_key.as_str())
        );
        assert_eq!(
            (out.auto_maximize, out.overlay_key.as_str()),
            (true, "Super")
        );

        settings.set_boolean("auto-maximize", false).unwrap();
        settings.set_string("overlay-key", "Super_R").unwrap();
        read_auto_maximize_and_overlay_key(&settings, &mut out);
        assert_eq!(
            (out.auto_maximize, out.overlay_key.as_str()),
            (false, "Super_R")
        );

        settings.set_string("overlay-key", "").unwrap();
        read_auto_maximize_and_overlay_key(&settings, &mut out);
        assert_eq!(out.overlay_key, "");
    }

    /// A mutter schema without the keys keeps the values already there.
    #[test]
    fn a_schema_without_the_keys_keeps_the_defaults() {
        let (_dir, settings) = mutter(
            r#"<schemalist>
  <schema id="org.gnome.mutter" path="/org/gnome/mutter/">
    <key name="center-new-windows" type="b"><default>false</default></key>
  </schema>
</schemalist>"#,
        );
        let mut out = InputSettings::default();
        read_auto_maximize_and_overlay_key(&settings, &mut out);
        assert!(out.auto_maximize);
        assert_eq!(out.overlay_key, "Super");
    }
}
