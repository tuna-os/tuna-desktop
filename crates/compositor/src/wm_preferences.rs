//! Owned GIO reader for the GNOME window-manager keys the compositor
//! reads itself, as Mutter's `prefs.c` and `meta-settings.c` do
//! in-process: the focus policy (`org.gnome.desktop.wm.preferences`,
//! `org.gnome.mutter`), Mutter's `check-alive-timeout` and the Xwayland
//! grab access rules (`org.gnome.mutter.wayland`).
//!
//! The mechanics are `night_light_settings.rs`'s, without its preview:
//! native `Settings` and their retained `changed` subscription live and
//! retire on one owned GLib thread; every read is an idle source on that
//! thread's own context, admitted under a deadline the frame consumer
//! enforces; a timed-out, panicked or poisoned worker is quarantined for
//! good, never replaced. The consumer polls a completed snapshot and never
//! calls GIO. A missing or mismatched schema leaves the reader unavailable
//! and the consumer on GNOME 51's defaults ([`FocusPolicy::default`]).
//!
//! [`FocusPolicy::default`]: crate::focus_policy::FocusPolicy
use crate::animation_settings::AnimationKeys;
use crate::focus_policy::{RawFocusSettings, MUTTER_SCHEMA, WM_SCHEMA};
use crate::night_light::ReadError;
use crate::night_light_settings::CacheStatus;
use crate::wake::Wake;
use crate::window_rules::RawRule;
use crate::windows::LayoutMode;
use gio::{glib, prelude::*};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

const OPERATION_LIMIT: Duration = Duration::from_secs(2);
/// Bounded re-read, as night light's: a failed first read retries and a
/// lost `changed` signal heals.
pub(crate) const READ_INTERVAL: Duration = Duration::from_secs(5);
const KEY_FOCUS_MODE: &str = "focus-mode";
const KEY_FOCUS_NEW_WINDOWS: &str = "focus-new-windows";
const KEY_AUTO_RAISE: &str = "auto-raise";
const KEY_AUTO_RAISE_DELAY: &str = "auto-raise-delay";
const KEY_RAISE_ON_CLICK: &str = "raise-on-click";
const KEY_MOUSE_BUTTON_MODIFIER: &str = "mouse-button-modifier";
const KEY_RESIZE_WITH_RIGHT_BUTTON: &str = "resize-with-right-button";
/// GNOME's workspace names, by position. Read only when the installed
/// schema has it.
const KEY_WORKSPACE_NAMES: &str = "workspace-names";
/// The most workspaces the names keep, GNOME's limit for a fixed count.
const MAX_KEPT_WORKSPACES: usize = 36;
const KEY_POINTER_REST: &str = "focus-change-on-pointer-rest";
const KEY_CHECK_ALIVE_TIMEOUT: &str = "check-alive-timeout";
/// Mutter's Wayland settings (`meta-settings.c` `wayland_settings`).
const WAYLAND_SCHEMA: &str = "org.gnome.mutter.wayland";
const KEY_XWAYLAND_GRAB_ACCESS_RULES: &str = "xwayland-grab-access-rules";
const KEY_XWAYLAND_ALLOW_GRABS: &str = "xwayland-allow-grabs";
/// Tuna Desktop's window layout (`share/glib-2.0/schemas`, #2039).
pub(crate) const LAYOUT_SCHEMA: &str = "org.tuna.shell.wm";
const KEY_LAYOUT_MODE: &str = "layout-mode";
/// The layout Super+Shift+T and Quick Settings leave scroll mode for.
const KEY_PREVIOUS_LAYOUT_MODE: &str = "previous-layout-mode";
/// The `enabled` keys `layout-mode` replaced, at their old paths: read
/// once to migrate the user's choice, then reset.
const STRIP_DEPRECATED_SCHEMA: &str = "org.tuna.shell.strip.deprecated";
const MOSAIC_DEPRECATED_SCHEMA: &str = "org.tuna.shell.mosaic.deprecated";
const KEY_DEPRECATED_ENABLED: &str = "enabled";
/// Tuna Desktop's scroll-mode keys (`share/glib-2.0/schemas`, #1497).
pub(crate) const STRIP_SCHEMA: &str = "org.tuna.shell.strip";
/// Scroll mode's shortcuts, one key per action (#2002).
const STRIP_KEYBINDINGS_SCHEMA: &str = "org.tuna.shell.strip.keybindings";
const KEY_FOCUS_INDICATOR: &str = "focus-indicator";
const KEY_OPEN_WINDOW_POSITION: &str = "open-window-position";
const KEY_CENTER_FOCUSED_COLUMN: &str = "center-focused-column";
const KEY_STRIP_GAPS: &str = "gaps";
const KEY_STRUT_LEFT: &str = "strut-left";
const KEY_STRUT_RIGHT: &str = "strut-right";
const KEY_STRUT_TOP: &str = "strut-top";
const KEY_STRUT_BOTTOM: &str = "strut-bottom";
const KEY_PRESET_COLUMN_WIDTHS: &str = "preset-column-widths";
const KEY_INSERT_HINT: &str = "insert-hint";
const KEY_SCRIPTING: &str = "scripting";
const KEY_MOVE_LEAVES_LAYOUT: &str = "move-leaves-layout";
const KEY_EDGE_PREVIEW_ENABLE: &str = "edge-preview-enable";
const KEY_EDGE_PREVIEW_SCALE: &str = "edge-preview-scale";
const KEY_EDGE_PREVIEW_CLICK_ENABLE: &str = "edge-preview-click-enable";
const KEY_EDGE_PREVIEW_TIMEOUT_ENABLE: &str = "edge-preview-timeout-enable";
const KEY_EDGE_PREVIEW_TIMEOUT: &str = "edge-preview-timeout";
const KEY_KEEP_NAMED_WORKSPACES: &str = "keep-named-workspaces";
const KEY_OPEN_ON_WORKSPACE: &str = "open-on-workspace";
const KEY_WORKSPACES_WITHOUT_TOP_BAR: &str = "workspaces-without-top-bar";
const KEY_SELECTION_BORDER_SIZE: &str = "selection-border-size";
const KEY_SELECTION_BORDER_RADIUS: &str = "selection-border-radius";
const KEY_FOCUS_RING_WIDTH: &str = "focus-ring-width";
const KEY_FOCUS_RING_ACTIVE_COLOR: &str = "focus-ring-active-color";
const KEY_FOCUS_RING_INACTIVE_COLOR: &str = "focus-ring-inactive-color";
const KEY_FOCUS_RING_URGENT_COLOR: &str = "focus-ring-urgent-color";
const KEY_FOCUS_RING_ACTIVE_GRADIENT: &str = "focus-ring-active-gradient";
const KEY_FOCUS_RING_INACTIVE_GRADIENT: &str = "focus-ring-inactive-gradient";
const KEY_FOCUS_RING_URGENT_GRADIENT: &str = "focus-ring-urgent-gradient";
const KEY_BORDER_WIDTH: &str = "border-width";
const KEY_BORDER_ACTIVE_COLOR: &str = "border-active-color";
const KEY_BORDER_INACTIVE_COLOR: &str = "border-inactive-color";
const KEY_BORDER_URGENT_COLOR: &str = "border-urgent-color";
const KEY_BORDER_ACTIVE_GRADIENT: &str = "border-active-gradient";
const KEY_BORDER_INACTIVE_GRADIENT: &str = "border-inactive-gradient";
const KEY_BORDER_URGENT_GRADIENT: &str = "border-urgent-gradient";
const KEY_DEFAULT_COLUMN_WIDTH: &str = "default-column-width";
const KEY_WINDOW_RULES: &str = "window-rules";
const KEY_FOCUS_FOLLOWS_MOUSE_MAX_SCROLL: &str = "focus-follows-mouse-max-scroll";
const KEY_ANIMATION_TIME: &str = "animation-time";
const KEY_WORKSPACE_SWITCH_ANIMATION: &str = "workspace-switch-animation";
const KEY_VIEW_MOVEMENT_ANIMATION: &str = "view-movement-animation";
const KEY_WINDOW_MOVEMENT_ANIMATION: &str = "window-movement-animation";
const KEY_WINDOW_RESIZE_ANIMATION: &str = "window-resize-animation";
const KEY_WINDOW_OPEN_ANIMATION: &str = "window-open-animation";
const KEY_WINDOW_CLOSE_ANIMATION: &str = "window-close-animation";
const KEY_DRIFT_SPEED: &str = "drift-speed";
/// Tuna Desktop's Mosaic experiment (`share/glib-2.0/schemas`).
pub(crate) const MOSAIC_SCHEMA: &str = "org.tuna.shell.mosaic";
/// Where a window Mosaic has no room for goes (#2177).
const KEY_MOSAIC_OVERFLOW: &str = "overflow";
/// Tuna Desktop's launcher placement rules (`share/glib-2.0/schemas`, #1686).
pub(crate) const LAUNCHER_SCHEMA: &str = "org.tuna.shell.launcher";
const KEY_LAUNCHER_APP_IDS: &str = "app-ids";
/// The apps whose windows the compositor rounds (`org.tuna.shell.wm`, #3511).
const KEY_ROUND_CORNER_APP_IDS: &str = "round-corner-app-ids";
/// Round every app's windows (#3991). Read only when the schema has it.
const KEY_ROUND_ALL_CORNERS: &str = "round-all-corners";
/// Tuna Desktop's bump at the first and last workspace (#1726).
pub(crate) const WORKSPACES_SCHEMA: &str = "org.tuna.shell.workspaces";
const KEY_EDGE_FEEDBACK: &str = "edge-feedback";
/// Tuna Desktop's scratch overlay windows (`share/glib-2.0/schemas`).
pub(crate) const SCRATCH_SCHEMA: &str = "org.tuna.shell.scratch";
const KEY_OVERLAY_WINDOWS: &str = "overlay-windows";
/// Scroll mode's three-finger swipes: `niri` or `gnome` (#1648). Read
/// only when the installed schema has it.
const KEY_TOUCHPAD_SWIPE: &str = "touchpad-swipe";
/// The fingers that scroll the strip sideways: `three`, `four` or
/// `disabled` (#2028). Read only when the installed schema has it.
const KEY_STRIP_SWIPE_FINGERS: &str = "strip-swipe-fingers";
/// Fingers that switch workspaces up and down (#2028), likewise.
const KEY_WORKSPACE_SWIPE_FINGERS: &str = "workspace-swipe-fingers";
/// Multipliers of the strip swipe's travel and deceleration (#2028). Each
/// is read only when the installed schema has it.
const KEY_STRIP_SWIPE_SENSITIVITY: &str = "strip-swipe-sensitivity";
const KEY_STRIP_SWIPE_FRICTION: &str = "strip-swipe-friction";
/// GNOME's high-contrast switch, which the selection honours.
const A11Y_SCHEMA: &str = "org.gnome.desktop.a11y.interface";
const KEY_HIGH_CONTRAST: &str = "high-contrast";
const WM_KEYS: [(&str, &str); 7] = [
    // An enum key's value type is its string nick.
    (KEY_FOCUS_MODE, "s"),
    (KEY_FOCUS_NEW_WINDOWS, "s"),
    (KEY_AUTO_RAISE, "b"),
    (KEY_AUTO_RAISE_DELAY, "i"),
    (KEY_RAISE_ON_CLICK, "b"),
    (KEY_MOUSE_BUTTON_MODIFIER, "s"),
    (KEY_RESIZE_WITH_RIGHT_BUTTON, "b"),
];

/// One completed read.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RawWmPreferences {
    pub(crate) focus: RawFocusSettings,
    /// `xwayland-grab-access-rules`; `None` when `org.gnome.mutter.wayland`
    /// is not installed (Mutter's built-in rules alone then apply).
    pub(crate) xwayland_grab_access_rules: Option<Vec<String>>,
    /// `xwayland-allow-grabs`; `None` when the schema lacks it.
    pub(crate) xwayland_allow_grabs: Option<bool>,
    /// `org.tuna.shell.strip`; `None` when the schema is not installed.
    pub(crate) strip: Option<RawStripSettings>,
    /// `org.tuna.shell.strip.keybindings`: the accelerators of each key the
    /// schema has, none when it is not installed.
    pub(crate) strip_keybindings: Vec<(String, Vec<String>)>,
    /// `high-contrast`; `None` when the schema lacks it.
    pub(crate) high_contrast: Option<bool>,
    /// `org.tuna.shell.wm layout-mode`; `None` when not installed.
    pub(crate) layout: Option<RawLayout>,
    /// `org.tuna.shell.mosaic overflow`'s nick; `None` when the schema
    /// lacks it.
    pub(crate) mosaic_overflow: Option<String>,
    /// `org.tuna.shell.launcher app-ids`; `None` when not installed.
    pub(crate) launcher_app_ids: Option<Vec<String>>,
    /// `org.tuna.shell.wm round-corner-app-ids`; `None` when the schema
    /// lacks it.
    pub(crate) round_corner_app_ids: Option<Vec<String>>,
    /// `org.tuna.shell.wm round-all-corners`; `None` when the schema lacks
    /// it.
    pub(crate) round_all_corners: Option<bool>,
    /// `org.tuna.shell.workspaces edge-feedback`; `None` when not installed.
    pub(crate) edge_feedback: Option<bool>,
    /// `workspace-names`; `None` when the schema lacks it.
    pub(crate) workspace_names: Option<Vec<String>>,
    /// `org.tuna.shell.scratch overlay-windows`; `None` when not installed.
    pub(crate) scratch_overlay_windows: Option<Vec<String>>,
}

impl RawWmPreferences {
    /// How many leading workspaces `keep-named-workspaces` keeps: up to the
    /// last one with a name that is not blank, 0 when the key is off.
    pub(crate) fn kept_workspaces(&self) -> u32 {
        let keep = self
            .strip
            .as_ref()
            .and_then(|strip| strip.keep_named_workspaces)
            .unwrap_or(false);
        let names = self.workspace_names.as_deref().unwrap_or_default();
        names
            .iter()
            .rposition(|name| keep && !name.trim().is_empty())
            .map_or(0, |last| (last + 1).min(MAX_KEPT_WORKSPACES) as u32)
    }

    /// Whether `scripting` lets scripts use `org.tuna.Shell.Strip` (#2014);
    /// off when the schema or the key is missing.
    pub(crate) fn strip_scripting(&self) -> bool {
        self.strip
            .as_ref()
            .and_then(|strip| strip.scripting)
            .unwrap_or(false)
    }
}

/// The window layout as read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RawLayout {
    /// `layout-mode`.
    pub(crate) mode: LayoutMode,
    /// `previous-layout-mode`.
    pub(crate) previous: LayoutMode,
    /// The last [`Reader::write_layout_mode`] that had run when this was
    /// read; the worker does both, in order.
    pub(crate) writes_seen: u64,
}

impl RawLayout {
    /// Whether this was read before `write` ran, so the keys it shows must
    /// not undo that write. A later read is news whatever it shows, also the
    /// value the write replaced.
    pub(crate) fn predates(&self, write: u64) -> bool {
        self.writes_seen < write
    }
}

/// `org.tuna.shell.strip focus-ring-*` as read, or the `border-*` keys of
/// the same names.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RawFocusRing {
    /// `focus-ring-width`.
    pub(crate) width: i32,
    /// `focus-ring-active-color`, unparsed.
    pub(crate) active: String,
    /// `focus-ring-inactive-color`, unparsed.
    pub(crate) inactive: String,
    /// `focus-ring-urgent-color`, unparsed.
    pub(crate) urgent: String,
    /// The `focus-ring-*-gradient` keys; `None` when the schema lacks them.
    pub(crate) gradients: Option<RawRingGradients>,
}

/// `org.tuna.shell.strip focus-ring-*-gradient` as read, unparsed.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RawRingGradients {
    /// `focus-ring-active-gradient`.
    pub(crate) active: String,
    /// `focus-ring-inactive-gradient`.
    pub(crate) inactive: String,
    /// `focus-ring-urgent-gradient`.
    pub(crate) urgent: String,
}

impl From<&RawFocusRing> for crate::windows::FocusRing {
    fn from(raw: &RawFocusRing) -> Self {
        raw.over(Self::default())
    }
}

impl RawFocusRing {
    /// The look the keys ask for, `default` where a colour is malformed.
    fn over(&self, default: crate::windows::FocusRing) -> crate::windows::FocusRing {
        let ring = default.with_keys(self.width, &self.active, &self.inactive, &self.urgent);
        match &self.gradients {
            Some(raw) => ring.with_gradients(&raw.active, &raw.inactive, &raw.urgent),
            None => ring,
        }
    }

    /// The `border-*` keys' look.
    pub(crate) fn border(&self) -> crate::windows::FocusRing {
        self.over(crate::windows::FocusRing::border_default())
    }
}

/// `org.tuna.shell.strip selection-border-*` as read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RawSelectionStyle {
    /// `selection-border-size`.
    pub(crate) size: i32,
    /// `selection-border-radius`.
    pub(crate) radius: i32,
}

impl From<&RawSelectionStyle> for crate::windows::SelectionStyle {
    fn from(raw: &RawSelectionStyle) -> Self {
        Self::from_keys(raw.size, raw.radius)
    }
}

/// `org.tuna.shell.strip` as read.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RawStripSettings {
    /// `focus-indicator`'s nick.
    pub(crate) focus_indicator: String,
    /// The `selection-border-*` keys; `None` when the schema lacks them.
    pub(crate) selection_style: Option<RawSelectionStyle>,
    /// The `focus-ring-*` keys; `None` when the schema lacks them.
    pub(crate) focus_ring: Option<RawFocusRing>,
    /// The `border-*` keys; `None` when the schema lacks them.
    pub(crate) border: Option<RawFocusRing>,
    /// `touchpad-swipe`'s nick; `None` when the schema lacks the key.
    pub(crate) touchpad_swipe: Option<String>,
    /// `strip-swipe-fingers`' nick; `None` when the schema lacks the key.
    pub(crate) strip_swipe_fingers: Option<String>,
    /// `workspace-swipe-fingers`' nick; `None` when the schema lacks the key.
    pub(crate) workspace_swipe_fingers: Option<String>,
    /// `strip-swipe-sensitivity`, within its range; `None` when the schema
    /// lacks the key or the value is not finite.
    pub(crate) strip_swipe_sensitivity: Option<f64>,
    /// `strip-swipe-friction`, likewise.
    pub(crate) strip_swipe_friction: Option<f64>,
    /// `open-window-position`'s nick; `None` when the schema lacks the key.
    pub(crate) open_window_position: Option<String>,
    /// `center-focused-column`'s nick; `None` when the schema lacks it.
    pub(crate) center_focused_column: Option<String>,
    /// `gaps`; `None` when the schema lacks it.
    pub(crate) gaps: Option<i32>,
    /// The `strut-*` keys; `None` when the schema lacks one.
    pub(crate) struts: Option<crate::windows::StripStruts>,
    /// `preset-column-widths`; `None` when the schema lacks it.
    pub(crate) preset_column_widths: Option<Vec<f64>>,
    /// `insert-hint`; `None` when the schema lacks it.
    pub(crate) insert_hint: Option<bool>,
    /// `move-leaves-layout`; `None` when the schema lacks it.
    pub(crate) move_leaves_layout: Option<bool>,
    /// The `edge-preview-*` keys; `None` when the schema lacks one.
    pub(crate) edge_previews: Option<crate::windows::EdgePreviewSettings>,
    /// `keep-named-workspaces`; `None` when the schema lacks it.
    pub(crate) keep_named_workspaces: Option<bool>,
    /// `open-on-workspace`, app id to workspace name; `None` when the
    /// schema lacks it.
    pub(crate) open_on_workspace: Option<HashMap<String, String>>,
    /// `workspaces-without-top-bar`, workspace names; `None` when the
    /// schema lacks it.
    pub(crate) workspaces_without_top_bar: Option<Vec<String>>,
    /// `default-column-width`; `None` when the schema lacks it.
    pub(crate) default_column_width: Option<f64>,
    /// `window-rules`, unparsed; `None` when the schema lacks it.
    pub(crate) window_rules: Option<Vec<RawRule>>,
    /// `focus-follows-mouse-max-scroll`; `None` when the schema lacks it.
    pub(crate) focus_follows_mouse_max_scroll: Option<f64>,
    /// The animation keys; `None` when the schema lacks any of them.
    pub(crate) animations: Option<AnimationKeys>,
    /// `drift-speed`; `None` when the schema lacks it.
    pub(crate) drift_speed: Option<i32>,
    /// `scripting`; `None` when the schema lacks it.
    pub(crate) scripting: Option<bool>,
}

#[derive(Clone, Copy)]
struct Operation {
    id: u64,
    deadline: Instant,
}
struct State {
    next: u64,
    active: Option<Operation>,
    dirty: bool,
    stopped: bool,
    status: CacheStatus,
    last: Option<Instant>,
    completion: Option<Result<RawWmPreferences, ReadError>>,
}
struct Shared {
    state: Mutex<State>,
    context: glib::MainContext,
    wake: Wake,
    operation_limit: Duration,
    /// The layout writes asked for, and the last one that ran.
    layout_writes_asked: AtomicU64,
    layout_writes_run: AtomicU64,
}
trait NativeReader {
    fn read(&mut self) -> Result<RawWmPreferences, ReadError>;
    /// Write `org.tuna.shell.wm layout-mode` (no-op without the schema).
    fn write_layout_mode(&mut self, _mode: LayoutMode) {}
    /// Write `org.tuna.shell.wm previous-layout-mode`.
    fn write_previous_layout_mode(&mut self, _mode: LayoutMode) {}
    /// Write `org.tuna.shell.strip open-window-position`.
    fn write_open_window_position(&mut self, _nick: &'static str) {}
    /// Write `org.tuna.shell.strip center-focused-column`.
    fn write_center_focused_column(&mut self, _nick: &'static str) {}
    #[cfg(test)]
    fn change(&self) {
        panic!("not a native watch fixture");
    }
    /// Change one `org.tuna.shell.strip` key to `value`, in GVariant text.
    #[cfg(test)]
    fn set_strip_key(&self, _key: &str, _value: &str) {
        panic!("not a native watch fixture");
    }
    /// Change one `org.tuna.shell.strip.keybindings` key.
    #[cfg(test)]
    fn set_strip_keybinding(&self, _key: &str, _accels: &[&str]) {
        panic!("not a native watch fixture");
    }
    /// Change `workspace-names` alone.
    #[cfg(test)]
    fn set_workspace_names(&self, _names: &[&str]) {
        panic!("not a native watch fixture");
    }
}
type Factory = Box<dyn FnOnce(Weak<Shared>) -> Result<Box<dyn NativeReader>, ReadError> + Send>;
struct Local {
    creator: std::thread::ThreadId,
    factory: Option<Factory>,
    native: Option<Box<dyn NativeReader>>,
    loop_: glib::MainLoop,
}
thread_local! { static LOCAL: RefCell<Option<Local>> = const { RefCell::new(None) }; }

pub(crate) struct Reader {
    shared: Arc<Shared>,
    owner: Option<std::thread::JoinHandle<()>>,
}
impl Reader {
    pub(crate) fn new(wake: &Wake) -> Self {
        Self::with_factory(
            wake,
            Box::new(|shared| {
                GioReader::new(shared).map(|reader| Box::new(reader) as Box<dyn NativeReader>)
            }),
            OPERATION_LIMIT,
        )
    }
    fn with_factory(wake: &Wake, factory: Factory, operation_limit: Duration) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                next: 0,
                active: None,
                dirty: false,
                stopped: false,
                status: CacheStatus::Unavailable,
                last: None,
                completion: None,
            }),
            context: glib::MainContext::new(),
            wake: wake.clone(),
            operation_limit,
            layout_writes_asked: AtomicU64::new(0),
            layout_writes_run: AtomicU64::new(0),
        });
        let worker = shared.clone();
        let owner = std::thread::Builder::new()
            .name("tuna-wm-preferences".into())
            .spawn(move || {
                let context = worker.context.clone();
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    context.with_thread_default(|| {
                        let loop_ = glib::MainLoop::new(Some(&context), false);
                        LOCAL.with(|local| {
                            *local.borrow_mut() = Some(Local {
                                creator: std::thread::current().id(),
                                factory: Some(factory),
                                native: None,
                                loop_: loop_.clone(),
                            })
                        });
                        loop_.run();
                        // Native signal handlers and objects retire on their creator.
                        LOCAL.with(|local| *local.borrow_mut() = None);
                    })
                }));
                if !matches!(result, Ok(Ok(()))) {
                    worker.quarantine();
                }
                worker.wake.signal();
            })
            .ok();
        let reader = Self { shared, owner };
        if reader.owner.is_none() {
            reader.shared.quarantine();
        } else {
            reader.shared.request(Instant::now());
        }
        reader
    }
    /// The frame consumer never invokes GIO, waits for a worker, or joins
    /// it. `Some` only for a completed, valid read.
    pub(crate) fn poll(&self, now: Instant) -> Option<RawWmPreferences> {
        self.shared.expire(now);
        let (completion, request) = {
            let Ok(mut state) = self.shared.state.lock() else {
                return None;
            };
            let request = !state.stopped
                && state.status != CacheStatus::Quarantined
                && state.active.is_none()
                // A fresh cache waits for its `changed` subscription; only a
                // failed or never-completed read is retried on a timer (#1542).
                && state.last.is_none_or(|last| {
                    state.status != CacheStatus::Fresh
                        && now.saturating_duration_since(last) >= READ_INTERVAL
                });
            (state.completion.take(), request)
        };
        if request {
            self.shared.request(now);
        }
        completion?.ok()
    }
    pub(crate) fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let state = self.shared.state.lock().ok()?;
        if state.stopped || state.status == CacheStatus::Quarantined {
            return None;
        }
        match state.active {
            Some(op) => Some(op.deadline.max(now)),
            // A fresh cache has nothing due until a key changes (#1542).
            None if state.status == CacheStatus::Fresh => None,
            None => Some(
                state
                    .last
                    .and_then(|last| last.checked_add(READ_INTERVAL))
                    .unwrap_or(now)
                    .max(now),
            ),
        }
    }
    /// Persist a keyboard layout switch on the owned worker; the frame
    /// consumer never calls GIO itself. Returns the write's number, for
    /// [`RawLayout::predates`].
    pub(crate) fn write_layout_mode(&self, mode: LayoutMode) -> u64 {
        let write = self
            .shared
            .layout_writes_asked
            .fetch_add(1, Ordering::Relaxed)
            + 1;
        let shared = self.shared.clone();
        self.write(move |native| {
            native.write_layout_mode(mode);
            shared.layout_writes_run.store(write, Ordering::Relaxed);
        });
        write
    }
    /// Persist the layout scroll mode goes back to.
    pub(crate) fn write_previous_layout_mode(&self, mode: LayoutMode) {
        self.write(move |native| native.write_previous_layout_mode(mode));
    }
    /// Persist a Super+Shift+W cycle, like [`Self::write_layout_mode`].
    pub(crate) fn write_open_window_position(&self, nick: &'static str) {
        self.write(move |native| native.write_open_window_position(nick));
    }
    /// Persist a Super+Shift+C cycle, like [`Self::write_layout_mode`].
    pub(crate) fn write_center_focused_column(&self, nick: &'static str) {
        self.write(move |native| native.write_center_focused_column(nick));
    }
    /// Run one write on the owned worker, in the order requested.
    fn write(&self, write: impl Fn(&mut dyn NativeReader) + Send + 'static) {
        let stopped = self
            .shared
            .state
            .lock()
            .map(|s| s.stopped || s.status == CacheStatus::Quarantined)
            .unwrap_or(true);
        if stopped {
            return;
        }
        let source = glib::idle_source_new(
            Some("tuna-wm-preferences-write"),
            glib::Priority::DEFAULT,
            move || {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    LOCAL.with(|local| {
                        if let Some(native) =
                            local.borrow_mut().as_mut().and_then(|l| l.native.as_mut())
                        {
                            write(native.as_mut());
                        }
                    })
                }));
                glib::ControlFlow::Break
            },
        );
        source.attach(Some(&self.shared.context));
        self.shared.wake.signal();
    }
    pub(crate) fn status(&self) -> CacheStatus {
        self.shared
            .state
            .lock()
            .map(|s| s.status)
            .unwrap_or(CacheStatus::Quarantined)
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        // Drop detaches the one owner; no frame-thread join.
        self.shared.quarantine();
    }
}

impl Shared {
    fn request(self: &Arc<Self>, now: Instant) {
        let operation = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            if state.stopped || state.status == CacheStatus::Quarantined {
                return;
            }
            if state.active.is_some() {
                state.dirty = true;
                return;
            }
            let Some(id) = state.next.checked_add(1) else {
                drop(state);
                self.quarantine();
                return;
            };
            let Some(deadline) = now.checked_add(self.operation_limit) else {
                return;
            };
            state.next = id;
            let op = Operation { id, deadline };
            state.active = Some(op);
            state.last = Some(now);
            if state.status == CacheStatus::Fresh {
                state.status = CacheStatus::Stale;
            }
            op
        };
        let weak = Arc::downgrade(self);
        // An attached source runs ONLY through this worker's owned context.
        let source = glib::idle_source_new(
            Some("tuna-wm-preferences-read"),
            glib::Priority::DEFAULT,
            move || {
                if let Some(shared) = weak.upgrade() {
                    shared.run(operation);
                }
                glib::ControlFlow::Break
            },
        );
        source.attach(Some(&self.context));
        self.wake.signal();
    }
    fn run(self: &Arc<Self>, op: Operation) {
        if !self.current(op, Instant::now()) {
            return;
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            LOCAL.with(|local| {
                let mut local = local.borrow_mut();
                let local = local
                    .as_mut()
                    .ok_or_else(|| ReadError("worker unavailable".into()))?;
                if local.creator != std::thread::current().id() {
                    return Err(ReadError("wrong native owner".into()));
                }
                if local.native.is_none() {
                    let factory = local
                        .factory
                        .take()
                        .ok_or_else(|| ReadError("schema unavailable".into()))?;
                    local.native = Some(factory(Arc::downgrade(self))?);
                }
                local.native.as_mut().unwrap().read()
            })
        }));
        let Ok(mut result) = result else {
            self.quarantine();
            return;
        };
        if let Some(layout) = result.as_mut().ok().and_then(|raw| raw.layout.as_mut()) {
            layout.writes_seen = self.layout_writes_run.load(Ordering::Relaxed);
        }
        let again = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            if state.active.map(|active| active.id) != Some(op.id) || state.stopped {
                return;
            }
            let consumed = Instant::now();
            if consumed >= op.deadline {
                drop(state);
                self.expire(consumed);
                return;
            }
            state.active = None;
            state.status = if result.is_ok() {
                CacheStatus::Fresh
            } else {
                CacheStatus::Unavailable
            };
            state.completion = Some(result);
            std::mem::take(&mut state.dirty)
        };
        self.wake.signal();
        if again {
            self.request(Instant::now());
        }
    }
    fn current(&self, op: Operation, now: Instant) -> bool {
        self.state.lock().is_ok_and(|state| {
            !state.stopped
                && state.status != CacheStatus::Quarantined
                && now < op.deadline
                && state.active.map(|active| active.id) == Some(op.id)
        })
    }
    fn expire(&self, now: Instant) {
        if self.state.is_poisoned() {
            self.quarantine();
            return;
        }
        let expired = self
            .state
            .lock()
            .is_ok_and(|state| state.active.is_some_and(|op| now >= op.deadline));
        if expired {
            self.quarantine();
        }
    }
    fn quarantine(&self) {
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if state.stopped {
                return;
            }
            state.stopped = true;
            state.status = CacheStatus::Quarantined;
            state.active = None;
            state.dirty = false;
            state.completion = None;
        }
        let source = glib::idle_source_new(
            Some("tuna-wm-preferences-stop"),
            glib::Priority::HIGH,
            || {
                LOCAL.with(|local| {
                    if let Some(local) = local.borrow().as_ref() {
                        local.loop_.quit();
                    }
                });
                glib::ControlFlow::Break
            },
        );
        source.attach(Some(&self.context));
        self.wake.signal();
    }
}

/// A strip swipe multiplier within the range its key allows; `None`, the
/// default, for a value that is not finite.
fn swipe_multiplier(value: f64) -> Option<f64> {
    value.is_finite().then(|| value.clamp(0.1, 10.0))
}

fn schema_matches(schema: &gio::SettingsSchema, keys: &[(&str, &str)]) -> bool {
    keys.iter().all(|(key, signature)| {
        schema.has_key(key) && schema.key(key).value_type().as_str() == *signature
    })
}

/// Why `window-rules` cannot be read from `strip`, or `None` when it can.
/// Without it every rule is dropped, so a rule that never takes effect
/// leaves this line in the journal instead of nothing (#4164).
fn window_rules_unreadable(strip: Option<&gio::SettingsSchema>) -> Option<String> {
    let Some(strip) = strip else {
        return Some(format!(
            "{STRIP_SCHEMA} schema is not installed: window-rules are ignored"
        ));
    };
    if !schema_matches(strip, &[(KEY_FOCUS_INDICATOR, "s")]) {
        return Some(format!(
            "{STRIP_SCHEMA} schema has no {KEY_FOCUS_INDICATOR} key of type s, so it is \
             not read: window-rules are ignored"
        ));
    }
    if !schema_matches(strip, &[(KEY_WINDOW_RULES, "aa{sv}")]) {
        return Some(format!(
            "{STRIP_SCHEMA} schema has no {KEY_WINDOW_RULES} key of type aa{{sv}}: \
             window-rules are ignored"
        ));
    }
    None
}

/// The line logged when the strip's window rules change: how many were
/// loaded, and how many of `total` were skipped as invalid.
pub(crate) fn window_rules_loaded(total: usize, skipped: usize) -> String {
    let loaded = total.saturating_sub(skipped);
    let plural = if loaded == 1 { "" } else { "s" };
    format!("{STRIP_SCHEMA} {KEY_WINDOW_RULES}: loaded {loaded} rule{plural} of {total}")
}

/// Watch `settings` on the owned context. Any change re-reads, with no
/// list of key names to keep in step with [`GioReader::read`]: a key left
/// off one would silently stop being live (#1671). A change to a key not
/// read here only repeats a cheap, idempotent read.
fn watch(settings: &gio::Settings, shared: Weak<Shared>) -> glib::SignalHandlerId {
    settings.connect_changed(None, move |_, _| {
        if let Some(shared) = shared.upgrade() {
            shared.request(Instant::now());
        }
    })
}

/// Carry the user's `org.tuna.shell.strip enabled` and
/// `org.tuna.shell.mosaic enabled` over to `layout-mode`, then reset them.
/// A `layout-mode` the user already set wins. If the new key cannot be
/// written the old ones stay, for the next login to try again.
fn migrate_layout_mode(
    layout: &gio::Settings,
    strip: Option<&gio::Settings>,
    mosaic: Option<&gio::Settings>,
) {
    let chosen = |settings: Option<&gio::Settings>| {
        settings?.user_value(KEY_DEPRECATED_ENABLED)?.get::<bool>()
    };
    let Some((mode, previous)) = LayoutMode::migrate(chosen(strip), chosen(mosaic)) else {
        return;
    };
    if layout.user_value(KEY_LAYOUT_MODE).is_none() {
        let written = layout
            .set_string(KEY_PREVIOUS_LAYOUT_MODE, previous.nick())
            .and_then(|()| layout.set_string(KEY_LAYOUT_MODE, mode.nick()));
        if let Err(error) = written {
            eprintln!("tuna-compositor: could not migrate layout-mode: {error}");
            return;
        }
        // Greppable end-to-end signal for the CI proof.
        eprintln!("tuna-compositor: layout-mode migrated to {}", mode.nick());
    }
    for settings in [strip, mosaic].into_iter().flatten() {
        settings.reset(KEY_DEPRECATED_ENABLED);
    }
}

struct GioReader {
    wm: gio::Settings,
    /// Whether `wm` has `workspace-names` (an array of strings).
    workspace_names: bool,
    /// `org.gnome.mutter`, when installed with either key read from it.
    mutter: Option<gio::Settings>,
    /// Whether `mutter` has `focus-change-on-pointer-rest` (a boolean).
    pointer_rest: bool,
    /// Whether `mutter` has `check-alive-timeout` (a `u`).
    check_alive: bool,
    allow_grabs: bool,
    /// `org.gnome.mutter.wayland`, when installed with the grab rules key.
    wayland: Option<gio::Settings>,
    /// `org.tuna.shell.wm`, when installed with both layout keys.
    layout: Option<gio::Settings>,
    /// `org.tuna.shell.strip`, when installed with `focus-indicator`.
    strip: Option<gio::Settings>,
    /// `org.tuna.shell.strip.keybindings`, when installed, with the keys it
    /// has (arrays of strings).
    strip_keybindings: Option<(gio::Settings, Vec<&'static str>)>,
    /// Whether `strip` has the `selection-border-*` keys (integers).
    selection_style: bool,
    /// Whether `strip` has the `focus-ring-*` keys (an integer, strings).
    focus_ring: bool,
    /// Whether `strip` has the `focus-ring-*-gradient` keys (strings).
    focus_ring_gradients: bool,
    /// Whether `strip` has the `border-*` keys (an integer, strings).
    strip_border: bool,
    /// Whether `strip` has `touchpad-swipe` (an enum, read as its nick).
    touchpad_swipe: bool,
    /// Whether `strip` has `strip-swipe-fingers` (an enum).
    strip_swipe_fingers: bool,
    /// Whether `strip` has `workspace-swipe-fingers` (an enum).
    workspace_swipe_fingers: bool,
    /// Whether `strip` has `strip-swipe-sensitivity` (a double).
    strip_swipe_sensitivity: bool,
    /// Whether `strip` has `strip-swipe-friction` (a double).
    strip_swipe_friction: bool,
    /// Whether `strip` has `open-window-position` (an enum, read as its nick).
    open_position: bool,
    /// Whether `strip` has `center-focused-column` (an enum).
    strip_centering: bool,
    /// Whether `strip` has `gaps` (a signed integer).
    strip_gaps: bool,
    /// Whether `strip` has every `strut-*` key (signed integers).
    strip_struts: bool,
    /// Whether `strip` has `preset-column-widths` (an array of doubles).
    strip_presets: bool,
    /// Whether `strip` has `insert-hint` (a boolean).
    strip_insert_hint: bool,
    /// Whether `strip` has `move-leaves-layout` (a boolean).
    strip_move_leaves_layout: bool,
    /// Whether `strip` has every `edge-preview-*` key (added together, #2011).
    strip_edge_previews: bool,
    /// Whether `strip` has `keep-named-workspaces` (a boolean).
    strip_keep_named: bool,
    /// Whether `strip` has `open-on-workspace` (strings by string).
    strip_open_on: bool,
    /// Whether `strip` has `workspaces-without-top-bar` (strings).
    strip_without_top_bar: bool,
    /// Whether `strip` has `default-column-width` (a double).
    strip_default_width: bool,
    /// Whether `strip` has `window-rules` (an array of dictionaries).
    window_rules: bool,
    /// Whether `strip` has `focus-follows-mouse-max-scroll` (a double).
    strip_hover_max_scroll: bool,
    /// Whether `strip` has every animation key (added together, #2025).
    strip_animations: bool,
    /// Whether `strip` has `drift-speed` (an integer).
    strip_drift_speed: bool,
    /// Whether `strip` has `scripting` (a boolean).
    strip_scripting: bool,
    /// `org.gnome.desktop.a11y.interface`, when it has `high-contrast`.
    a11y: Option<gio::Settings>,
    /// `org.tuna.shell.mosaic`, when installed with `overflow`.
    mosaic: Option<gio::Settings>,
    /// `org.tuna.shell.launcher`, when installed with `app-ids`.
    launcher: Option<gio::Settings>,
    /// `org.tuna.shell.wm`, when installed with `round-corner-app-ids`.
    corners: Option<gio::Settings>,
    /// `org.tuna.shell.workspaces`, when installed with `edge-feedback`.
    workspaces: Option<gio::Settings>,
    /// `org.tuna.shell.scratch`, when installed with `overlay-windows`.
    scratch: Option<gio::Settings>,
    handlers: Vec<(gio::Settings, glib::SignalHandlerId)>,
    /// Whether these settings are on the process's default backend, whose
    /// writes belong on its own thread.
    default_backend: bool,
}
impl GioReader {
    fn new(shared: Weak<Shared>) -> Result<Self, ReadError> {
        let source = gio::SettingsSchemaSource::default()
            .ok_or_else(|| ReadError("schema source unavailable".into()))?;
        let wm = source
            .lookup(WM_SCHEMA, true)
            .ok_or_else(|| ReadError("wm preferences schema unavailable".into()))?;
        let mutter = source.lookup(MUTTER_SCHEMA, true);
        let wayland = source.lookup(WAYLAND_SCHEMA, true);
        let mut reader =
            Self::from_schemas(&wm, mutter.as_ref(), wayland.as_ref(), None, shared.clone())?;
        reader.default_backend = true;
        reader.add_layout_schemas(
            source.lookup(LAYOUT_SCHEMA, true).as_ref(),
            source.lookup(STRIP_DEPRECATED_SCHEMA, true).as_ref(),
            source.lookup(MOSAIC_DEPRECATED_SCHEMA, true).as_ref(),
            None,
            shared.clone(),
        );
        reader.add_strip_schemas(
            source.lookup(STRIP_SCHEMA, true).as_ref(),
            source.lookup(A11Y_SCHEMA, true).as_ref(),
            None,
            shared.clone(),
        );
        reader.add_strip_keybindings_schema(
            source.lookup(STRIP_KEYBINDINGS_SCHEMA, true).as_ref(),
            None,
            shared.clone(),
        );
        reader.add_mosaic_schema(
            source.lookup(MOSAIC_SCHEMA, true).as_ref(),
            None,
            shared.clone(),
        );
        reader.add_launcher_schema(
            source.lookup(LAUNCHER_SCHEMA, true).as_ref(),
            None,
            shared.clone(),
        );
        reader.add_corners_schema(
            source.lookup(LAYOUT_SCHEMA, true).as_ref(),
            None,
            shared.clone(),
        );
        reader.add_workspaces_schema(
            source.lookup(WORKSPACES_SCHEMA, true).as_ref(),
            None,
            shared.clone(),
        );
        reader.add_scratch_schema(source.lookup(SCRATCH_SCHEMA, true).as_ref(), None, shared);
        Ok(reader)
    }
    /// Watch the optional scroll-mode shortcuts too.
    fn add_strip_keybindings_schema(
        &mut self,
        schema: Option<&gio::SettingsSchema>,
        backend: Option<&gio::SettingsBackend>,
        shared: Weak<Shared>,
    ) {
        self.strip_keybindings = schema.map(|schema| {
            let keys = crate::windows::strip_keybinding_defaults()
                .map(|(key, _)| key)
                .filter(|key| schema_matches(schema, &[(key, "as")]))
                .collect();
            (gio::Settings::new_full(schema, backend, None), keys)
        });
        if let Some((settings, _)) = &self.strip_keybindings {
            self.handlers
                .push((settings.clone(), watch(settings, shared)));
        }
    }
    /// Watch the optional workspace edge feedback key too.
    fn add_workspaces_schema(
        &mut self,
        workspaces: Option<&gio::SettingsSchema>,
        backend: Option<&gio::SettingsBackend>,
        shared: Weak<Shared>,
    ) {
        self.workspaces = workspaces
            .filter(|schema| schema_matches(schema, &[(KEY_EDGE_FEEDBACK, "b")]))
            .map(|schema| gio::Settings::new_full(schema, backend, None));
        if let Some(settings) = &self.workspaces {
            self.handlers
                .push((settings.clone(), watch(settings, shared)));
        }
    }
    /// Watch the optional rounded-corner app list too.
    fn add_corners_schema(
        &mut self,
        wm: Option<&gio::SettingsSchema>,
        backend: Option<&gio::SettingsBackend>,
        shared: Weak<Shared>,
    ) {
        self.corners = wm
            .filter(|schema| schema_matches(schema, &[(KEY_ROUND_CORNER_APP_IDS, "as")]))
            .map(|schema| gio::Settings::new_full(schema, backend, None));
        if let Some(settings) = &self.corners {
            self.handlers
                .push((settings.clone(), watch(settings, shared)));
        }
    }
    /// Watch the optional launcher placement key too.
    fn add_launcher_schema(
        &mut self,
        launcher: Option<&gio::SettingsSchema>,
        backend: Option<&gio::SettingsBackend>,
        shared: Weak<Shared>,
    ) {
        self.launcher = launcher
            .filter(|schema| schema_matches(schema, &[(KEY_LAUNCHER_APP_IDS, "as")]))
            .map(|schema| gio::Settings::new_full(schema, backend, None));
        if let Some(settings) = &self.launcher {
            self.handlers
                .push((settings.clone(), watch(settings, shared)));
        }
    }
    /// Watch the optional scratch overlay-windows key too.
    fn add_scratch_schema(
        &mut self,
        scratch: Option<&gio::SettingsSchema>,
        backend: Option<&gio::SettingsBackend>,
        shared: Weak<Shared>,
    ) {
        self.scratch = scratch
            .filter(|schema| schema_matches(schema, &[(KEY_OVERLAY_WINDOWS, "as")]))
            .map(|schema| gio::Settings::new_full(schema, backend, None));
        if let Some(settings) = &self.scratch {
            self.handlers
                .push((settings.clone(), watch(settings, shared)));
        }
    }
    /// Watch the optional Mosaic key too.
    fn add_mosaic_schema(
        &mut self,
        mosaic: Option<&gio::SettingsSchema>,
        backend: Option<&gio::SettingsBackend>,
        shared: Weak<Shared>,
    ) {
        self.mosaic = mosaic
            .filter(|schema| schema_matches(schema, &[(KEY_MOSAIC_OVERFLOW, "s")]))
            .map(|schema| gio::Settings::new_full(schema, backend, None));
        if let Some(settings) = &self.mosaic {
            self.handlers
                .push((settings.clone(), watch(settings, shared)));
        }
    }
    /// Watch the optional window layout too, once the user's choice in the
    /// two keys it replaced is carried over.
    fn add_layout_schemas(
        &mut self,
        layout: Option<&gio::SettingsSchema>,
        strip_deprecated: Option<&gio::SettingsSchema>,
        mosaic_deprecated: Option<&gio::SettingsSchema>,
        backend: Option<&gio::SettingsBackend>,
        shared: Weak<Shared>,
    ) {
        self.layout = layout
            .filter(|schema| {
                schema_matches(
                    schema,
                    &[(KEY_LAYOUT_MODE, "s"), (KEY_PREVIOUS_LAYOUT_MODE, "s")],
                )
            })
            .map(|schema| gio::Settings::new_full(schema, backend, None));
        let Some(settings) = &self.layout else {
            return;
        };
        let deprecated = |schema: Option<&gio::SettingsSchema>| {
            schema
                .filter(|schema| schema_matches(schema, &[(KEY_DEPRECATED_ENABLED, "b")]))
                .map(|schema| gio::Settings::new_full(schema, backend, None))
        };
        let id = |settings: &gio::Settings| settings.settings_schema().map(|schema| schema.id());
        let strip = deprecated(strip_deprecated);
        let mosaic = deprecated(mosaic_deprecated);
        match id(settings).filter(|_| self.default_backend) {
            // A `Settings` stays on its thread: the migration opens its own.
            Some(layout) => {
                let strip = strip.as_ref().and_then(id);
                let mosaic = mosaic.as_ref().and_then(id);
                crate::settings_backend::run(move || {
                    let open = |id: Option<glib::GString>| id.map(|id| gio::Settings::new(&id));
                    migrate_layout_mode(
                        &gio::Settings::new(&layout),
                        open(strip).as_ref(),
                        open(mosaic).as_ref(),
                    );
                });
            }
            None => migrate_layout_mode(settings, strip.as_ref(), mosaic.as_ref()),
        }
        self.handlers
            .push((settings.clone(), watch(settings, shared)));
    }
    /// Watch the optional scroll-mode and high-contrast keys too.
    fn add_strip_schemas(
        &mut self,
        strip: Option<&gio::SettingsSchema>,
        a11y: Option<&gio::SettingsSchema>,
        backend: Option<&gio::SettingsBackend>,
        shared: Weak<Shared>,
    ) {
        if let Some(reason) = window_rules_unreadable(strip) {
            eprintln!("tuna-compositor: {reason}");
        }
        self.strip = strip
            .filter(|schema| schema_matches(schema, &[(KEY_FOCUS_INDICATOR, "s")]))
            .map(|schema| gio::Settings::new_full(schema, backend, None));
        self.selection_style = self.strip.is_some()
            && strip.is_some_and(|schema| {
                schema_matches(
                    schema,
                    &[
                        (KEY_SELECTION_BORDER_SIZE, "i"),
                        (KEY_SELECTION_BORDER_RADIUS, "i"),
                    ],
                )
            });
        self.focus_ring = self.strip.is_some()
            && strip.is_some_and(|schema| {
                schema_matches(
                    schema,
                    &[
                        (KEY_FOCUS_RING_WIDTH, "i"),
                        (KEY_FOCUS_RING_ACTIVE_COLOR, "s"),
                        (KEY_FOCUS_RING_INACTIVE_COLOR, "s"),
                        (KEY_FOCUS_RING_URGENT_COLOR, "s"),
                    ],
                )
            });
        self.focus_ring_gradients = self.strip.is_some()
            && strip.is_some_and(|schema| {
                schema_matches(
                    schema,
                    &[
                        (KEY_FOCUS_RING_ACTIVE_GRADIENT, "s"),
                        (KEY_FOCUS_RING_INACTIVE_GRADIENT, "s"),
                        (KEY_FOCUS_RING_URGENT_GRADIENT, "s"),
                    ],
                )
            });
        self.strip_border = self.strip.is_some()
            && strip.is_some_and(|schema| {
                schema_matches(
                    schema,
                    &[
                        (KEY_BORDER_WIDTH, "i"),
                        (KEY_BORDER_ACTIVE_COLOR, "s"),
                        (KEY_BORDER_INACTIVE_COLOR, "s"),
                        (KEY_BORDER_URGENT_COLOR, "s"),
                        (KEY_BORDER_ACTIVE_GRADIENT, "s"),
                        (KEY_BORDER_INACTIVE_GRADIENT, "s"),
                        (KEY_BORDER_URGENT_GRADIENT, "s"),
                    ],
                )
            });
        self.touchpad_swipe = self.strip.is_some()
            && strip.is_some_and(|schema| schema_matches(schema, &[(KEY_TOUCHPAD_SWIPE, "s")]));
        self.strip_swipe_fingers = self.strip.is_some()
            && strip
                .is_some_and(|schema| schema_matches(schema, &[(KEY_STRIP_SWIPE_FINGERS, "s")]));
        self.workspace_swipe_fingers = self.strip.is_some()
            && strip.is_some_and(|schema| {
                schema_matches(schema, &[(KEY_WORKSPACE_SWIPE_FINGERS, "s")])
            });
        self.strip_swipe_sensitivity = self.strip.is_some()
            && strip.is_some_and(|schema| {
                schema_matches(schema, &[(KEY_STRIP_SWIPE_SENSITIVITY, "d")])
            });
        self.strip_swipe_friction = self.strip.is_some()
            && strip
                .is_some_and(|schema| schema_matches(schema, &[(KEY_STRIP_SWIPE_FRICTION, "d")]));
        self.open_position = self.strip.is_some()
            && strip
                .is_some_and(|schema| schema_matches(schema, &[(KEY_OPEN_WINDOW_POSITION, "s")]));
        self.strip_centering = self.strip.is_some()
            && strip
                .is_some_and(|schema| schema_matches(schema, &[(KEY_CENTER_FOCUSED_COLUMN, "s")]));
        self.strip_gaps = self.strip.is_some()
            && strip.is_some_and(|schema| schema_matches(schema, &[(KEY_STRIP_GAPS, "i")]));
        self.strip_struts = self.strip.is_some()
            && strip.is_some_and(|schema| {
                schema_matches(
                    schema,
                    &[
                        (KEY_STRUT_LEFT, "i"),
                        (KEY_STRUT_RIGHT, "i"),
                        (KEY_STRUT_TOP, "i"),
                        (KEY_STRUT_BOTTOM, "i"),
                    ],
                )
            });
        self.strip_presets = self.strip.is_some()
            && strip
                .is_some_and(|schema| schema_matches(schema, &[(KEY_PRESET_COLUMN_WIDTHS, "ad")]));
        self.strip_scripting = self.strip.is_some()
            && strip.is_some_and(|schema| schema_matches(schema, &[(KEY_SCRIPTING, "b")]));
        self.strip_insert_hint = self.strip.is_some()
            && strip.is_some_and(|schema| schema_matches(schema, &[(KEY_INSERT_HINT, "b")]));
        self.strip_move_leaves_layout = self.strip.is_some()
            && strip.is_some_and(|schema| schema_matches(schema, &[(KEY_MOVE_LEAVES_LAYOUT, "b")]));
        self.strip_edge_previews = self.strip.is_some()
            && strip.is_some_and(|schema| {
                schema_matches(
                    schema,
                    &[
                        (KEY_EDGE_PREVIEW_ENABLE, "b"),
                        (KEY_EDGE_PREVIEW_SCALE, "d"),
                        (KEY_EDGE_PREVIEW_CLICK_ENABLE, "b"),
                        (KEY_EDGE_PREVIEW_TIMEOUT_ENABLE, "b"),
                        (KEY_EDGE_PREVIEW_TIMEOUT, "i"),
                    ],
                )
            });
        self.strip_keep_named = self.strip.is_some()
            && strip
                .is_some_and(|schema| schema_matches(schema, &[(KEY_KEEP_NAMED_WORKSPACES, "b")]));
        self.strip_open_on = self.strip.is_some()
            && strip
                .is_some_and(|schema| schema_matches(schema, &[(KEY_OPEN_ON_WORKSPACE, "a{ss}")]));
        self.strip_without_top_bar = self.strip.is_some()
            && strip.is_some_and(|schema| {
                schema_matches(schema, &[(KEY_WORKSPACES_WITHOUT_TOP_BAR, "as")])
            });
        self.strip_default_width = self.strip.is_some()
            && strip
                .is_some_and(|schema| schema_matches(schema, &[(KEY_DEFAULT_COLUMN_WIDTH, "d")]));
        self.window_rules = self.strip.is_some()
            && strip.is_some_and(|schema| schema_matches(schema, &[(KEY_WINDOW_RULES, "aa{sv}")]));
        self.strip_hover_max_scroll = self.strip.is_some()
            && strip.is_some_and(|schema| {
                schema_matches(schema, &[(KEY_FOCUS_FOLLOWS_MOUSE_MAX_SCROLL, "d")])
            });
        self.strip_animations = self.strip.is_some()
            && strip.is_some_and(|schema| {
                schema_matches(
                    schema,
                    &[
                        (KEY_ANIMATION_TIME, "d"),
                        (KEY_WORKSPACE_SWITCH_ANIMATION, "s"),
                        (KEY_VIEW_MOVEMENT_ANIMATION, "s"),
                        (KEY_WINDOW_MOVEMENT_ANIMATION, "s"),
                        (KEY_WINDOW_RESIZE_ANIMATION, "s"),
                        (KEY_WINDOW_OPEN_ANIMATION, "s"),
                        (KEY_WINDOW_CLOSE_ANIMATION, "s"),
                    ],
                )
            });
        self.strip_drift_speed = self.strip.is_some()
            && strip.is_some_and(|schema| schema_matches(schema, &[(KEY_DRIFT_SPEED, "i")]));
        self.a11y = a11y
            .filter(|schema| schema_matches(schema, &[(KEY_HIGH_CONTRAST, "b")]))
            .map(|schema| gio::Settings::new_full(schema, backend, None));
        for settings in self.strip.iter().chain(self.a11y.iter()) {
            self.handlers
                .push((settings.clone(), watch(settings, shared.clone())));
        }
    }
    fn from_schemas(
        wm: &gio::SettingsSchema,
        mutter: Option<&gio::SettingsSchema>,
        wayland: Option<&gio::SettingsSchema>,
        backend: Option<&gio::SettingsBackend>,
        shared: Weak<Shared>,
    ) -> Result<Self, ReadError> {
        if !schema_matches(wm, &WM_KEYS) {
            return Err(ReadError("wm preferences key/type mismatch".into()));
        }
        let workspace_names = schema_matches(wm, &[(KEY_WORKSPACE_NAMES, "as")]);
        let wm = gio::Settings::new_full(wm, backend, None);
        let pointer_rest =
            mutter.is_some_and(|schema| schema_matches(schema, &[(KEY_POINTER_REST, "b")]));
        let check_alive =
            mutter.is_some_and(|schema| schema_matches(schema, &[(KEY_CHECK_ALIVE_TIMEOUT, "u")]));
        let mutter = mutter
            .filter(|_| pointer_rest || check_alive)
            .map(|schema| gio::Settings::new_full(schema, backend, None));
        let allow_grabs = wayland
            .is_some_and(|schema| schema_matches(schema, &[(KEY_XWAYLAND_ALLOW_GRABS, "b")]));
        let wayland = wayland
            .filter(|schema| schema_matches(schema, &[(KEY_XWAYLAND_GRAB_ACCESS_RULES, "as")]))
            .map(|schema| gio::Settings::new_full(schema, backend, None));
        let handlers = std::iter::once(&wm)
            .chain(mutter.as_ref())
            .chain(wayland.as_ref())
            .map(|settings| (settings.clone(), watch(settings, shared.clone())))
            .collect();
        Ok(Self {
            wm,
            workspace_names,
            mutter,
            pointer_rest,
            check_alive,
            allow_grabs,
            wayland,
            layout: None,
            strip: None,
            strip_keybindings: None,
            selection_style: false,
            focus_ring: false,
            focus_ring_gradients: false,
            strip_border: false,
            touchpad_swipe: false,
            strip_swipe_fingers: false,
            workspace_swipe_fingers: false,
            strip_swipe_sensitivity: false,
            strip_swipe_friction: false,
            open_position: false,
            strip_centering: false,
            strip_gaps: false,
            strip_struts: false,
            strip_presets: false,
            strip_insert_hint: false,
            strip_move_leaves_layout: false,
            strip_edge_previews: false,
            strip_keep_named: false,
            strip_open_on: false,
            strip_without_top_bar: false,
            strip_default_width: false,
            window_rules: false,
            strip_hover_max_scroll: false,
            strip_animations: false,
            strip_drift_speed: false,
            strip_scripting: false,
            a11y: None,
            mosaic: None,
            launcher: None,
            corners: None,
            workspaces: None,
            scratch: None,
            handlers,
            default_backend: false,
        })
    }
}
impl NativeReader for GioReader {
    #[cfg(test)]
    fn change(&self) {
        if let Some(strip) = &self.strip {
            strip
                .set_string(KEY_OPEN_WINDOW_POSITION, "left")
                .expect("set the open-window-position fixture");
            if self.strip_centering {
                strip
                    .set_string(KEY_CENTER_FOCUSED_COLUMN, "always")
                    .expect("set the center-focused-column fixture");
            }
            if self.strip_gaps {
                strip
                    .set_int(KEY_STRIP_GAPS, 24)
                    .expect("set the strip gaps fixture");
            }
            if self.strip_insert_hint {
                strip
                    .set_boolean(KEY_INSERT_HINT, false)
                    .expect("set the insert-hint fixture");
            }
            if self.strip_move_leaves_layout {
                strip
                    .set_boolean(KEY_MOVE_LEAVES_LAYOUT, false)
                    .expect("set the move-leaves-layout fixture");
            }
            if self.strip_edge_previews {
                strip
                    .set_boolean(KEY_EDGE_PREVIEW_ENABLE, false)
                    .and_then(|()| strip.set_double(KEY_EDGE_PREVIEW_SCALE, 0.3))
                    .and_then(|()| strip.set_boolean(KEY_EDGE_PREVIEW_CLICK_ENABLE, false))
                    .and_then(|()| strip.set_boolean(KEY_EDGE_PREVIEW_TIMEOUT_ENABLE, true))
                    .and_then(|()| strip.set_int(KEY_EDGE_PREVIEW_TIMEOUT, 250))
                    .expect("set the edge-preview fixture");
            }
            if self.strip_presets {
                strip
                    .set_value(KEY_PRESET_COLUMN_WIDTHS, &[0.25, 0.5, 0.75].to_variant())
                    .expect("set the strip width presets fixture");
            }
            if self.strip_swipe_fingers {
                strip
                    .set_string(KEY_STRIP_SWIPE_FINGERS, "four")
                    .expect("set the strip-swipe-fingers fixture");
            }
            if self.workspace_swipe_fingers {
                strip
                    .set_string(KEY_WORKSPACE_SWIPE_FINGERS, "disabled")
                    .expect("set the workspace-swipe-fingers fixture");
            }
            if self.strip_swipe_sensitivity {
                strip
                    .set_double(KEY_STRIP_SWIPE_SENSITIVITY, 2.0)
                    .expect("set the strip-swipe-sensitivity fixture");
            }
            if self.strip_swipe_friction {
                strip
                    .set_double(KEY_STRIP_SWIPE_FRICTION, 4.0)
                    .expect("set the strip-swipe-friction fixture");
            }
            if self.strip_default_width {
                strip
                    .set_double(KEY_DEFAULT_COLUMN_WIDTH, 0.0)
                    .expect("set the default-column-width fixture");
            }
            if self.strip_hover_max_scroll {
                strip
                    .set_double(KEY_FOCUS_FOLLOWS_MOUSE_MAX_SCROLL, 0.25)
                    .expect("set the focus-follows-mouse-max-scroll fixture");
            }
        } else {
            self.wm.set_string(KEY_FOCUS_MODE, "sloppy").unwrap();
            self.wm
                .set_string(KEY_FOCUS_NEW_WINDOWS, "strict")
                .expect("set the focus-new-windows fixture");
            if let Some(wayland) = &self.wayland {
                wayland
                    .set_strv(KEY_XWAYLAND_GRAB_ACCESS_RULES, ["!remote-viewer", "spicy"])
                    .expect("set the Xwayland grab rules fixture");
                wayland
                    .set_boolean(KEY_XWAYLAND_ALLOW_GRABS, true)
                    .expect("set the xwayland-allow-grabs fixture");
            }
            if let Some(launcher) = &self.launcher {
                launcher
                    .set_strv(KEY_LAUNCHER_APP_IDS, ["org.tunaos.compass"])
                    .expect("set the launcher app-ids fixture");
            }
            if let Some(corners) = &self.corners {
                corners
                    .set_strv(KEY_ROUND_CORNER_APP_IDS, ["org.example.Rounded"])
                    .expect("set the round-corner-app-ids fixture");
                if corners
                    .settings_schema()
                    .is_some_and(|schema| schema.has_key(KEY_ROUND_ALL_CORNERS))
                {
                    corners
                        .set_boolean(KEY_ROUND_ALL_CORNERS, true)
                        .expect("set the round-all-corners fixture");
                }
            }
        }
        if let Some(mosaic) = &self.mosaic {
            mosaic
                .set_string(KEY_MOSAIC_OVERFLOW, "new-workspace")
                .expect("set the mosaic overflow fixture");
        }
        if let Some(workspaces) = &self.workspaces {
            workspaces
                .set_boolean(KEY_EDGE_FEEDBACK, true)
                .expect("set the edge-feedback fixture");
        }
    }
    #[cfg(test)]
    fn set_strip_key(&self, key: &str, value: &str) {
        let value = glib::Variant::parse(None, value).expect("parse the strip key fixture");
        let strip = self.strip.as_ref().expect("the strip schema fixture");
        strip
            .set_value(key, &value)
            .expect("set the strip key fixture");
    }
    #[cfg(test)]
    fn set_strip_keybinding(&self, key: &str, accels: &[&str]) {
        let (settings, _) = self.strip_keybindings.as_ref().expect("the shortcuts");
        settings.set_strv(key, accels).expect("set the shortcut");
    }
    #[cfg(test)]
    fn set_workspace_names(&self, names: &[&str]) {
        self.wm
            .set_strv(KEY_WORKSPACE_NAMES, names)
            .expect("set the workspace-names fixture");
    }
    fn read(&mut self) -> Result<RawWmPreferences, ReadError> {
        // Watches connected BEFORE these reads; GSettings emits `changed`
        // only for keys read since. Fixed types bound all data.
        let error = || ReadError("invalid wm preferences value".into());
        let value = |key| self.wm.value(key);
        let mutter = |installed: bool, key: &str| {
            self.mutter
                .as_ref()
                .filter(|_| installed)
                .map(|mutter| mutter.value(key))
        };
        let focus = RawFocusSettings {
            focus_mode: value(KEY_FOCUS_MODE).get::<String>().ok_or_else(error)?,
            focus_new_windows: value(KEY_FOCUS_NEW_WINDOWS)
                .get::<String>()
                .ok_or_else(error)?,
            auto_raise: value(KEY_AUTO_RAISE).get::<bool>().ok_or_else(error)?,
            auto_raise_delay_ms: value(KEY_AUTO_RAISE_DELAY).get::<i32>().ok_or_else(error)?,
            raise_on_click: value(KEY_RAISE_ON_CLICK).get::<bool>().ok_or_else(error)?,
            mouse_button_modifier: value(KEY_MOUSE_BUTTON_MODIFIER)
                .get::<String>()
                .ok_or_else(error)?,
            resize_with_right_button: value(KEY_RESIZE_WITH_RIGHT_BUTTON)
                .get::<bool>()
                .ok_or_else(error)?,
            focus_change_on_pointer_rest: mutter(self.pointer_rest, KEY_POINTER_REST)
                .map(|read| read.get::<bool>().ok_or_else(error))
                .transpose()?,
            check_alive_timeout_ms: mutter(self.check_alive, KEY_CHECK_ALIVE_TIMEOUT)
                .map(|read| read.get::<u32>().ok_or_else(error))
                .transpose()?,
        };
        let xwayland_grab_access_rules = match &self.wayland {
            Some(wayland) => Some(
                wayland
                    .value(KEY_XWAYLAND_GRAB_ACCESS_RULES)
                    .get::<Vec<String>>()
                    .ok_or_else(error)?,
            ),
            None => None,
        };
        let xwayland_allow_grabs = match &self.wayland {
            Some(wayland) if self.allow_grabs => Some(
                wayland
                    .value(KEY_XWAYLAND_ALLOW_GRABS)
                    .get::<bool>()
                    .ok_or_else(error)?,
            ),
            _ => None,
        };
        let strip = match &self.strip {
            Some(strip) => Some(RawStripSettings {
                focus_indicator: strip
                    .value(KEY_FOCUS_INDICATOR)
                    .get::<String>()
                    .ok_or_else(error)?,
                selection_style: if self.selection_style {
                    let pixels = |key| strip.value(key).get::<i32>().ok_or_else(error);
                    Some(RawSelectionStyle {
                        size: pixels(KEY_SELECTION_BORDER_SIZE)?,
                        radius: pixels(KEY_SELECTION_BORDER_RADIUS)?,
                    })
                } else {
                    None
                },
                focus_ring: if self.focus_ring {
                    let text = |key| strip.value(key).get::<String>().ok_or_else(error);
                    Some(RawFocusRing {
                        width: strip
                            .value(KEY_FOCUS_RING_WIDTH)
                            .get::<i32>()
                            .ok_or_else(error)?,
                        active: text(KEY_FOCUS_RING_ACTIVE_COLOR)?,
                        inactive: text(KEY_FOCUS_RING_INACTIVE_COLOR)?,
                        urgent: text(KEY_FOCUS_RING_URGENT_COLOR)?,
                        gradients: if self.focus_ring_gradients {
                            Some(RawRingGradients {
                                active: text(KEY_FOCUS_RING_ACTIVE_GRADIENT)?,
                                inactive: text(KEY_FOCUS_RING_INACTIVE_GRADIENT)?,
                                urgent: text(KEY_FOCUS_RING_URGENT_GRADIENT)?,
                            })
                        } else {
                            None
                        },
                    })
                } else {
                    None
                },
                border: if self.strip_border {
                    let text = |key| strip.value(key).get::<String>().ok_or_else(error);
                    Some(RawFocusRing {
                        width: strip
                            .value(KEY_BORDER_WIDTH)
                            .get::<i32>()
                            .ok_or_else(error)?,
                        active: text(KEY_BORDER_ACTIVE_COLOR)?,
                        inactive: text(KEY_BORDER_INACTIVE_COLOR)?,
                        urgent: text(KEY_BORDER_URGENT_COLOR)?,
                        gradients: Some(RawRingGradients {
                            active: text(KEY_BORDER_ACTIVE_GRADIENT)?,
                            inactive: text(KEY_BORDER_INACTIVE_GRADIENT)?,
                            urgent: text(KEY_BORDER_URGENT_GRADIENT)?,
                        }),
                    })
                } else {
                    None
                },
                touchpad_swipe: if self.touchpad_swipe {
                    Some(
                        strip
                            .value(KEY_TOUCHPAD_SWIPE)
                            .get::<String>()
                            .ok_or_else(error)?,
                    )
                } else {
                    None
                },
                strip_swipe_fingers: if self.strip_swipe_fingers {
                    Some(
                        strip
                            .value(KEY_STRIP_SWIPE_FINGERS)
                            .get::<String>()
                            .ok_or_else(error)?,
                    )
                } else {
                    None
                },
                workspace_swipe_fingers: if self.workspace_swipe_fingers {
                    Some(
                        strip
                            .value(KEY_WORKSPACE_SWIPE_FINGERS)
                            .get::<String>()
                            .ok_or_else(error)?,
                    )
                } else {
                    None
                },
                strip_swipe_sensitivity: if self.strip_swipe_sensitivity {
                    let value = strip.value(KEY_STRIP_SWIPE_SENSITIVITY).get::<f64>();
                    swipe_multiplier(value.ok_or_else(error)?)
                } else {
                    None
                },
                strip_swipe_friction: if self.strip_swipe_friction {
                    let value = strip.value(KEY_STRIP_SWIPE_FRICTION).get::<f64>();
                    swipe_multiplier(value.ok_or_else(error)?)
                } else {
                    None
                },
                center_focused_column: if self.strip_centering {
                    Some(
                        strip
                            .value(KEY_CENTER_FOCUSED_COLUMN)
                            .get::<String>()
                            .ok_or_else(error)?,
                    )
                } else {
                    None
                },
                gaps: if self.strip_gaps {
                    Some(strip.value(KEY_STRIP_GAPS).get::<i32>().ok_or_else(error)?)
                } else {
                    None
                },
                struts: if self.strip_struts {
                    let strut = |key| strip.value(key).get::<i32>().ok_or_else(error);
                    Some(crate::windows::StripStruts {
                        left: strut(KEY_STRUT_LEFT)?,
                        right: strut(KEY_STRUT_RIGHT)?,
                        top: strut(KEY_STRUT_TOP)?,
                        bottom: strut(KEY_STRUT_BOTTOM)?,
                    })
                } else {
                    None
                },
                scripting: if self.strip_scripting {
                    Some(strip.value(KEY_SCRIPTING).get::<bool>().ok_or_else(error)?)
                } else {
                    None
                },
                insert_hint: if self.strip_insert_hint {
                    Some(
                        strip
                            .value(KEY_INSERT_HINT)
                            .get::<bool>()
                            .ok_or_else(error)?,
                    )
                } else {
                    None
                },
                move_leaves_layout: if self.strip_move_leaves_layout {
                    Some(
                        strip
                            .value(KEY_MOVE_LEAVES_LAYOUT)
                            .get::<bool>()
                            .ok_or_else(error)?,
                    )
                } else {
                    None
                },
                edge_previews: if self.strip_edge_previews {
                    let flag = |key| strip.value(key).get::<bool>().ok_or_else(error);
                    let ms = strip
                        .value(KEY_EDGE_PREVIEW_TIMEOUT)
                        .get::<i32>()
                        .ok_or_else(error)?;
                    Some(crate::windows::EdgePreviewSettings {
                        enabled: flag(KEY_EDGE_PREVIEW_ENABLE)?,
                        scale: strip
                            .value(KEY_EDGE_PREVIEW_SCALE)
                            .get::<f64>()
                            .ok_or_else(error)?,
                        click: flag(KEY_EDGE_PREVIEW_CLICK_ENABLE)?,
                        timeout_enabled: flag(KEY_EDGE_PREVIEW_TIMEOUT_ENABLE)?,
                        timeout: Duration::from_millis(ms.clamp(0, 10_000).unsigned_abs().into()),
                    })
                } else {
                    None
                },
                keep_named_workspaces: if self.strip_keep_named {
                    Some(
                        strip
                            .value(KEY_KEEP_NAMED_WORKSPACES)
                            .get::<bool>()
                            .ok_or_else(error)?,
                    )
                } else {
                    None
                },
                open_on_workspace: if self.strip_open_on {
                    Some(
                        strip
                            .value(KEY_OPEN_ON_WORKSPACE)
                            .get::<HashMap<String, String>>()
                            .ok_or_else(error)?,
                    )
                } else {
                    None
                },
                workspaces_without_top_bar: if self.strip_without_top_bar {
                    Some(
                        strip
                            .value(KEY_WORKSPACES_WITHOUT_TOP_BAR)
                            .get::<Vec<String>>()
                            .ok_or_else(error)?,
                    )
                } else {
                    None
                },
                preset_column_widths: if self.strip_presets {
                    let widths = strip
                        .value(KEY_PRESET_COLUMN_WIDTHS)
                        .get::<Vec<f64>>()
                        .ok_or_else(error)?;
                    if widths
                        .iter()
                        .any(|width| !width.is_finite() || *width <= 0.0 || *width > 1.0)
                    {
                        return Err(ReadError("invalid strip preset-column-widths value".into()));
                    }
                    Some(widths)
                } else {
                    None
                },
                default_column_width: if self.strip_default_width {
                    Some(
                        strip
                            .value(KEY_DEFAULT_COLUMN_WIDTH)
                            .get::<f64>()
                            .ok_or_else(error)?,
                    )
                } else {
                    None
                },
                window_rules: if self.window_rules {
                    Some(
                        strip
                            .value(KEY_WINDOW_RULES)
                            .get::<Vec<RawRule>>()
                            .ok_or_else(error)?,
                    )
                } else {
                    None
                },
                focus_follows_mouse_max_scroll: if self.strip_hover_max_scroll {
                    Some(
                        strip
                            .value(KEY_FOCUS_FOLLOWS_MOUSE_MAX_SCROLL)
                            .get::<f64>()
                            .ok_or_else(error)?,
                    )
                } else {
                    None
                },
                animations: if self.strip_animations {
                    let text = |key| strip.value(key).get::<String>().ok_or_else(error);
                    Some(AnimationKeys {
                        time: strip
                            .value(KEY_ANIMATION_TIME)
                            .get::<f64>()
                            .ok_or_else(error)?,
                        workspace_switch: text(KEY_WORKSPACE_SWITCH_ANIMATION)?,
                        view_movement: text(KEY_VIEW_MOVEMENT_ANIMATION)?,
                        window_movement: text(KEY_WINDOW_MOVEMENT_ANIMATION)?,
                        window_resize: text(KEY_WINDOW_RESIZE_ANIMATION)?,
                        window_open: text(KEY_WINDOW_OPEN_ANIMATION)?,
                        window_close: text(KEY_WINDOW_CLOSE_ANIMATION)?,
                    })
                } else {
                    None
                },
                drift_speed: if self.strip_drift_speed {
                    Some(
                        strip
                            .value(KEY_DRIFT_SPEED)
                            .get::<i32>()
                            .ok_or_else(error)?,
                    )
                } else {
                    None
                },
                open_window_position: if self.open_position {
                    Some(
                        strip
                            .value(KEY_OPEN_WINDOW_POSITION)
                            .get::<String>()
                            .ok_or_else(error)?,
                    )
                } else {
                    None
                },
            }),
            None => None,
        };
        let mut strip_keybindings = Vec::new();
        if let Some((settings, keys)) = &self.strip_keybindings {
            for key in keys {
                let accels = settings.value(key).get::<Vec<String>>().ok_or_else(error)?;
                strip_keybindings.push(((*key).to_owned(), accels));
            }
        }
        let high_contrast = match &self.a11y {
            Some(a11y) => Some(
                a11y.value(KEY_HIGH_CONTRAST)
                    .get::<bool>()
                    .ok_or_else(error)?,
            ),
            None => None,
        };
        let layout = self.layout.as_ref().map(|settings| RawLayout {
            mode: LayoutMode::from_nick(&settings.string(KEY_LAYOUT_MODE)),
            previous: LayoutMode::from_nick(&settings.string(KEY_PREVIOUS_LAYOUT_MODE)),
            // Stamped by `Shared::run`.
            writes_seen: 0,
        });
        let mosaic_overflow = match &self.mosaic {
            Some(mosaic) => Some(
                mosaic
                    .value(KEY_MOSAIC_OVERFLOW)
                    .get::<String>()
                    .ok_or_else(error)?,
            ),
            None => None,
        };
        let launcher_app_ids = match &self.launcher {
            Some(launcher) => Some(
                launcher
                    .value(KEY_LAUNCHER_APP_IDS)
                    .get::<Vec<String>>()
                    .ok_or_else(error)?,
            ),
            None => None,
        };
        let round_corner_app_ids = match &self.corners {
            Some(corners) => Some(
                corners
                    .value(KEY_ROUND_CORNER_APP_IDS)
                    .get::<Vec<String>>()
                    .ok_or_else(error)?,
            ),
            None => None,
        };
        let round_all_corners = self
            .corners
            .as_ref()
            .filter(|corners| {
                corners
                    .settings_schema()
                    .is_some_and(|schema| schema_matches(&schema, &[(KEY_ROUND_ALL_CORNERS, "b")]))
            })
            .map(|corners| corners.boolean(KEY_ROUND_ALL_CORNERS));
        let edge_feedback = match &self.workspaces {
            Some(workspaces) => Some(
                workspaces
                    .value(KEY_EDGE_FEEDBACK)
                    .get::<bool>()
                    .ok_or_else(error)?,
            ),
            None => None,
        };
        let workspace_names = if self.workspace_names {
            Some(
                value(KEY_WORKSPACE_NAMES)
                    .get::<Vec<String>>()
                    .ok_or_else(error)?,
            )
        } else {
            None
        };
        let scratch_overlay_windows = match &self.scratch {
            Some(scratch) => Some(
                scratch
                    .value(KEY_OVERLAY_WINDOWS)
                    .get::<Vec<String>>()
                    .ok_or_else(error)?,
            ),
            None => None,
        };
        Ok(RawWmPreferences {
            focus,
            xwayland_grab_access_rules,
            xwayland_allow_grabs,
            strip,
            strip_keybindings,
            high_contrast,
            layout,
            mosaic_overflow,
            launcher_app_ids,
            round_corner_app_ids,
            round_all_corners,
            edge_feedback,
            workspace_names,
            scratch_overlay_windows,
        })
    }
    fn write_layout_mode(&mut self, mode: LayoutMode) {
        self.write_layout(KEY_LAYOUT_MODE, mode);
    }
    fn write_previous_layout_mode(&mut self, mode: LayoutMode) {
        self.write_layout(KEY_PREVIOUS_LAYOUT_MODE, mode);
    }
    fn write_open_window_position(&mut self, nick: &'static str) {
        self.write_position(nick);
    }
    fn write_center_focused_column(&mut self, nick: &'static str) {
        self.write_centering(nick);
    }
}
impl GioReader {
    /// Set `key` of `settings` to `value`, unless it has it.
    fn set_string(&self, settings: &gio::Settings, key: &str, value: &str) {
        fn set(settings: &gio::Settings, key: &str, value: &str) {
            if settings.string(key) != value {
                let _ = settings.set_string(key, value);
            }
        }
        let schema = settings.settings_schema().map(|schema| schema.id());
        match schema.filter(|_| self.default_backend) {
            // A `Settings` stays on its thread: the write opens its own.
            Some(schema) => {
                let (key, value) = (key.to_owned(), value.to_owned());
                crate::settings_backend::run(move || {
                    set(&gio::Settings::new(&schema), &key, &value);
                });
            }
            None => set(settings, key, value),
        }
    }
    fn write_layout(&self, key: &str, mode: LayoutMode) {
        if let Some(layout) = &self.layout {
            self.set_string(layout, key, mode.nick());
        }
    }
    fn write_position(&self, nick: &str) {
        if let Some(strip) = self.strip.as_ref().filter(|_| self.open_position) {
            self.set_string(strip, KEY_OPEN_WINDOW_POSITION, nick);
        }
    }
    fn write_centering(&self, nick: &str) {
        if let Some(strip) = self.strip.as_ref().filter(|_| self.strip_centering) {
            self.set_string(strip, KEY_CENTER_FOCUSED_COLUMN, nick);
        }
    }
}
impl Drop for GioReader {
    fn drop(&mut self) {
        for (settings, handler) in self.handlers.drain(..) {
            settings.disconnect(handler);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::focus_policy::{FocusMode, FocusNewWindows, FocusPolicy};
    use crate::settings_backend::testing::{gsettings, in_keyfile_child, reload_mid_write};
    use std::sync::mpsc;

    const HARNESS_LIMIT: Duration = Duration::from_secs(10);

    fn wake_loop() -> (Wake, calloop::EventLoop<'static, usize>) {
        let (wake, source) = Wake::new().unwrap();
        let loop_ = calloop::EventLoop::try_new().unwrap();
        loop_
            .handle()
            .insert_source(source, |_, _, count| *count += 1)
            .unwrap();
        (wake, loop_)
    }

    fn completed(
        reader: &Reader,
        loop_: &mut calloop::EventLoop<usize>,
        poll_at: Instant,
    ) -> RawWmPreferences {
        let deadline = Instant::now() + HARNESS_LIMIT;
        let mut count = 0;
        loop {
            if let Some(raw) = reader.poll(poll_at) {
                return raw;
            }
            let now = Instant::now();
            assert!(now < deadline, "actual worker failed to publish completion");
            loop_.dispatch(Some(deadline - now), &mut count).unwrap();
        }
    }

    fn retire(reader: &Reader) {
        reader.shared.quarantine();
        let deadline = Instant::now() + HARNESS_LIMIT;
        while !reader.owner.as_ref().unwrap().is_finished() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    }

    /// Compile a schema list into `dir` with the real schema compiler.
    fn compile(dir: &std::path::Path, xml: &str) {
        std::fs::write(dir.join("proof.gschema.xml"), xml).unwrap();
        assert!(
            std::process::Command::new("timeout")
                .args(["--kill-after=2s", "10s", "glib-compile-schemas"])
                .arg(dir)
                .status()
                .unwrap()
                .success(),
            "required real schema compiler must execute"
        );
    }

    const WM_XML: &str = "<schema id='org.gnome.desktop.wm.preferences' path='/tuna/wm-proof/'>\
        <key name='focus-mode' enum='org.gnome.desktop.GDesktopFocusMode'><default>'click'</default></key>\
        <key name='focus-new-windows' enum='org.gnome.desktop.GDesktopFocusNewWindows'><default>'smart'</default></key>\
        <key name='auto-raise' type='b'><default>false</default></key>\
        <key name='auto-raise-delay' type='i'><default>500</default></key>\
        <key name='raise-on-click' type='b'><default>true</default></key>\
        <key name='mouse-button-modifier' type='s'><default>'&lt;Super&gt;'</default></key>\
        <key name='resize-with-right-button' type='b'><default>false</default></key>\
        </schema>";
    const ENUM_XML: &str = "<enum id='org.gnome.desktop.GDesktopFocusMode'>\
        <value nick='click' value='0'/><value nick='sloppy' value='1'/><value nick='mouse' value='2'/>\
        </enum><enum id='org.gnome.desktop.GDesktopFocusNewWindows'>\
        <value nick='smart' value='0'/><value nick='strict' value='1'/>\
        </enum>";
    const MUTTER_XML: &str = "<schema id='org.gnome.mutter' path='/tuna/mutter-proof/'>\
        <key name='focus-change-on-pointer-rest' type='b'><default>false</default></key>\
        </schema>";
    const WAYLAND_XML: &str =
        "<schema id='org.gnome.mutter.wayland' path='/tuna/mutter-wayland-proof/'>\
        <key name='xwayland-grab-access-rules' type='as'><default>[]</default></key>\
        <key name='xwayland-allow-grabs' type='b'><default>false</default></key>\
        </schema>";
    const LAUNCHER_XML: &str = "<schema id='org.tuna.shell.launcher' path='/tuna/launcher-proof/'>\
        <key name='app-ids' type='as'><default>[]</default></key>\
        </schema>";
    const CORNERS_XML: &str = "<schema id='org.tuna.shell.wm' path='/tuna/corners-proof/'>\
        <key name='round-corner-app-ids' type='as'><default>['zen']</default></key>\
        <key name='round-all-corners' type='b'><default>false</default></key>\
        </schema>";
    const STRIP_XML: &str = "<enum id='org.tuna.shell.OpenWindowPosition'>\
        <value nick='right' value='0'/><value nick='left' value='1'/>\
        </enum><enum id='org.tuna.shell.CenterFocusedColumn'>\
        <value nick='never' value='0'/><value nick='always' value='1'/>\
        <value nick='on-overflow' value='2'/><value nick='edge' value='3'/>\
        </enum><enum id='org.tuna.shell.StripSwipeFingers'>\
        <value nick='three' value='0'/><value nick='four' value='1'/>\
        <value nick='disabled' value='2'/>\
        </enum><schema id='org.tuna.shell.strip' path='/tuna/strip-proof/'>\
        <key name='strip-swipe-fingers' enum='org.tuna.shell.StripSwipeFingers'><default>'three'</default></key>\
        <key name='workspace-swipe-fingers' enum='org.tuna.shell.StripSwipeFingers'><default>'three'</default></key>\
        <key name='strip-swipe-sensitivity' type='d'><range min='0.1' max='10.0'/><default>1.0</default></key>\
        <key name='strip-swipe-friction' type='d'><range min='0.1' max='10.0'/><default>1.0</default></key>\
        <key name='focus-indicator' type='s'><default>'follow'</default></key>\
        <key name='open-window-position' enum='org.tuna.shell.OpenWindowPosition'><default>'right'</default></key>\
        <key name='center-focused-column' enum='org.tuna.shell.CenterFocusedColumn'><default>'never'</default></key>\
        <key name='gaps' type='i'><default>16</default></key>\
        <key name='preset-column-widths' type='ad'><default>[0.3333333333, 0.5, 0.6666666667]</default></key>\
        <key name='insert-hint' type='b'><default>true</default></key>\
        <key name='move-leaves-layout' type='b'><default>true</default></key>\
        <key name='edge-preview-enable' type='b'><default>true</default></key>\
        <key name='edge-preview-scale' type='d'><range min='0.05' max='0.5'/><default>0.15</default></key>\
        <key name='edge-preview-click-enable' type='b'><default>true</default></key>\
        <key name='edge-preview-timeout-enable' type='b'><default>false</default></key>\
        <key name='edge-preview-timeout' type='i'><range min='0' max='10000'/><default>800</default></key>\
        <key name='default-column-width' type='d'><range min='0.0' max='1.0'/><default>0.5</default></key>\
        <key name='focus-follows-mouse-max-scroll' type='d'><range min='0.0' max='1.0'/><default>0.0</default></key>\
        </schema>";

    const MOSAIC_XML: &str = "<enum id='org.tuna.shell.MosaicOverflow'>\
        <value nick='transient' value='0'/><value nick='new-workspace' value='1'/>\
        </enum><schema id='org.tuna.shell.mosaic' path='/tuna/mosaic-proof/'>\
        <key name='overflow' enum='org.tuna.shell.MosaicOverflow'><default>'transient'</default></key>\
        </schema>";

    const WORKSPACES_XML: &str =
        "<schema id='org.tuna.shell.workspaces' path='/tuna/workspaces-proof/'>\
        <key name='edge-feedback' type='b'><default>false</default></key>\
        </schema>";
    const SCRATCH_XML: &str =
        "<schema id='org.tuna.shell.scratch' path='/tuna/scratch-proof/'>\
        <key name='overlay-windows' type='as'><default>['org.tunaos.Quickcast:Quickcast Webcam']</default></key>\
        </schema>";

    fn gio_reader(
        wake: &Wake,
        dir: std::path::PathBuf,
        with_mutter: bool,
        with_wayland: bool,
    ) -> Reader {
        Reader::with_factory(
            wake,
            Box::new(move |shared| {
                let schemas = gio::SettingsSchemaSource::from_directory(&dir, None, false).unwrap();
                let wm = schemas.lookup(WM_SCHEMA, false).unwrap();
                let mutter = with_mutter
                    .then(|| schemas.lookup(MUTTER_SCHEMA, false))
                    .flatten();
                let wayland = with_wayland
                    .then(|| schemas.lookup(WAYLAND_SCHEMA, false))
                    .flatten();
                let backend = gio::memory_settings_backend_new();
                let mut reader = GioReader::from_schemas(
                    &wm,
                    mutter.as_ref(),
                    wayland.as_ref(),
                    Some(&backend),
                    shared.clone(),
                )?;
                reader.add_layout_schemas(
                    schemas.lookup(LAYOUT_SCHEMA, false).as_ref(),
                    None,
                    None,
                    Some(&backend),
                    shared.clone(),
                );
                let strip = schemas.lookup(STRIP_SCHEMA, false);
                reader.add_strip_schemas(strip.as_ref(), None, Some(&backend), shared.clone());
                let strip_keys = schemas.lookup(STRIP_KEYBINDINGS_SCHEMA, false);
                reader.add_strip_keybindings_schema(
                    strip_keys.as_ref(),
                    Some(&backend),
                    shared.clone(),
                );
                let mosaic = schemas.lookup(MOSAIC_SCHEMA, false);
                reader.add_mosaic_schema(mosaic.as_ref(), Some(&backend), shared.clone());
                let launcher = schemas.lookup(LAUNCHER_SCHEMA, false);
                reader.add_launcher_schema(launcher.as_ref(), Some(&backend), shared.clone());
                let corners = schemas.lookup(LAYOUT_SCHEMA, false);
                reader.add_corners_schema(corners.as_ref(), Some(&backend), shared.clone());
                let workspaces = schemas.lookup(WORKSPACES_SCHEMA, false);
                reader.add_workspaces_schema(workspaces.as_ref(), Some(&backend), shared);
                Ok(Box::new(reader))
            }),
            HARNESS_LIMIT,
        )
    }

    #[test]
    fn actual_gio_watch_delivers_live_focus_mode_changes_on_the_owned_context() {
        let dir = tempfile::tempdir().unwrap();
        compile(
            dir.path(),
            &format!("<schemalist>{ENUM_XML}{WM_XML}{MUTTER_XML}{WAYLAND_XML}</schemalist>"),
        );
        let (wake, mut loop_) = wake_loop();
        // A frozen poll clock: only the genuine changed callback may
        // schedule the second read, never the periodic re-read.
        let poll_at = Instant::now();
        let reader = gio_reader(&wake, dir.path().to_path_buf(), true, true);
        let first = completed(&reader, &mut loop_, poll_at);
        assert_eq!(first.focus.focus_mode, "click");
        assert_eq!(first.focus.focus_new_windows, "smart");
        assert_eq!(first.focus.mouse_button_modifier, "<Super>");
        assert_eq!(first.focus.focus_change_on_pointer_rest, Some(false));
        assert_eq!(first.focus.check_alive_timeout_ms, None);
        assert_eq!(first.xwayland_grab_access_rules, Some(Vec::new()));
        assert_eq!(first.xwayland_allow_grabs, Some(false), "Mutter's default");
        assert_eq!(reader.status(), CacheStatus::Fresh);
        let source = glib::idle_source_new(
            Some("tuna-wm-preferences-watch-proof"),
            glib::Priority::DEFAULT,
            || {
                LOCAL.with(|local| {
                    local
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .native
                        .as_ref()
                        .unwrap()
                        .change();
                });
                glib::ControlFlow::Break
            },
        );
        source.attach(Some(&reader.shared.context));
        let changed = completed(&reader, &mut loop_, poll_at);
        assert_eq!(changed.focus.focus_mode, "sloppy");
        assert_eq!(changed.focus.focus_new_windows, "strict");
        assert_eq!(
            changed.xwayland_grab_access_rules,
            Some(vec!["!remote-viewer".to_owned(), "spicy".to_owned()])
        );
        assert_eq!(changed.xwayland_allow_grabs, Some(true));
        let mut policy = FocusPolicy::default();
        policy.apply(&changed.focus);
        assert_eq!(policy.mode, FocusMode::Sloppy);
        assert_eq!(policy.focus_new_windows, FocusNewWindows::Strict);
        assert!(!policy.focus_change_on_pointer_rest);
        retire(&reader);
        assert_eq!(reader.next_deadline(Instant::now()), None);
    }

    #[test]
    fn actual_gio_watch_delivers_live_strip_layout_setting_changes_on_owned_context() {
        let dir = tempfile::tempdir().unwrap();
        compile(
            dir.path(),
            &format!("<schemalist>{ENUM_XML}{WM_XML}{STRIP_XML}</schemalist>"),
        );
        let (wake, mut loop_) = wake_loop();
        let poll_at = Instant::now();
        let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
        let first = completed(&reader, &mut loop_, poll_at);
        assert_eq!(
            first
                .strip
                .as_ref()
                .and_then(|strip| strip.open_window_position.as_deref()),
            Some("right")
        );
        assert_eq!(
            first
                .strip
                .as_ref()
                .and_then(|strip| strip.center_focused_column.as_deref()),
            Some("never")
        );
        assert_eq!(first.strip.as_ref().and_then(|strip| strip.gaps), Some(16));
        assert_eq!(
            first.strip.as_ref().and_then(|strip| strip.insert_hint),
            Some(true)
        );
        assert_eq!(
            first.strip.as_ref().and_then(|strip| strip.edge_previews),
            Some(crate::windows::EdgePreviewSettings::default())
        );
        assert_eq!(
            first
                .strip
                .as_ref()
                .and_then(|strip| strip.move_leaves_layout),
            Some(true)
        );
        assert_eq!(
            first
                .strip
                .as_ref()
                .and_then(|strip| strip.preset_column_widths.as_deref()),
            Some([0.3333333333, 0.5, 0.6666666667].as_slice())
        );
        assert_eq!(
            first
                .strip
                .as_ref()
                .and_then(|strip| strip.default_column_width),
            Some(0.5)
        );
        assert_eq!(
            first
                .strip
                .as_ref()
                .and_then(|strip| strip.focus_follows_mouse_max_scroll),
            Some(0.0)
        );
        let fingers = |read: &RawWmPreferences| {
            let strip = read.strip.as_ref()?;
            strip.strip_swipe_fingers.clone()
        };
        assert_eq!(fingers(&first).as_deref(), Some("three"));
        let workspace_fingers = |read: &RawWmPreferences| {
            let strip = read.strip.as_ref()?;
            strip.workspace_swipe_fingers.clone()
        };
        assert_eq!(workspace_fingers(&first).as_deref(), Some("three"));
        let tuning = |read: &RawWmPreferences| {
            let strip = read.strip.as_ref()?;
            Some((strip.strip_swipe_sensitivity?, strip.strip_swipe_friction?))
        };
        assert_eq!(tuning(&first), Some((1.0, 1.0)));

        let source = glib::idle_source_new(
            Some("tuna-wm-preferences-open-position-watch-proof"),
            glib::Priority::DEFAULT,
            || {
                LOCAL.with(|local| {
                    local
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .native
                        .as_ref()
                        .unwrap()
                        .change();
                });
                glib::ControlFlow::Break
            },
        );
        source.attach(Some(&reader.shared.context));
        let changed = completed(&reader, &mut loop_, poll_at);
        assert_eq!(
            changed
                .strip
                .as_ref()
                .and_then(|strip| strip.open_window_position.as_deref()),
            Some("left")
        );
        assert_eq!(
            changed
                .strip
                .as_ref()
                .and_then(|strip| strip.center_focused_column.as_deref()),
            Some("always")
        );
        assert_eq!(
            changed.strip.as_ref().and_then(|strip| strip.gaps),
            Some(24)
        );
        assert_eq!(
            changed.strip.as_ref().and_then(|strip| strip.insert_hint),
            Some(false)
        );
        assert_eq!(
            changed.strip.as_ref().and_then(|strip| strip.edge_previews),
            Some(crate::windows::EdgePreviewSettings {
                enabled: false,
                scale: 0.3,
                click: false,
                timeout_enabled: true,
                timeout: Duration::from_millis(250),
            })
        );
        assert_eq!(
            changed
                .strip
                .as_ref()
                .and_then(|strip| strip.move_leaves_layout),
            Some(false)
        );
        assert_eq!(
            changed
                .strip
                .as_ref()
                .and_then(|strip| strip.preset_column_widths.as_deref()),
            Some([0.25, 0.5, 0.75].as_slice())
        );
        assert_eq!(
            changed
                .strip
                .as_ref()
                .and_then(|strip| strip.default_column_width),
            Some(0.0)
        );
        assert_eq!(
            changed
                .strip
                .as_ref()
                .and_then(|strip| strip.focus_follows_mouse_max_scroll),
            Some(0.25)
        );
        assert_eq!(fingers(&changed).as_deref(), Some("four"));
        assert_eq!(workspace_fingers(&changed).as_deref(), Some("disabled"));
        assert_eq!(tuning(&changed), Some((2.0, 4.0)));
        retire(&reader);
    }

    /// Each key alone must cause the re-read. The test above changes many
    /// keys at once, so one the watch missed would hide behind the others.
    #[test]
    fn each_strip_key_changed_alone_is_read_live() {
        // A slice, not a counted array: two PRs that each add a key merge cleanly,
        // but a count both raised to the same number no longer compiles.
        const CHANGES: &[(&str, &str)] = &[
            (KEY_FOCUS_INDICATOR, "'ring'"),
            (KEY_SELECTION_BORDER_SIZE, "14"),
            (KEY_SELECTION_BORDER_RADIUS, "0"),
            (KEY_FOCUS_RING_WIDTH, "8"),
            (KEY_FOCUS_RING_ACTIVE_COLOR, "'#ff0000'"),
            (KEY_FOCUS_RING_INACTIVE_COLOR, "'#00ff00'"),
            (KEY_FOCUS_RING_URGENT_COLOR, "'#0000ff'"),
            (KEY_FOCUS_RING_ACTIVE_GRADIENT, "'#ff0000 #0000ff'"),
            (KEY_FOCUS_RING_INACTIVE_GRADIENT, "'#00ff00 #000000 90'"),
            (KEY_FOCUS_RING_URGENT_GRADIENT, "'#0000ff #ffffff 45'"),
            (KEY_BORDER_WIDTH, "6"),
            (KEY_BORDER_ACTIVE_COLOR, "'#00ffff'"),
            (KEY_BORDER_INACTIVE_COLOR, "'#ff00ff'"),
            (KEY_BORDER_URGENT_COLOR, "'#ffff00'"),
            (KEY_BORDER_ACTIVE_GRADIENT, "'#00ffff #000000'"),
            (KEY_BORDER_INACTIVE_GRADIENT, "'#ff00ff #000000 90'"),
            (KEY_BORDER_URGENT_GRADIENT, "'#ffff00 #000000 45'"),
            (KEY_CENTER_FOCUSED_COLUMN, "'on-overflow'"),
            (KEY_STRIP_GAPS, "24"),
            (KEY_STRUT_LEFT, "40"),
            (KEY_STRUT_RIGHT, "24"),
            (KEY_STRUT_TOP, "10"),
            (KEY_STRUT_BOTTOM, "30"),
            (KEY_PRESET_COLUMN_WIDTHS, "[0.25, 0.75]"),
            (KEY_INSERT_HINT, "false"),
            (KEY_MOVE_LEAVES_LAYOUT, "false"),
            (KEY_EDGE_PREVIEW_ENABLE, "false"),
            (KEY_EDGE_PREVIEW_SCALE, "0.3"),
            (KEY_EDGE_PREVIEW_CLICK_ENABLE, "false"),
            (KEY_EDGE_PREVIEW_TIMEOUT_ENABLE, "true"),
            (KEY_EDGE_PREVIEW_TIMEOUT, "250"),
            (KEY_KEEP_NAMED_WORKSPACES, "true"),
            (KEY_OPEN_ON_WORKSPACE, "{'org.gnome.Geary': 'Mail'}"),
            (KEY_WORKSPACES_WITHOUT_TOP_BAR, "['Mail']"),
            (KEY_DEFAULT_COLUMN_WIDTH, "0.25"),
            (
                KEY_WINDOW_RULES,
                "[{'app-id': <'a'>, 'default-column-width': <0.75>}]",
            ),
            (KEY_FOCUS_FOLLOWS_MOUSE_MAX_SCROLL, "0.25"),
            (KEY_OPEN_WINDOW_POSITION, "'left'"),
            (KEY_TOUCHPAD_SWIPE, "'gnome'"),
            (KEY_STRIP_SWIPE_FINGERS, "'four'"),
            (KEY_WORKSPACE_SWIPE_FINGERS, "'disabled'"),
            (KEY_STRIP_SWIPE_SENSITIVITY, "2.0"),
            (KEY_STRIP_SWIPE_FRICTION, "4.0"),
            (KEY_ANIMATION_TIME, "0.1"),
            (KEY_WORKSPACE_SWITCH_ANIMATION, "'off'"),
            (KEY_VIEW_MOVEMENT_ANIMATION, "'off'"),
            (KEY_WINDOW_MOVEMENT_ANIMATION, "'off'"),
            (KEY_WINDOW_RESIZE_ANIMATION, "'off'"),
            (KEY_WINDOW_OPEN_ANIMATION, "'off'"),
            (KEY_WINDOW_CLOSE_ANIMATION, "'spring'"),
            (KEY_DRIFT_SPEED, "5"),
            (KEY_SCRIPTING, "true"),
        ];
        // Keys only a shell reads, never the compositor. The GTK shell's
        // `workspace_names` tests cover its keys; the `shell-host` model tests
        // and `runa/switcher-layers` cover Runa's `switcher-floating-separately`.
        const SHELL_ONLY: &[&str] = &[
            "show-bar-indicators",
            "switcher-floating-separately",
            "workspace-backgrounds",
            "workspace-colors",
            "workspace-directories",
        ];
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("ship.gschema.xml"),
            include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"),
        )
        .unwrap();
        compile(
            dir.path(),
            &format!("<schemalist>{ENUM_XML}{WM_XML}</schemalist>"),
        );
        // A key added to the shipped schema must be added to a list above too.
        let schemas = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        let mut shipped: Vec<String> = schemas
            .lookup(STRIP_SCHEMA, false)
            .unwrap()
            .list_keys()
            .iter()
            .map(|key| key.to_string())
            .collect();
        shipped.sort();
        let mut covered: Vec<&str> = CHANGES.iter().map(|(key, _)| *key).collect();
        covered.extend(SHELL_ONLY);
        covered.sort();
        assert_eq!(shipped, covered);

        let (wake, mut loop_) = wake_loop();
        // A frozen poll clock: only the `changed` callback may re-read.
        let poll_at = Instant::now();
        let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
        let mut before = completed(&reader, &mut loop_, poll_at).strip;
        assert_eq!(
            before.as_ref().and_then(|strip| strip.move_leaves_layout),
            Some(true),
            "a dragged window leaves the strip by default, as in niri"
        );
        for &(key, value) in CHANGES {
            // Names the key if the wait below fails.
            eprintln!("changing only {key}");
            let source = glib::idle_source_new(None, glib::Priority::DEFAULT, move || {
                LOCAL.with(|local| {
                    let local = local.borrow();
                    let native = local.as_ref().unwrap().native.as_ref().unwrap();
                    native.set_strip_key(key, value);
                });
                glib::ControlFlow::Break
            });
            source.attach(Some(&reader.shared.context));
            let after = completed(&reader, &mut loop_, poll_at).strip;
            assert_ne!(after, before, "{key} was re-read but not picked up");
            before = after;
        }
        let last = before.unwrap();
        assert_eq!(
            last.open_on_workspace,
            Some(HashMap::from([("org.gnome.Geary".into(), "Mail".into())]))
        );
        assert_eq!(last.workspaces_without_top_bar, Some(vec!["Mail".into()]));
        // The selection's size and radius each read their own key.
        assert_eq!(
            last.selection_style
                .as_ref()
                .map(crate::windows::SelectionStyle::from),
            Some(crate::windows::SelectionStyle {
                size: 14,
                radius: 0,
            })
        );
        // Each part of the ring reads its own key.
        let gradient = |from, to, angle| Some(crate::windows::Gradient { from, to, angle });
        assert_eq!(
            last.focus_ring
                .as_ref()
                .map(crate::windows::FocusRing::from),
            Some(crate::windows::FocusRing {
                width: 8,
                active: Some([1.0, 0.0, 0.0]),
                inactive: [0.0, 1.0, 0.0],
                urgent: [0.0, 0.0, 1.0],
                active_gradient: gradient([1.0, 0.0, 0.0], [0.0, 0.0, 1.0], 180),
                inactive_gradient: gradient([0.0, 1.0, 0.0], [0.0; 3], 90),
                urgent_gradient: gradient([0.0, 0.0, 1.0], [1.0; 3], 45),
            })
        );
        // So does each part of the border.
        assert_eq!(
            last.border.as_ref().map(RawFocusRing::border),
            Some(crate::windows::FocusRing {
                width: 6,
                active: Some([0.0, 1.0, 1.0]),
                inactive: [1.0, 0.0, 1.0],
                urgent: [1.0, 1.0, 0.0],
                active_gradient: gradient([0.0, 1.0, 1.0], [0.0; 3], 180),
                inactive_gradient: gradient([1.0, 0.0, 1.0], [0.0; 3], 90),
                urgent_gradient: gradient([1.0, 1.0, 0.0], [0.0; 3], 45),
            })
        );
        // The rules reach the matcher in the shape the schema stores.
        let (rules, skipped) =
            crate::window_rules::WindowRules::from_raw(last.window_rules.as_ref().unwrap());
        assert!(skipped.is_empty());
        assert_eq!(rules.default_column_width(Some("a"), ""), Some(0.75));
        // Each edge reads its own key.
        assert_eq!(
            last.struts,
            Some(crate::windows::StripStruts {
                left: 40,
                right: 24,
                top: 10,
                bottom: 30,
            })
        );
        // Each edge-preview setting reads its own key.
        assert_eq!(
            last.edge_previews,
            Some(crate::windows::EdgePreviewSettings {
                enabled: false,
                scale: 0.3,
                click: false,
                timeout_enabled: true,
                timeout: Duration::from_millis(250),
            })
        );
        retire(&reader);
    }

    /// A schema from before the edge-preview keys leaves them unread, which
    /// the runtime takes as the defaults, and the rest still reads (#2011).
    #[test]
    fn a_schema_without_edge_preview_keys_keeps_the_other_strip_keys() {
        let dir = tempfile::tempdir().unwrap();
        let shipped = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        let (before, rest) = shipped
            .split_once("<key name=\"edge-preview-enable\"")
            .unwrap();
        let (_, after) = rest
            .split_once("<key name=\"keep-named-workspaces\"")
            .unwrap();
        let older = format!("{before}<key name=\"keep-named-workspaces\"{after}");
        assert!(!older.contains("\"edge-preview"));
        std::fs::write(dir.path().join("ship.gschema.xml"), older).unwrap();
        compile(
            dir.path(),
            &format!("<schemalist>{ENUM_XML}{WM_XML}</schemalist>"),
        );
        let (wake, mut loop_) = wake_loop();
        let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
        let strip = completed(&reader, &mut loop_, Instant::now())
            .strip
            .unwrap();
        assert_eq!(strip.edge_previews, None);
        assert_eq!(strip.insert_hint, Some(true));
        retire(&reader);
    }

    /// A schema from before the gradient keys keeps the ring's width and
    /// colours (#2027).
    #[test]
    fn a_schema_without_ring_gradients_keeps_the_ring_keys() {
        let dir = tempfile::tempdir().unwrap();
        let shipped = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        let (before, rest) = shipped
            .split_once("<key name=\"focus-ring-active-gradient\"")
            .unwrap();
        let (_, after) = rest
            .split_once("<key name=\"center-focused-column\"")
            .unwrap();
        let active = "<key name=\"focus-ring-active-color\" type=\"s\">\n      <default>";
        let older = format!("{before}<key name=\"center-focused-column\"{after}").replace(
            &format!("{active}''</default>"),
            &format!("{active}'#ff0000'</default>"),
        );
        assert!(!older.contains("-gradient\""));
        std::fs::write(dir.path().join("ship.gschema.xml"), older).unwrap();
        compile(
            dir.path(),
            &format!("<schemalist>{ENUM_XML}{WM_XML}</schemalist>"),
        );
        let (wake, mut loop_) = wake_loop();
        let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
        let raw = completed(&reader, &mut loop_, Instant::now());
        let ring = raw.strip.unwrap().focus_ring.unwrap();
        assert_eq!(ring.gradients, None);
        assert_eq!(
            crate::windows::FocusRing::from(&ring),
            crate::windows::FocusRing {
                active: Some([1.0, 0.0, 0.0]),
                ..crate::windows::FocusRing::default()
            }
        );
        retire(&reader);
    }

    /// A schema from before the border keys keeps the other strip
    /// settings, and the shipped one has niri's border, off (#2027).
    #[test]
    fn a_schema_without_the_border_keys_keeps_the_strip_settings() {
        let shipped = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        let (before, rest) = shipped.split_once("<key name=\"border-width\"").unwrap();
        let (_, after) = rest
            .split_once("<key name=\"center-focused-column\"")
            .unwrap();
        let older = format!("{before}<key name=\"center-focused-column\"{after}");
        assert!(!older.contains("name=\"border-"));
        let read = |schema: &str| {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("ship.gschema.xml"), schema).unwrap();
            compile(
                dir.path(),
                &format!("<schemalist>{ENUM_XML}{WM_XML}</schemalist>"),
            );
            let (wake, mut loop_) = wake_loop();
            let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
            let raw = completed(&reader, &mut loop_, Instant::now());
            retire(&reader);
            raw.strip.unwrap()
        };
        let old = read(&older);
        let new = read(shipped);
        assert_eq!(old.border, None);
        assert_eq!(
            new.border.as_ref().map(RawFocusRing::border),
            Some(crate::windows::FocusRing::border_default())
        );
        assert!(old.focus_ring.is_some() && old.gaps.is_some());
        assert_eq!(
            old,
            RawStripSettings {
                border: None,
                ..new
            }
        );
    }

    /// An installed schema from before `drift-speed` keeps every other key.
    #[test]
    fn a_schema_without_drift_speed_keeps_the_strip_keys() {
        let shipped = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        let (before, rest) = shipped.split_once("<key name=\"drift-speed\"").unwrap();
        let (_, after) = rest.split_once("</key>").unwrap();
        for (schema, speed) in [
            (shipped.to_owned(), Some(2)),
            (format!("{before}{after}"), None),
        ] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("ship.gschema.xml"), schema).unwrap();
            compile(
                dir.path(),
                &format!("<schemalist>{ENUM_XML}{WM_XML}</schemalist>"),
            );
            let (wake, mut loop_) = wake_loop();
            let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
            let strip = completed(&reader, &mut loop_, Instant::now())
                .strip
                .unwrap();
            assert_eq!(strip.drift_speed, speed);
            assert_eq!(strip.animations, Some(AnimationKeys::default()));
            retire(&reader);
        }
    }

    /// A strip schema that cannot give window rules says so in a log line
    /// that names the reason, instead of dropping every rule silently
    /// (#4164).
    #[test]
    fn a_strip_schema_that_cannot_give_window_rules_says_why() {
        let shipped = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        let without = |key: &str| {
            let (before, rest) = shipped.split_once(&format!("<key name=\"{key}\"")).unwrap();
            let (_, after) = rest.split_once("</key>").unwrap();
            format!("{before}{after}")
        };
        let retyped = shipped.replacen(
            "<key name=\"window-rules\" type=\"aa{sv}\">",
            "<key name=\"window-rules\" type=\"as\">",
            1,
        );
        assert_ne!(retyped, shipped);
        let reason = |schema: &str| {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("ship.gschema.xml"), schema).unwrap();
            compile(
                dir.path(),
                &format!("<schemalist>{ENUM_XML}{WM_XML}</schemalist>"),
            );
            let schemas =
                gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
            window_rules_unreadable(schemas.lookup(STRIP_SCHEMA, false).as_ref())
        };
        assert_eq!(reason(shipped), None);
        let lacking = reason(&without("window-rules")).unwrap();
        assert!(lacking.contains("window-rules") && lacking.contains("aa{sv}"));
        let wrong_type = reason(&retyped).unwrap();
        assert!(wrong_type.contains("window-rules") && wrong_type.contains("aa{sv}"));
        let unmatched = reason(&without("focus-indicator")).unwrap();
        assert!(unmatched.contains("focus-indicator") && unmatched.contains("not read"));
        let absent = window_rules_unreadable(None).unwrap();
        assert!(absent.contains("not installed") && absent.contains(STRIP_SCHEMA));
    }

    /// The line logged when the rules change counts those loaded.
    #[test]
    fn the_window_rules_loaded_line_counts_the_rules() {
        assert_eq!(
            window_rules_loaded(1, 0),
            "org.tuna.shell.strip window-rules: loaded 1 rule of 1"
        );
        assert_eq!(
            window_rules_loaded(3, 1),
            "org.tuna.shell.strip window-rules: loaded 2 rules of 3"
        );
        assert_eq!(
            window_rules_loaded(0, 0),
            "org.tuna.shell.strip window-rules: loaded 0 rules of 0"
        );
    }

    /// The switch of the strip's D-Bus interface (#2014) ships off, is
    /// followed live both ways, and is off in a schema from before it.
    #[test]
    fn strip_scripting_is_off_by_default_and_followed_live() {
        let shipped = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        let (before, rest) = shipped.split_once("<key name=\"scripting\"").unwrap();
        let (_, after) = rest.split_once("</key>").unwrap();
        for (schema, has_key) in [
            (shipped.to_owned(), true),
            (format!("{before}{after}"), false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("ship.gschema.xml"), schema).unwrap();
            compile(
                dir.path(),
                &format!("<schemalist>{ENUM_XML}{WM_XML}</schemalist>"),
            );
            let (wake, mut loop_) = wake_loop();
            let poll_at = Instant::now();
            let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
            let mut read = completed(&reader, &mut loop_, poll_at);
            assert!(!read.strip_scripting());
            assert_eq!(
                read.strip.as_ref().unwrap().scripting,
                has_key.then_some(false)
            );
            for on in [true, false].into_iter().filter(|_| has_key) {
                let source = glib::idle_source_new(None, glib::Priority::DEFAULT, move || {
                    LOCAL.with(|local| {
                        let local = local.borrow();
                        let native = local.as_ref().unwrap().native.as_ref().unwrap();
                        native.set_strip_key(KEY_SCRIPTING, if on { "true" } else { "false" });
                    });
                    glib::ControlFlow::Break
                });
                source.attach(Some(&reader.shared.context));
                read = completed(&reader, &mut loop_, poll_at);
                assert_eq!(read.strip_scripting(), on);
            }
            // Without the schema nothing turns it on.
            read.strip = None;
            assert!(!read.strip_scripting());
            retire(&reader);
        }
    }

    /// An installed schema from before `workspaces-without-top-bar` keeps
    /// every other key.
    #[test]
    fn a_schema_without_workspaces_without_top_bar_keeps_the_strip_keys() {
        let shipped = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        let (before, rest) = shipped
            .split_once("<key name=\"workspaces-without-top-bar\"")
            .unwrap();
        let (_, after) = rest.split_once("</key>").unwrap();
        for (schema, names) in [
            (shipped.to_owned(), Some(Vec::new())),
            (format!("{before}{after}"), None),
        ] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("ship.gschema.xml"), schema).unwrap();
            compile(
                dir.path(),
                &format!("<schemalist>{ENUM_XML}{WM_XML}</schemalist>"),
            );
            let (wake, mut loop_) = wake_loop();
            let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
            let strip = completed(&reader, &mut loop_, Instant::now())
                .strip
                .unwrap();
            assert_eq!(strip.workspaces_without_top_bar, names);
            assert_eq!(strip.open_on_workspace, Some(HashMap::new()));
            assert_eq!(strip.drift_speed, Some(2));
            retire(&reader);
        }
    }

    /// `workspace-names` alone causes the re-read, and with
    /// `keep-named-workspaces` on says how many workspaces to keep (#2006).
    #[test]
    fn workspace_names_changed_alone_are_read_live() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("ship.gschema.xml"),
            include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"),
        )
        .unwrap();
        let wm = WM_XML.replace(
            "</schema>",
            "<key name='workspace-names' type='as'><default>[]</default></key></schema>",
        );
        compile(
            dir.path(),
            &format!("<schemalist>{ENUM_XML}{wm}</schemalist>"),
        );
        let (wake, mut loop_) = wake_loop();
        // A frozen poll clock: only the `changed` callback may re-read.
        let poll_at = Instant::now();
        let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
        let first = completed(&reader, &mut loop_, poll_at);
        assert_eq!(first.workspace_names, Some(Vec::new()));
        assert_eq!(
            first.strip.as_ref().and_then(|s| s.keep_named_workspaces),
            Some(false),
            "off by default"
        );
        assert_eq!(
            first
                .strip
                .as_ref()
                .and_then(|s| s.open_on_workspace.clone()),
            Some(HashMap::new()),
            "empty by default"
        );
        let mut change = |act: fn(&dyn NativeReader)| {
            let source = glib::idle_source_new(None, glib::Priority::DEFAULT, move || {
                LOCAL.with(|local| {
                    let local = local.borrow();
                    act(local.as_ref().unwrap().native.as_deref().unwrap());
                });
                glib::ControlFlow::Break
            });
            source.attach(Some(&reader.shared.context));
            completed(&reader, &mut loop_, poll_at)
        };
        let named = change(|native| native.set_workspace_names(&["Mail", "", "Code", " "]));
        assert_eq!(
            named.workspace_names.as_deref(),
            Some(["Mail", "", "Code", " "].map(String::from).as_slice())
        );
        assert_eq!(named.kept_workspaces(), 0, "the key is off");
        let mut kept = change(|native| native.set_strip_key(KEY_KEEP_NAMED_WORKSPACES, "true"));
        assert_eq!(kept.kept_workspaces(), 3, "up to the last name");
        kept.workspace_names = Some(vec!["Name".into(); 40]);
        assert_eq!(kept.kept_workspaces(), 36);
        kept.workspace_names = Some(vec![String::new(), " ".into()]);
        assert_eq!(kept.kept_workspaces(), 0, "every name is blank");
        kept.workspace_names = None;
        assert_eq!(kept.kept_workspaces(), 0, "no such key");
        retire(&reader);
    }

    #[test]
    fn missing_mutter_schema_reads_wm_keys_and_keeps_the_shell_default() {
        let dir = tempfile::tempdir().unwrap();
        compile(
            dir.path(),
            &format!("<schemalist>{ENUM_XML}{WM_XML}</schemalist>"),
        );
        let (wake, mut loop_) = wake_loop();
        let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
        let raw = completed(&reader, &mut loop_, Instant::now());
        assert_eq!(raw.focus.focus_change_on_pointer_rest, None);
        assert_eq!(raw.focus.check_alive_timeout_ms, None);
        assert_eq!(raw.workspace_names, None);
        // Mutter's built-in grab rules alone then apply.
        assert_eq!(raw.xwayland_grab_access_rules, None);
        let mut policy = FocusPolicy::default();
        policy.apply(&raw.focus);
        assert_eq!(policy, FocusPolicy::default());
        retire(&reader);
    }

    #[test]
    fn check_alive_timeout_reads_from_the_mutter_schema_alone() {
        let dir = tempfile::tempdir().unwrap();
        // A mutter schema with only check-alive-timeout (0 disables the
        // alive check): read, while pointer-rest keeps the shell default.
        compile(
            dir.path(),
            &format!(
                "<schemalist>{ENUM_XML}{WM_XML}\
                 <schema id='org.gnome.mutter' path='/tuna/mutter-alive-proof/'>\
                 <key name='check-alive-timeout' type='u'><default>0</default></key>\
                 </schema></schemalist>"
            ),
        );
        let (wake, mut loop_) = wake_loop();
        let reader = gio_reader(&wake, dir.path().to_path_buf(), true, false);
        let raw = completed(&reader, &mut loop_, Instant::now());
        assert_eq!(raw.focus.check_alive_timeout_ms, Some(0));
        assert_eq!(raw.focus.focus_change_on_pointer_rest, None);
        retire(&reader);
    }

    #[test]
    fn mistyped_grab_rules_key_is_skipped_like_a_missing_schema() {
        let dir = tempfile::tempdir().unwrap();
        compile(
            dir.path(),
            &format!(
                "<schemalist>{ENUM_XML}{WM_XML}{}</schemalist>",
                WAYLAND_XML.replace("type='as'><default>[]", "type='s'><default>''")
            ),
        );
        let (wake, mut loop_) = wake_loop();
        let reader = gio_reader(&wake, dir.path().to_path_buf(), false, true);
        let raw = completed(&reader, &mut loop_, Instant::now());
        assert_eq!(raw.xwayland_grab_access_rules, None);
        assert_eq!(raw.focus.focus_mode, "click");
        retire(&reader);
    }

    #[test]
    fn mismatched_wm_schema_is_unavailable_and_keeps_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        // auto-raise-delay typed as a string: the schema is refused.
        compile(
            dir.path(),
            &format!(
                "<schemalist>{ENUM_XML}{}</schemalist>",
                WM_XML.replace(
                    "name='auto-raise-delay' type='i'><default>500",
                    "name='auto-raise-delay' type='s'><default>'500'"
                )
            ),
        );
        let (wake, mut loop_) = wake_loop();
        let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
        let deadline = Instant::now() + HARNESS_LIMIT;
        let mut count = 0;
        while reader.status() != CacheStatus::Unavailable {
            assert!(Instant::now() < deadline);
            loop_
                .dispatch(Some(Duration::from_millis(20)), &mut count)
                .unwrap();
        }
        // The consumer keeps GNOME's defaults: nothing completes.
        assert!(reader.poll(Instant::now()).is_none());
        retire(&reader);
    }

    struct Blocked {
        events: mpsc::Sender<&'static str>,
        answers: mpsc::Receiver<Result<RawWmPreferences, ReadError>>,
        creator: std::thread::ThreadId,
    }
    impl NativeReader for Blocked {
        fn read(&mut self) -> Result<RawWmPreferences, ReadError> {
            assert_eq!(self.creator, std::thread::current().id());
            self.events.send("entered").unwrap();
            self.answers.recv_timeout(HARNESS_LIMIT).unwrap()
        }
    }
    impl Drop for Blocked {
        fn drop(&mut self) {
            assert_eq!(self.creator, std::thread::current().id());
            let _ = self.events.send("retired");
        }
    }

    #[test]
    fn blocked_worker_quarantines_permanently_without_replacement() {
        let (wake, _loop) = wake_loop();
        let (events, receive) = mpsc::channel();
        let (send, answers) = mpsc::channel();
        let reader = Reader::with_factory(
            &wake,
            Box::new(move |_| {
                Ok(Box::new(Blocked {
                    events,
                    answers,
                    creator: std::thread::current().id(),
                }))
            }),
            HARNESS_LIMIT,
        );
        assert_eq!(receive.recv_timeout(HARNESS_LIMIT).unwrap(), "entered");
        let expiry = reader.shared.state.lock().unwrap().active.unwrap().deadline;
        assert!(reader.poll(expiry).is_none());
        assert_eq!(reader.status(), CacheStatus::Quarantined);
        assert_eq!(reader.next_deadline(expiry), None);
        for _ in 0..10 {
            reader.shared.request(expiry);
            assert!(reader.poll(expiry).is_none());
        }
        send.send(Err(ReadError("late".into()))).unwrap();
        assert_eq!(receive.recv_timeout(HARNESS_LIMIT).unwrap(), "retired");
        assert_eq!(reader.status(), CacheStatus::Quarantined);
        assert!(receive.try_recv().is_err(), "no new read after quarantine");
    }

    #[test]
    fn launcher_app_ids_defaults_empty_and_updates_live() {
        let dir = tempfile::tempdir().unwrap();
        compile(
            dir.path(),
            &format!("<schemalist>{ENUM_XML}{WM_XML}{LAUNCHER_XML}</schemalist>"),
        );
        let (wake, mut loop_) = wake_loop();
        let poll_at = Instant::now();
        let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
        let first = completed(&reader, &mut loop_, poll_at);
        assert_eq!(first.launcher_app_ids, Some(Vec::new()));
        let source = glib::idle_source_new(
            Some("tuna-wm-preferences-launcher-watch"),
            glib::Priority::DEFAULT,
            || {
                LOCAL.with(|local| {
                    local
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .native
                        .as_ref()
                        .unwrap()
                        .change();
                });
                glib::ControlFlow::Break
            },
        );
        source.attach(Some(&reader.shared.context));
        let changed = completed(&reader, &mut loop_, poll_at);
        assert_eq!(
            changed.launcher_app_ids,
            Some(vec!["org.tunaos.compass".to_owned()])
        );
        retire(&reader);
    }

    #[test]
    fn round_corner_app_ids_default_and_update_live() {
        let dir = tempfile::tempdir().unwrap();
        compile(
            dir.path(),
            &format!("<schemalist>{ENUM_XML}{WM_XML}{CORNERS_XML}</schemalist>"),
        );
        let (wake, mut loop_) = wake_loop();
        let poll_at = Instant::now();
        let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
        let first = completed(&reader, &mut loop_, poll_at);
        assert_eq!(first.round_corner_app_ids, Some(vec!["zen".to_owned()]));
        assert_eq!(first.round_all_corners, Some(false));
        let source = glib::idle_source_new(
            Some("tuna-wm-preferences-corners-watch"),
            glib::Priority::DEFAULT,
            || {
                LOCAL.with(|local| {
                    local
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .native
                        .as_ref()
                        .unwrap()
                        .change();
                });
                glib::ControlFlow::Break
            },
        );
        source.attach(Some(&reader.shared.context));
        let changed = completed(&reader, &mut loop_, poll_at);
        assert_eq!(
            changed.round_corner_app_ids,
            Some(vec!["org.example.Rounded".to_owned()])
        );
        assert_eq!(changed.round_all_corners, Some(true));
        retire(&reader);
    }

    #[test]
    fn ship_schema_rounds_zen_browser_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        compile(dir.path(), xml);
        let schemas = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        let schema = schemas.lookup(LAYOUT_SCHEMA, false).unwrap();
        assert!(schema_matches(&schema, &[(KEY_ROUND_CORNER_APP_IDS, "as")]));
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        assert_eq!(
            settings.strv(KEY_ROUND_CORNER_APP_IDS)[..],
            ["zen", "zen-browser", "app.zen_browser.zen"]
        );
        settings
            .set_strv(KEY_ROUND_CORNER_APP_IDS, [] as [&str; 0])
            .unwrap();
        assert!(settings.strv(KEY_ROUND_CORNER_APP_IDS).is_empty());
    }

    #[test]
    fn edge_feedback_defaults_off_and_updates_live() {
        let dir = tempfile::tempdir().unwrap();
        compile(
            dir.path(),
            &format!("<schemalist>{ENUM_XML}{WM_XML}{WORKSPACES_XML}</schemalist>"),
        );
        let (wake, mut loop_) = wake_loop();
        let poll_at = Instant::now();
        let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
        let first = completed(&reader, &mut loop_, poll_at);
        assert_eq!(first.edge_feedback, Some(false));
        let source = glib::idle_source_new(
            Some("tuna-wm-preferences-workspaces-watch"),
            glib::Priority::DEFAULT,
            || {
                LOCAL.with(|local| {
                    local
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .native
                        .as_ref()
                        .unwrap()
                        .change();
                });
                glib::ControlFlow::Break
            },
        );
        source.attach(Some(&reader.shared.context));
        let changed = completed(&reader, &mut loop_, poll_at);
        assert_eq!(changed.edge_feedback, Some(true));
        retire(&reader);
    }

    #[test]
    fn mosaic_overflow_defaults_to_transient_and_updates_live() {
        let dir = tempfile::tempdir().unwrap();
        compile(
            dir.path(),
            &format!("<schemalist>{ENUM_XML}{WM_XML}{MOSAIC_XML}</schemalist>"),
        );
        let (wake, mut loop_) = wake_loop();
        let poll_at = Instant::now();
        let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
        let first = completed(&reader, &mut loop_, poll_at);
        assert_eq!(first.mosaic_overflow.as_deref(), Some("transient"));
        let source = glib::idle_source_new(
            Some("tuna-wm-preferences-mosaic-watch"),
            glib::Priority::DEFAULT,
            || {
                LOCAL.with(|local| {
                    local
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .native
                        .as_ref()
                        .unwrap()
                        .change();
                });
                glib::ControlFlow::Break
            },
        );
        source.attach(Some(&reader.shared.context));
        let changed = completed(&reader, &mut loop_, poll_at);
        assert_eq!(changed.mosaic_overflow.as_deref(), Some("new-workspace"));
        retire(&reader);
    }

    /// The shipped layout, strip and mosaic settings on one backend, the
    /// last two with the keys `layout-mode` replaced.
    fn shipped_layout_settings(dir: &std::path::Path) -> [gio::Settings; 3] {
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        compile(dir, xml);
        let schemas = gio::SettingsSchemaSource::from_directory(dir, None, false).unwrap();
        let backend = gio::memory_settings_backend_new();
        [
            LAYOUT_SCHEMA,
            STRIP_DEPRECATED_SCHEMA,
            MOSAIC_DEPRECATED_SCHEMA,
        ]
        .map(|id| {
            let schema = schemas.lookup(id, false).unwrap();
            gio::Settings::new_full(&schema, Some(&backend), None)
        })
    }

    #[test]
    fn deprecated_enabled_keys_migrate_once_to_layout_mode() {
        for (strip_on, mosaic_on, mode, previous) in [
            (Some(true), Some(true), "scrolling", "mosaic"),
            (Some(true), None, "scrolling", "windowed"),
            (None, Some(true), "mosaic", "mosaic"),
            (Some(false), Some(true), "mosaic", "mosaic"),
            (Some(false), None, "windowed", "windowed"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let [layout, strip, mosaic] = shipped_layout_settings(dir.path());
            // The old keys are where the old schemas kept them.
            let path = |settings: &gio::Settings| settings.path().unwrap().to_string();
            assert_eq!(path(&strip), "/org/tuna/shell/strip/");
            assert_eq!(path(&mosaic), "/org/tuna/shell/mosaic/");
            for (settings, on) in [(&strip, strip_on), (&mosaic, mosaic_on)] {
                if let Some(on) = on {
                    settings.set_boolean("enabled", on).unwrap();
                }
            }
            migrate_layout_mode(&layout, Some(&strip), Some(&mosaic));
            assert_eq!(layout.string(KEY_LAYOUT_MODE), mode);
            assert_eq!(layout.string(KEY_PREVIOUS_LAYOUT_MODE), previous);
            assert!(strip.user_value("enabled").is_none());
            assert!(mosaic.user_value("enabled").is_none());
            // A later login leaves a new choice alone.
            layout.set_string(KEY_LAYOUT_MODE, "windowed").unwrap();
            migrate_layout_mode(&layout, Some(&strip), Some(&mosaic));
            assert_eq!(layout.string(KEY_LAYOUT_MODE), "windowed");
        }
    }

    #[test]
    fn migration_never_overrides_a_chosen_layout_mode() {
        let dir = tempfile::tempdir().unwrap();
        let [layout, strip, mosaic] = shipped_layout_settings(dir.path());
        // Nothing set: the default stays a default.
        migrate_layout_mode(&layout, Some(&strip), Some(&mosaic));
        assert!(layout.user_value(KEY_LAYOUT_MODE).is_none());
        layout.set_string(KEY_LAYOUT_MODE, "mosaic").unwrap();
        strip.set_boolean("enabled", true).unwrap();
        migrate_layout_mode(&layout, Some(&strip), Some(&mosaic));
        assert_eq!(layout.string(KEY_LAYOUT_MODE), "mosaic");
        assert!(strip.user_value("enabled").is_none());
    }

    #[test]
    fn layout_mode_writes_are_read_back_live() {
        let dir = tempfile::tempdir().unwrap();
        let tuna = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        std::fs::write(dir.path().join("tuna.gschema.xml"), tuna).unwrap();
        compile(
            dir.path(),
            &format!("<schemalist>{ENUM_XML}{WM_XML}</schemalist>"),
        );
        let (wake, mut loop_) = wake_loop();
        let poll_at = Instant::now();
        let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
        let first = completed(&reader, &mut loop_, poll_at);
        assert_eq!(
            first.layout,
            Some(RawLayout {
                mode: LayoutMode::Windowed,
                previous: LayoutMode::Windowed,
                writes_seen: 0,
            })
        );
        reader.write_previous_layout_mode(LayoutMode::Mosaic);
        reader.write_layout_mode(LayoutMode::Scrolling);
        // Two writes: a read may land between them and publish the first alone.
        let halfway = Some(RawLayout {
            mode: LayoutMode::Windowed,
            previous: LayoutMode::Mosaic,
            writes_seen: 0,
        });
        let mut changed = completed(&reader, &mut loop_, poll_at);
        while changed.layout == halfway {
            changed = completed(&reader, &mut loop_, poll_at);
        }
        assert_eq!(
            changed.layout,
            Some(RawLayout {
                mode: LayoutMode::Scrolling,
                previous: LayoutMode::Mosaic,
                writes_seen: 1,
            })
        );
        retire(&reader);
    }

    /// The keyfile backend changes its keyfile and then writes it out, with
    /// no lock against the reload on the settings backend's thread, which
    /// the process's own previous write or another process's causes. A
    /// reload between the two replaces the keyfile, and the compositor's
    /// write is lost (#3337).
    #[test]
    fn a_layout_write_survives_a_keyfile_reload_in_the_middle_of_it() {
        let name =
            "wm_preferences::tests::a_layout_write_survives_a_keyfile_reload_in_the_middle_of_it";
        let schemas = format!("<schemalist>{ENUM_XML}{WM_XML}</schemalist>");
        if !in_keyfile_child(name, &schemas) {
            return;
        }
        crate::settings_backend::start();
        let (wake, mut loop_) = wake_loop();
        let reader = Reader::new(&wake);
        completed(&reader, &mut loop_, Instant::now());
        let (ready, watching) = mpsc::channel();
        reader.write(move |_| {
            reload_mid_write(gio::Settings::new(LAYOUT_SCHEMA), KEY_LAYOUT_MODE);
            let _ = ready.send(());
        });
        watching.recv_timeout(HARNESS_LIMIT).unwrap();
        reader.write_layout_mode(LayoutMode::Scrolling);
        let (done, written) = mpsc::channel();
        reader.write(move |_| {
            let _ = done.send(());
        });
        written.recv_timeout(HARNESS_LIMIT).unwrap();
        assert_eq!(
            gsettings(&["get", LAYOUT_SCHEMA, KEY_LAYOUT_MODE]),
            "'scrolling'"
        );
        retire(&reader);
    }

    /// The migration writes and then resets the old keys: a write lost
    /// there leaves the next login nothing to migrate.
    #[test]
    fn a_migration_survives_a_keyfile_reload_in_the_middle_of_it() {
        let name =
            "wm_preferences::tests::a_migration_survives_a_keyfile_reload_in_the_middle_of_it";
        let schemas = format!("<schemalist>{ENUM_XML}{WM_XML}</schemalist>");
        if !in_keyfile_child(name, &schemas) {
            return;
        }
        for old in [STRIP_DEPRECATED_SCHEMA, MOSAIC_DEPRECATED_SCHEMA] {
            gsettings(&["set", old, KEY_DEPRECATED_ENABLED, "true"]);
        }
        crate::settings_backend::start();
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                reload_mid_write(gio::Settings::new(LAYOUT_SCHEMA), KEY_LAYOUT_MODE);
                // As the worker does at login, on this thread and context.
                drop(GioReader::new(Weak::new()).unwrap());
            })
            .unwrap();
        let get = |schema, key| gsettings(&["get", schema, key]);
        assert_eq!(get(LAYOUT_SCHEMA, KEY_LAYOUT_MODE), "'scrolling'");
        assert_eq!(get(LAYOUT_SCHEMA, KEY_PREVIOUS_LAYOUT_MODE), "'mosaic'");
        for old in [STRIP_DEPRECATED_SCHEMA, MOSAIC_DEPRECATED_SCHEMA] {
            assert_eq!(get(old, KEY_DEPRECATED_ENABLED), "false");
        }
    }

    #[test]
    fn a_layout_read_is_stale_only_when_taken_before_the_write() {
        let dir = tempfile::tempdir().unwrap();
        let tuna = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        std::fs::write(dir.path().join("tuna.gschema.xml"), tuna).unwrap();
        compile(
            dir.path(),
            &format!("<schemalist>{ENUM_XML}{WM_XML}</schemalist>"),
        );
        let (wake, mut loop_) = wake_loop();
        let poll_at = Instant::now();
        let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
        let before = completed(&reader, &mut loop_, poll_at).layout.unwrap();
        let write = reader.write_layout_mode(LayoutMode::Scrolling);
        assert!(before.predates(write));
        let mut after = completed(&reader, &mut loop_, poll_at).layout.unwrap();
        assert_eq!(after.mode, LayoutMode::Scrolling);
        assert!(!after.predates(write));
        // Whatever it then reads was set after the write, also the value
        // the write replaced: it applies.
        after.mode = LayoutMode::Windowed;
        assert!(!after.predates(write));
        retire(&reader);
    }

    #[test]
    fn focus_mode_writes_are_read_back_live() {
        let dir = tempfile::tempdir().unwrap();
        compile(
            dir.path(),
            &format!("<schemalist>{ENUM_XML}{WM_XML}{STRIP_XML}</schemalist>"),
        );
        let (wake, mut loop_) = wake_loop();
        let poll_at = Instant::now();
        let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
        let mode = |raw: RawWmPreferences| raw.strip.and_then(|strip| strip.center_focused_column);
        let first = completed(&reader, &mut loop_, poll_at);
        assert_eq!(mode(first).as_deref(), Some("never"));
        reader.write_center_focused_column("on-overflow");
        let changed = completed(&reader, &mut loop_, poll_at);
        assert_eq!(mode(changed).as_deref(), Some("on-overflow"));
        reader.write_center_focused_column("edge");
        let changed = completed(&reader, &mut loop_, poll_at);
        assert_eq!(mode(changed).as_deref(), Some("edge"));
        retire(&reader);
    }

    #[test]
    fn ship_schema_has_one_layout_mode_instead_of_two_enabled_keys() {
        let dir = tempfile::tempdir().unwrap();
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        compile(dir.path(), xml);
        let schemas = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        for replaced in ["org.tuna.shell.strip", "org.tuna.shell.mosaic"] {
            let schema = schemas.lookup(replaced, false).unwrap();
            assert!(!schema.has_key("enabled"), "{replaced} enabled is replaced");
        }
        // No description sends the user to a replaced key.
        let text = xml.split_whitespace().collect::<Vec<_>>().join(" ");
        for replaced in ["org.tuna.shell.strip", "org.tuna.shell.mosaic"] {
            let key = format!("{replaced} enabled");
            assert!(!text.contains(&key), "a description names {key}");
        }
        let schema = schemas.lookup("org.tuna.shell.wm", false).unwrap();
        assert!(schema_matches(&schema, &[("layout-mode", "s")]));
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        // GNOME Shell 51's layout.
        assert_eq!(settings.string("layout-mode"), "windowed");
        for nick in ["windowed", "mosaic", "scrolling"] {
            settings.set_string("layout-mode", nick).unwrap();
        }
        assert!(settings.set_string("layout-mode", "other").is_err());
    }

    #[test]
    fn ship_schema_has_transient_mosaic_overflow_by_default() {
        use crate::windows::MosaicOverflow;
        let dir = tempfile::tempdir().unwrap();
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        compile(dir.path(), xml);
        let schemas = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        let schema = schemas.lookup(MOSAIC_SCHEMA, false).unwrap();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        assert_eq!(settings.string(KEY_MOSAIC_OVERFLOW), "transient");
        // Every nick the schema offers is one the compositor knows.
        for policy in [MosaicOverflow::Transient, MosaicOverflow::NewWorkspace] {
            settings
                .set_string(KEY_MOSAIC_OVERFLOW, policy.nick())
                .unwrap();
            assert_eq!(MosaicOverflow::from_nick(policy.nick()), policy);
        }
        assert!(settings.set_string(KEY_MOSAIC_OVERFLOW, "other").is_err());
    }

    #[test]
    fn strip_keybindings_ship_the_built_in_defaults_and_are_read_live() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("ship.gschema.xml"),
            include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"),
        )
        .unwrap();
        compile(
            dir.path(),
            &format!("<schemalist>{ENUM_XML}{WM_XML}</schemalist>"),
        );
        let schemas = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        let schema = schemas.lookup(STRIP_KEYBINDINGS_SCHEMA, false).unwrap();
        let built_in: Vec<(String, Vec<String>)> = crate::windows::strip_keybinding_defaults()
            .map(|(key, accels)| {
                let accels = accels.iter().map(|accel| (*accel).to_owned()).collect();
                (key.to_owned(), accels)
            })
            .collect();
        assert_eq!(schema.list_keys().len(), built_in.len());

        let (wake, mut loop_) = wake_loop();
        // A frozen poll clock: only the `changed` callback may re-read.
        let poll_at = Instant::now();
        let reader = gio_reader(&wake, dir.path().to_path_buf(), false, false);
        let first = completed(&reader, &mut loop_, poll_at);
        assert_eq!(first.strip_keybindings, built_in);

        let source = glib::idle_source_new(None, glib::Priority::DEFAULT, || {
            LOCAL.with(|local| {
                let local = local.borrow();
                let native = local.as_ref().unwrap().native.as_ref().unwrap();
                native.set_strip_keybinding("cycle-column-width", &["<Super>p"]);
            });
            glib::ControlFlow::Break
        });
        source.attach(Some(&reader.shared.context));
        let mut expected = built_in;
        for (key, accels) in &mut expected {
            if key == "cycle-column-width" {
                *accels = vec!["<Super>p".to_owned()];
            }
        }
        let live = completed(&reader, &mut loop_, poll_at);
        assert_eq!(live.strip_keybindings, expected);
        retire(&reader);
    }

    #[test]
    fn ship_schema_scrolls_the_strip_and_switches_workspaces_with_three_fingers_by_default() {
        use crate::touchpad_swipe::StripSwipeFingers;
        let dir = tempfile::tempdir().unwrap();
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        compile(dir.path(), xml);
        let schemas = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        let schema = schemas.lookup(STRIP_SCHEMA, false).unwrap();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        for key in [KEY_STRIP_SWIPE_FINGERS, KEY_WORKSPACE_SWIPE_FINGERS] {
            assert!(schema_matches(&schema, &[(key, "s")]), "{key}");
            assert_eq!(settings.string(key), "three", "{key}");
            for (nick, count) in [("three", Some(3)), ("four", Some(4)), ("disabled", None)] {
                settings.set_string(key, nick).unwrap();
                assert_eq!(StripSwipeFingers::from_nick(nick).count(), count);
            }
        }
    }

    #[test]
    fn ship_schema_keeps_niris_strip_swipe_tuning_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        compile(dir.path(), xml);
        let schemas = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        let schema = schemas.lookup(STRIP_SCHEMA, false).unwrap();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        for key in [KEY_STRIP_SWIPE_SENSITIVITY, KEY_STRIP_SWIPE_FRICTION] {
            assert!(schema_matches(&schema, &[(key, "d")]), "{key}");
            assert_eq!(settings.double(key), 1.0, "{key}");
            for (value, allowed) in [(0.1, true), (10.0, true), (0.05, false), (10.5, false)] {
                let value = value.to_variant();
                assert_eq!(
                    schema.key(key).range_check(&value),
                    allowed,
                    "{key} {value}"
                );
            }
        }
    }

    #[test]
    fn strip_swipe_multipliers_are_finite_and_in_range() {
        for (value, read) in [
            (1.0, Some(1.0)),
            (0.0, Some(0.1)),
            (-3.0, Some(0.1)),
            (50.0, Some(10.0)),
            (f64::NAN, None),
            (f64::INFINITY, None),
        ] {
            assert_eq!(swipe_multiplier(value), read, "{value}");
        }
    }

    #[test]
    fn ship_schema_has_edge_feedback_off_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        compile(dir.path(), xml);
        let schemas = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        let schema = schemas.lookup(WORKSPACES_SCHEMA, false).unwrap();
        assert!(schema_matches(&schema, &[(KEY_EDGE_FEEDBACK, "b")]));
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        assert!(!settings.boolean(KEY_EDGE_FEEDBACK));
    }

    #[test]
    fn ship_schema_includes_launcher_app_ids_empty_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        compile(dir.path(), xml);
        let schemas = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        let schema = schemas.lookup(LAUNCHER_SCHEMA, false).unwrap();
        assert!(schema_matches(&schema, &[(KEY_LAUNCHER_APP_IDS, "as")]));
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        assert!(settings.strv(KEY_LAUNCHER_APP_IDS).is_empty());
    }

    #[test]
    fn scratch_overlay_windows_schema_reads_and_watches_changes() {
        let dir = tempfile::tempdir().unwrap();
        compile(
            dir.path(),
            &format!("<schemalist>{ENUM_XML}{WM_XML}{SCRATCH_XML}</schemalist>"),
        );
        let (wake, mut loop_) = wake_loop();
        let dir_path = dir.path().to_path_buf();
        let reader = Reader::with_factory(
            &wake,
            Box::new(move |shared| {
                let schemas =
                    gio::SettingsSchemaSource::from_directory(&dir_path, None, false).unwrap();
                let wm = schemas.lookup(WM_SCHEMA, false).unwrap();
                let scratch = schemas.lookup(SCRATCH_SCHEMA, false);
                let backend = gio::memory_settings_backend_new();
                let mut r =
                    GioReader::from_schemas(&wm, None, None, Some(&backend), shared.clone())?;
                r.add_scratch_schema(scratch.as_ref(), Some(&backend), shared);
                Ok(Box::new(r))
            }),
            HARNESS_LIMIT,
        );
        let raw = completed(&reader, &mut loop_, Instant::now());
        assert_eq!(
            raw.scratch_overlay_windows,
            Some(vec!["org.tunaos.Quickcast:Quickcast Webcam".to_owned()])
        );
    }
}
