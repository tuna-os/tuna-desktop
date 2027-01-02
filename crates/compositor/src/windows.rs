//! Floating window management with seat input routing (001 T2).
//!
//! [`WindowManager`] joins live xdg toplevels to the compositor-owned
//! [`StateModel`]: mapping and unmapping, click- and motion-driven focus,
//! keyboard and pointer delivery, programmatic move/resize on one
//! workspace, and title synchronization. Interactive drag-to-move is
//! deliberately out of this slice; geometry changes go through the
//! manager API so every mutation flows through the model.
//!
//! Mapping behavior follows the surveyed references (niri/cosmic-comp in
//! `docs/reference-repos.md`): a new toplevel is registered, configured,
//! and focused; titles are read from the surface role data; stacking is
//! insertion order with focus raising to top. All code here is original.

mod accelerators;
pub(crate) use accelerators::key_syms;
mod alive;
mod attention;
mod capture_exclusion;
mod edge_preview;
pub use edge_preview::EdgePreviewSettings;
mod modifiers;
mod mosaic;
pub(crate) mod mosaic_order;
mod remote_keymap;
mod resize_popup;
pub use mosaic::stash_buffer;
mod strip_keys;
mod switcher;
mod tablet_input;
mod toplevel_drag;
#[cfg(feature = "xwayland")]
mod unmanaged;
#[cfg(feature = "xwayland")]
mod x11;
#[cfg(all(test, feature = "xwayland"))]
mod x11_grab_lock_tests;
#[cfg(feature = "xwayland")]
pub(crate) mod x11_identity;
#[cfg(all(test, feature = "xwayland"))]
mod x11_modal_tests;
#[cfg(all(test, feature = "xwayland"))]
mod x11_open_on_workspace_tests;
#[cfg(all(test, feature = "xwayland"))]
mod x11_placement_tests;

pub use mosaic::MosaicOverflow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Fixed audio-key observations only; no arbitrary key or application data.
pub(crate) fn trace_media(stage: &str, details: serde_json::Value, locked: bool) {
    if locked || !media_trace_enabled() {
        return;
    }

    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) } != 0 {
        return;
    }
    eprintln!(
        "tuna-media-diagnostic: {}",
        serde_json::json!({
            "actor": "compositor", "pid": std::process::id(), "stage": stage,
            "monotonic_ns": now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64,
            "details": details,
        })
    );
}

fn media_trace_enabled() -> bool {
    std::env::var_os("TUNA_MEDIA_DIAGNOSTICS").is_some_and(|p| std::path::Path::new(&p).is_file())
}

#[cfg(feature = "xwayland")]
use crate::xwayland::{
    map_x11_identity, x11_wants_frame, X11Frame, X11ManagerEvent, X11_FRAME_WAIT,
};
use smithay::reexports::wayland_server::Resource as _;
#[cfg(feature = "xwayland")]
use smithay::xwayland::{
    xwm::{EdgeConstraint, EdgeConstraints, ResizeEdge, WmWindowType},
    X11Surface,
};
use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisRelativeDirection, AxisSource, ButtonState,
        Event as BackendEvent, InputBackend, InputEvent, KeyState, KeyboardKeyEvent,
        PointerAxisEvent, PointerButtonEvent,
    },
    desktop::{Window, WindowSurface},
    input::{
        keyboard::{xkb, FilterResult, KeyboardHandle, Keycode, SerializedMods, XkbConfig},
        pointer::{AxisFrame, ButtonEvent, MotionEvent, PointerHandle},
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::IsAlive,
    utils::{Logical, Point, Rectangle, Size, SERIAL_COUNTER},
    wayland::{
        compositor::with_states,
        seat::WaylandFocus,
        shell::wlr_layer::Layer,
        shell::xdg::{ToplevelSurface, XdgToplevelSurfaceData},
    },
};
use wayland_protocols::xdg::shell::server::xdg_toplevel;

use crate::{
    a11y_keyboard::Under,
    popup::SurfacePlacement,
    state::{StateModel, WindowUpdate},
    window_rules::WindowRules,
    xdg_session::{StripHeight, StripPlace, StripState, ToplevelState, WindowState},
    State, WindowRequest,
};
use accelerators::{accelerator_matches, accelerator_mods, AdmittedGrab};
use modifiers::{builtin_opener, is_modifier};
#[cfg(test)]
pub(crate) use strip_keys::is_strip_key;
pub(crate) use strip_keys::strip_keybinding_defaults;
use strip_keys::{PressedKey, StripAction, StripKeys};
use tuna_shell_control::features::floating_windows::{FloatingWindows, MAX_FLOATING_WINDOWS};
use tuna_shell_control::features::super_tap_action::SuperTapChoice;
use tuna_shell_control::{SwitcherAction, PANEL_HEIGHT};

/// Default floating size for a newly mapped window.
const DEFAULT_WIDTH: i32 = 800;
const DEFAULT_HEIGHT: i32 = 600;
/// Cascade offset for each newly mapped window.
const CASCADE_STEP: i32 = 50;
/// The xdg_toplevel version that knows the `suspended` state.
const XDG_TOPLEVEL_STATE_SUSPENDED_SINCE: u32 = 6;

/// One managed window: live surface plus compositor-side geometry.
/// The surface is the toolkit's unified window handle, so native and
/// X11 windows share one entry shape; only configure/close/identity
/// branch on the underlying kind.
#[derive(Debug, Clone)]
struct ManagedWindow {
    surface: Window,
    geometry: Rectangle<i32, Logical>,
    /// Current presentation layout (floating, maximized, tiled, or
    /// fullscreen). Manager-local like geometry: the shell never sees
    /// it, it only sees the resulting geometry through rendering.
    layout: WindowLayout,
    /// Geometry to restore when leaving a non-floating layout. Stashed
    /// on leaving floating, cleared by manual move/resize (a fresh
    /// start, GNOME shape).
    restore: Option<Rectangle<i32, Logical>>,
    /// Strip column this window belongs to (niri `Column`). Columns
    /// group same-workspace windows; a fresh window opens its own.
    /// Survives mode toggles, so leaving and re-entering the strip
    /// keeps every column.
    strip_column: u64,
    /// The connector name of the output whose strip has this window
    /// (ADR 0019), one for all of a column. Kept while no output is
    /// connected, and never worked out from a rectangle. A dialog is read
    /// through its parent's ([`WindowManager::strip_owner`]).
    strip_output: String,
    /// This window's height inside its strip column (niri
    /// `WindowHeight`). Automatic, a window alone in its column fills it.
    strip_height: TileHeight,
    /// Whether another window shared the column when `strip_height` was
    /// last settled ([`WindowManager::settle_strip_heights`]).
    strip_shared: bool,
    /// The last pointer press that asked to resize this strip window (its
    /// event time and xdg edges): a second one soon after is a double
    /// click.
    resize_click: Option<(u32, u32)>,
    /// Not placed yet: the client picks its own size from an empty
    /// configure and is placed at that size on its first commit, as
    /// Mutter does.
    unplaced: bool,
    /// The window size the client last committed (its xdg window
    /// geometry, else its buffer): a change to a size the compositor did
    /// not configure is the client resizing itself.
    client_size: Option<Size<i32, Logical>>,
    /// The strip size this client was already told a second time, after
    /// drawing another one.
    strip_reasserted: Option<Size<i32, Logical>>,
    /// The floating rectangle stashed in `restore` was never placed at a
    /// size of the client's own: the window became a scroll-mode column, or
    /// maximized or fullscreen in the floating layer above the strip,
    /// before its first commit. Back in floating it picks its own size
    /// and is placed then (#1676). Other early layouts (a window born
    /// maximized) keep the stashed rectangle as before.
    restore_unplaced: bool,
    /// Placement waits for the client to answer the size-less configure
    /// sent when the window left a managed layout unplaced: until then
    /// its buffer still has the managed layout's size.
    awaits_own_size: bool,
    /// Where the user dropped the window in the floating layer before it
    /// had a size there: it is placed at the drop, not automatically.
    float_drop: Option<FloatDrop>,
    /// Hidden (GNOME's minimize): off the screen and out of focus, still
    /// in the overview and Alt+Tab; activating it brings it back.
    minimized: bool,
    /// niri's windowed fullscreen: the client is told it is fullscreen
    /// while the window stays a [`WindowLayout::Strip`] column. Only ever
    /// set on such a column: [`Self::set_layout`] ends it with the layout.
    windowed_fullscreen: bool,
    /// The user or a window rule moved the window from the strip to scroll
    /// mode's floating layer (#1668). Kept in GNOME mode, for the next
    /// scroll mode; the layout is then any of GNOME's.
    strip_floating: bool,
    /// Put out of sight with the floating layer (#2012): not minimized, it
    /// keeps its place for when it is shown again. Counts only while the
    /// window floats over the strip.
    float_hidden: bool,
    /// Always on Top: stacked above every window without it.
    above: bool,
    /// Always on Visible Workspace: shown on every workspace.
    sticky: bool,
    /// Matched by `org.tuna.shell.scratch overlay-windows`: kept floating,
    /// above, and sticky, and excluded from Scroll strip and Mosaic.
    scratch_overlay: bool,
    /// Trusted cross-backend modal parent, pinned to a managed generation.
    x11_parent: Option<u64>,
    /// The output this window returns to when it is connected (Mutter's
    /// `preferred_logical_monitor`): where it was placed or the user
    /// last moved it, kept while it waits on another output.
    preferred_output: Option<String>,
    /// Where the last output change put the window before the workarea
    /// constraint moved it, and where the constraint put it (Mutter's
    /// `unconstrained_rect`): the next output change starts from the
    /// former while the window still sits at the latter, so a monitor
    /// round trip returns it exactly.
    unconstrained: Option<(Rectangle<i32, Logical>, Rectangle<i32, Logical>)>,
    /// Verified app id from the client's `wp_security_context_v1` context,
    /// read at map time; `None` for host and X11 windows (#1686).
    security_app_id: Option<String>,
    /// What may still choose the workspace this window opens on.
    open_rule: OpenRule,
    /// How often a rule or a restored session, not the user, moved the
    /// window to another workspace, for
    /// [`layout_snapshot`](WindowManager::layout_snapshot).
    sent_moves: u64,
}

/// A window's one chance to open on a named workspace
/// (`org.tuna.shell.strip open-on-workspace`, #2006). Until its first
/// commit is settled, its window rule (#2007) overrides every state but
/// `Done`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenRule {
    /// No app id yet, and nobody chose a workspace for the window.
    Pending,
    /// `open-on-workspace` was asked and left the window where it was.
    Asked,
    /// Sent to its named workspace at this time; the activation it asks
    /// for as it starts must not take focus.
    Sent(std::time::Instant),
    /// The user, a restored session or a window rule chose: final.
    Done,
}

/// A window whose `window-rules` are not settled yet (#2007).
#[derive(Debug, Clone, Default)]
struct Opening {
    /// Its first commit is made: its app id and title are final.
    committed: bool,
    /// Its rule, as it was named so far, gave its column the full width.
    rule_full: bool,
    /// Its client or the user asked for its column to have the full width, or
    /// another window of the column did, which no rule undoes.
    asked_full: bool,
    /// What its own client, or the user, last asked for this window itself.
    asked_itself: Option<bool>,
    /// The column whose full width this window changed by opening, and
    /// whether it was full before.
    full_before: Option<(u64, bool)>,
    /// Its rule was asked for a workspace.
    asked_workspace: bool,
    /// The workspace it was on before `open-on-workspace` sent it away.
    home: Option<u32>,
    /// The user moved it between the strip and the floating layer, which no
    /// rule undoes.
    asked_float: bool,
    /// The strip it opened into, which its rule may take it out of again.
    beside: Option<StripBefore>,
    /// Its rule was asked for an output.
    asked_output: bool,
    /// The output of the strip it would have opened on without
    /// `open-on-output`, and the one it opened on: the user moving it
    /// between them is final.
    output_before: Option<String>,
    output_opened: Option<String>,
    /// Its session put it back in its place.
    restored: bool,
}

/// The strip as it was before a window opened in it as a column. When that
/// window is taken out again, the windows that opened after it and may leave
/// too inherit what it had recorded ([`WindowManager::undo_opening`]).
#[derive(Debug, Clone)]
struct StripBefore {
    /// Later openings have higher numbers.
    order: u64,
    /// The active workspace.
    workspace: u32,
    /// The output of its strip the window opened in.
    output: String,
    /// Its view offset.
    offset: f64,
    /// The window of its strip that was focused last.
    recent: Option<u64>,
    /// The column it joined.
    joined: Option<u64>,
    /// The window that was alone there, and its height.
    alone: Option<(u64, TileHeight)>,
}

/// How long after a window was sent to its named workspace the activations
/// it asks for still belong to its launch: an app that is already running
/// makes the token for its new window once it has opened it.
const LAUNCH_ACTIVATION_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

impl ManagedWindow {
    /// Change the presentation layout. Every change goes through here, so
    /// that windowed fullscreen ends however a window stops being a strip
    /// column.
    fn set_layout(&mut self, layout: WindowLayout) {
        self.layout = layout;
        self.windowed_fullscreen &= layout == WindowLayout::Strip;
    }
}

/// Compositor-side presentation layout (002 window actions).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WindowLayout {
    /// Normal floating window at its own geometry.
    #[default]
    Floating,
    /// Fills the work area (output minus the panel strip).
    Maximized,
    /// Fills a work-area half or quarter.
    Tiled(TileSide),
    /// Covers the whole output, including the panel strip.
    Fullscreen,
    /// One column of the scroll-mode strip. The session [`SessionMode`]
    /// flag owns whether the strip is active; this variant is only the
    /// stash vehicle so entering the strip preserves floating geometry
    /// through the existing stash-once/restore path.
    Strip,
    /// A scroll-mode column fullscreened over its output. Its column
    /// membership and width remain stashed in the strip model.
    StripFullscreen,
}

/// What a moved window dropped at a point snaps to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Snap {
    /// The top edge: maximize.
    Maximize,
    /// An edge or corner: tile that half or quarter.
    Tile(TileSide),
}

impl Snap {
    /// The part of the work area `work` a window snapped here fills.
    fn area(self, work: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
        match self {
            Self::Maximize => work,
            Self::Tile(side) => half_of(work, side),
        }
    }
}

/// Where a window dropped with the pointer at `pos` snaps on an output
/// `width` wide (GNOME edge tiling), if anywhere.
pub fn snap_target(pos: Point<f64, Logical>, width: i32) -> Option<Snap> {
    if pos.y <= f64::from(WORK_AREA_TOP) + SNAP_EDGE_PX {
        Some(Snap::Maximize)
    } else if pos.x <= SNAP_EDGE_PX {
        Some(Snap::Tile(TileSide::Left))
    } else if pos.x >= f64::from(width) - 1.0 - SNAP_EDGE_PX {
        Some(Snap::Tile(TileSide::Right))
    } else {
        None
    }
}

/// Multi-output edge snapping: check the output containing `pos` and
/// suppress edge tiling on borders shared with an adjacent output so
/// dragging across monitors never snaps back to the primary output.
pub fn snap_target_for_outputs(
    pos: Point<f64, Logical>,
    outputs: &[(String, Rectangle<i32, Logical>)],
    primary_width: i32,
) -> Option<Snap> {
    if outputs.len() <= 1 {
        return snap_target(pos, primary_width);
    }
    snap_target_in_outputs(pos, outputs, false)
}

/// GNOME's snap target, with Tuna's opt-in work-area corner zones.
pub fn snap_target_for_outputs_with_corners(
    pos: Point<f64, Logical>,
    outputs: &[(String, Rectangle<i32, Logical>)],
    primary_width: i32,
    corner_tiling: bool,
) -> Option<Snap> {
    if !corner_tiling {
        return snap_target_for_outputs(pos, outputs, primary_width);
    }
    if outputs.is_empty() {
        return snap_target(pos, primary_width);
    }
    snap_target_in_outputs(pos, outputs, true)
}

fn snap_target_in_outputs(
    pos: Point<f64, Logical>,
    outputs: &[(String, Rectangle<i32, Logical>)],
    corner_tiling: bool,
) -> Option<Snap> {
    let (name, rect) = outputs.iter().find(|(_, r)| {
        pos.x >= f64::from(r.loc.x)
            && pos.x < f64::from(r.loc.x + r.size.w)
            && pos.y >= f64::from(r.loc.y)
            && pos.y < f64::from(r.loc.y + r.size.h)
    })?;
    let shares_top = outputs.iter().any(|(other, r)| {
        other != name
            && r.loc.y + r.size.h == rect.loc.y
            && pos.x >= f64::from(r.loc.x)
            && pos.x < f64::from(r.loc.x + r.size.w)
    });
    let shares_bottom = outputs.iter().any(|(other, r)| {
        other != name
            && r.loc.y == rect.loc.y + rect.size.h
            && pos.x >= f64::from(r.loc.x)
            && pos.x < f64::from(r.loc.x + r.size.w)
    });
    let shares_left = outputs.iter().any(|(other, r)| {
        other != name
            && r.loc.x + r.size.w == rect.loc.x
            && pos.y >= f64::from(r.loc.y)
            && pos.y < f64::from(r.loc.y + r.size.h)
    });
    let shares_right = outputs.iter().any(|(other, r)| {
        other != name
            && r.loc.x == rect.loc.x + rect.size.w
            && pos.y >= f64::from(r.loc.y)
            && pos.y < f64::from(r.loc.y + r.size.h)
    });
    if corner_tiling {
        let near_top = !shares_top && pos.y <= f64::from(rect.loc.y + WORK_AREA_TOP) + SNAP_EDGE_PX;
        let near_bottom =
            !shares_bottom && pos.y >= f64::from(rect.loc.y + rect.size.h) - 1.0 - SNAP_EDGE_PX;
        let near_left = !shares_left && pos.x <= f64::from(rect.loc.x) + SNAP_EDGE_PX;
        let near_right =
            !shares_right && pos.x >= f64::from(rect.loc.x + rect.size.w) - 1.0 - SNAP_EDGE_PX;
        match (near_top, near_bottom, near_left, near_right) {
            (true, false, true, false) => return Some(Snap::Tile(TileSide::TopLeft)),
            (true, false, false, true) => return Some(Snap::Tile(TileSide::TopRight)),
            (false, true, true, false) => return Some(Snap::Tile(TileSide::BottomLeft)),
            (false, true, false, true) => return Some(Snap::Tile(TileSide::BottomRight)),
            _ => {}
        }
    }
    if !shares_top && pos.y <= f64::from(rect.loc.y + WORK_AREA_TOP) + SNAP_EDGE_PX {
        Some(Snap::Maximize)
    } else if !shares_left && pos.x <= f64::from(rect.loc.x) + SNAP_EDGE_PX {
        Some(Snap::Tile(TileSide::Left))
    } else if !shares_right && pos.x >= f64::from(rect.loc.x + rect.size.w) - 1.0 - SNAP_EDGE_PX {
        Some(Snap::Tile(TileSide::Right))
    } else {
        None
    }
}

/// Which work-area half or quarter a tiled window fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileSide {
    /// Left half.
    Left,
    /// Right half.
    Right,
    /// Top-left quarter.
    TopLeft,
    /// Top-right quarter.
    TopRight,
    /// Bottom-left quarter.
    BottomLeft,
    /// Bottom-right quarter.
    BottomRight,
}

const TILED_STATES: [xdg_toplevel::State; 4] = [
    xdg_toplevel::State::TiledTop,
    xdg_toplevel::State::TiledRight,
    xdg_toplevel::State::TiledBottom,
    xdg_toplevel::State::TiledLeft,
];

const CONSTRAINED_STATES: [xdg_toplevel::State; 4] = [
    xdg_toplevel::State::ConstrainedTop,
    xdg_toplevel::State::ConstrainedRight,
    xdg_toplevel::State::ConstrainedBottom,
    xdg_toplevel::State::ConstrainedLeft,
];

const TOP_LEFT_CONSTRAINTS: [xdg_toplevel::State; 2] = [
    xdg_toplevel::State::ConstrainedTop,
    xdg_toplevel::State::ConstrainedLeft,
];
const TOP_RIGHT_CONSTRAINTS: [xdg_toplevel::State; 2] = [
    xdg_toplevel::State::ConstrainedTop,
    xdg_toplevel::State::ConstrainedRight,
];
const BOTTOM_LEFT_CONSTRAINTS: [xdg_toplevel::State; 2] = [
    xdg_toplevel::State::ConstrainedBottom,
    xdg_toplevel::State::ConstrainedLeft,
];
const BOTTOM_RIGHT_CONSTRAINTS: [xdg_toplevel::State; 2] = [
    xdg_toplevel::State::ConstrainedBottom,
    xdg_toplevel::State::ConstrainedRight,
];

/// The xdg_toplevel edge states a layout configures, in Mutter 51's
/// order (`fill_states` in src/wayland/meta-wayland-xdg-shell.c).
///
/// Mutter derives them from the window's edge constraints
/// (`update_edge_constraints` in src/core/window.c): maximized
/// constrains every edge to the monitor; a half tile constrains its
/// top, bottom and outer edge, while a quarter tile constrains its two
/// outer edges. Each
/// constrained edge is also tiled (version 2 states); the constrained
/// states (version 7) tell the client it cannot resize that edge.
/// Smithay drops what an older client's bind cannot carry.
///
/// Mutter also marks a half tile's inner edge tiled, not constrained,
/// while a window tiles the other half beside it (its "tile match");
/// Tuna Desktop does not pair tiles, so that edge stays free.
///
/// The scroll-mode strip is Tuna Desktop's own: its columns carry no
/// edge state, as niri's default configuration (without `prefer-no-csd`)
/// tells its columns nothing, so client decorations keep their rounded
/// corners and shadows as in floating mode (#1497).
pub fn edge_states(layout: &WindowLayout) -> Vec<xdg_toplevel::State> {
    use xdg_toplevel::State;
    let constrained: &[State] = match layout {
        WindowLayout::Floating
        | WindowLayout::Fullscreen
        | WindowLayout::Strip
        | WindowLayout::StripFullscreen => &[],
        WindowLayout::Maximized => &CONSTRAINED_STATES,
        WindowLayout::Tiled(TileSide::Left) => &[
            State::ConstrainedTop,
            State::ConstrainedBottom,
            State::ConstrainedLeft,
        ],
        WindowLayout::Tiled(TileSide::Right) => &[
            State::ConstrainedTop,
            State::ConstrainedRight,
            State::ConstrainedBottom,
        ],
        WindowLayout::Tiled(TileSide::TopLeft) => &TOP_LEFT_CONSTRAINTS,
        WindowLayout::Tiled(TileSide::TopRight) => &TOP_RIGHT_CONSTRAINTS,
        WindowLayout::Tiled(TileSide::BottomLeft) => &BOTTOM_LEFT_CONSTRAINTS,
        WindowLayout::Tiled(TileSide::BottomRight) => &BOTTOM_RIGHT_CONSTRAINTS,
    };
    let tiled = constrained.iter().map(|state| match state {
        State::ConstrainedTop => State::TiledTop,
        State::ConstrainedRight => State::TiledRight,
        State::ConstrainedBottom => State::TiledBottom,
        _ => State::TiledLeft,
    });
    tiled.chain(constrained.iter().copied()).collect()
}

/// The X11 counterpart of [`edge_states`]: the edge constraints Mutter
/// writes as `_GTK_EDGE_CONSTRAINTS` for the same layout
/// (`update_gtk_edge_constraints` in src/x11/window-x11.c), on the frame
/// of a framed window. A constrained edge is held by the monitor; a
/// tiled one that is not is held by its neighbours. A strip column has
/// neither, so a frames-client frame keeps its rounded corners and
/// shadow there as a native client-decorated window does.
#[cfg(feature = "xwayland")]
pub fn x11_edge_constraints(layout: &WindowLayout) -> EdgeConstraints {
    use xdg_toplevel::State;
    let states = edge_states(layout);
    let edge = |tiled: State, constrained: State| {
        if states.contains(&constrained) {
            EdgeConstraint::Monitor
        } else if states.contains(&tiled) {
            EdgeConstraint::Window
        } else {
            EdgeConstraint::None
        }
    };
    EdgeConstraints {
        top: edge(State::TiledTop, State::ConstrainedTop),
        right: edge(State::TiledRight, State::ConstrainedRight),
        bottom: edge(State::TiledBottom, State::ConstrainedBottom),
        left: edge(State::TiledLeft, State::ConstrainedLeft),
    }
}

/// How scroll mode marks the focused column (`org.tuna.shell.strip
/// focus-indicator`, #1497).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusIndicator {
    /// PaperWM's selection: a translucent accent rounded rectangle just
    /// outside the focused window, behind it (the default).
    #[default]
    PaperWm,
    /// niri's focus ring around the column, styled by [`FocusRing`].
    Ring,
    /// Nothing.
    None,
}

impl FocusIndicator {
    /// The key's enum nick; anything unknown keeps the default.
    pub fn from_nick(nick: &str) -> Self {
        match nick {
            "ring" => Self::Ring,
            "none" => Self::None,
            _ => Self::PaperWm,
        }
    }
}

/// The look of [`FocusIndicator::PaperWm`] (`org.tuna.shell.strip
/// selection-border-*`, #2027).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionStyle {
    /// Logical pixels past the focused window; 0 draws no selection.
    pub size: i32,
    /// The outer corners' radius in logical pixels: 0 is square, -1
    /// follows the window's corners ([`Self::outer_radius`]).
    pub radius: i32,
}

impl Default for SelectionStyle {
    fn default() -> Self {
        Self {
            size: crate::focus_selection::DEFAULT_SIZE,
            radius: -1,
        }
    }
}

impl SelectionStyle {
    /// The keys' values, kept within the schema's ranges.
    pub fn from_keys(size: i32, radius: i32) -> Self {
        Self {
            size: size.clamp(0, 64),
            radius: radius.clamp(-1, 128),
        }
    }

    /// The outer corner radius to draw, in logical pixels; concentric
    /// with the window's corners when automatic.
    pub fn outer_radius(&self) -> f64 {
        if self.radius < 0 {
            crate::focus_selection::WINDOW_RADIUS + f64::from(self.size)
        } else {
            f64::from(self.radius)
        }
    }
}

/// A linear gradient (`org.tuna.shell.strip focus-ring-*-gradient`,
/// #2027), interpolated in plain sRGB across the shape it fills.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gradient {
    /// The colour it starts from.
    pub from: [f32; 3],
    /// The colour it ends in.
    pub to: [f32; 3],
    /// A CSS angle in degrees: 0 runs upwards, 90 to the right.
    pub angle: i32,
}

impl Gradient {
    /// niri's default angle: top to bottom.
    const DEFAULT_ANGLE: i32 = 180;

    /// `#rrggbb #rrggbb [angle]`; `None` for anything else.
    pub fn parse(text: &str) -> Option<Self> {
        let color = |word: &str| {
            let hex = word.strip_prefix('#')?;
            // `parse_color` takes a sign for a digit.
            hex.bytes()
                .all(|byte| byte.is_ascii_hexdigit())
                .then(|| crate::wallpaper::parse_color(word))?
        };
        let mut words = text.split_whitespace();
        let from = color(words.next()?)?;
        let to = color(words.next()?)?;
        let angle = match words.next() {
            Some(word) => word.parse().ok()?,
            None => Self::DEFAULT_ANGLE,
        };
        words.next().is_none().then_some(Self { from, to, angle })
    }

    /// The colour at `(x, y)` from the centre of a `w` by `h` rectangle.
    /// As in CSS, the ends lie where the corners farthest along the angle
    /// project onto it.
    pub fn sample(&self, (x, y): (f64, f64), (w, h): (f64, f64)) -> [f32; 3] {
        let (sin, cos) = f64::from(self.angle).to_radians().sin_cos();
        let length = (w * sin).abs() + (h * cos).abs();
        let t = ((x * sin - y * cos) / length + 0.5).clamp(0.0, 1.0) as f32;
        std::array::from_fn(|i| self.from[i] + (self.to[i] - self.from[i]) * t)
    }
}

/// The look of [`FocusIndicator::Ring`] (`org.tuna.shell.strip
/// focus-ring-*`, #2027), niri's `focus-ring` by default; and of the
/// border around every strip window (`border-*`,
/// [`Self::border_default`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FocusRing {
    /// Logical pixels outside what it surrounds; 0 draws none.
    pub width: i32,
    /// While the window it marks has the keyboard; `None` follows the
    /// accent ([`Self::with_accent`]).
    pub active: Option<[f32; 3]>,
    /// While something else, such as a shell menu or another window, has
    /// the keyboard.
    pub inactive: [f32; 3],
    /// While the window it marks is urgent.
    pub urgent: [f32; 3],
    /// Drawn instead of `active`.
    pub active_gradient: Option<Gradient>,
    /// Drawn instead of `inactive`.
    pub inactive_gradient: Option<Gradient>,
    /// Drawn instead of `urgent`.
    pub urgent_gradient: Option<Gradient>,
}

impl Default for FocusRing {
    fn default() -> Self {
        Self::plain(4, None)
    }
}

impl FocusRing {
    /// Plain colours, of which niri's ring and border share all but the
    /// active one.
    fn plain(width: i32, active: Option<[u8; 3]>) -> Self {
        let rgb = |channels: [u8; 3]| channels.map(|channel| f32::from(channel) / 255.0);
        Self {
            width,
            active: active.map(rgb),
            inactive: rgb([0x50, 0x50, 0x50]),
            urgent: rgb([0x9b, 0x00, 0x00]),
            active_gradient: None,
            inactive_gradient: None,
            urgent_gradient: None,
        }
    }

    /// niri's `border`, which is off by default.
    pub fn border_default() -> Self {
        Self::plain(0, Some([0xff, 0xc8, 0x7f]))
    }

    /// The `focus-ring-*` keys' values; a colour that is not `#rrggbb`
    /// keeps its default.
    pub fn from_keys(width: i32, active: &str, inactive: &str, urgent: &str) -> Self {
        Self::default().with_keys(width, active, inactive, urgent)
    }

    /// `self`, the defaults, with the keys' values; a colour that is not
    /// `#rrggbb` leaves the default.
    pub fn with_keys(self, width: i32, active: &str, inactive: &str, urgent: &str) -> Self {
        use crate::wallpaper::parse_color;
        Self {
            width: width.clamp(0, 1024),
            active: parse_color(active).or(self.active),
            inactive: parse_color(inactive).unwrap_or(self.inactive),
            urgent: parse_color(urgent).unwrap_or(self.urgent),
            ..self
        }
    }

    /// With the gradient keys' values; one that is not a gradient leaves
    /// the plain colour.
    pub fn with_gradients(self, active: &str, inactive: &str, urgent: &str) -> Self {
        Self {
            active_gradient: Gradient::parse(active),
            inactive_gradient: Gradient::parse(inactive),
            urgent_gradient: Gradient::parse(urgent),
            ..self
        }
    }

    /// `self` with `accent` as the active colour, unless it has its own.
    pub fn with_accent(self, accent: [f32; 3]) -> Self {
        Self {
            active: self.active.or(Some(accent)),
            ..self
        }
    }

    /// The colour to draw where [`Self::gradient`] has none. An active
    /// colour still following the accent is GNOME's default blue.
    pub fn color(&self, active: bool, urgent: bool) -> [f32; 3] {
        let own = self.active.unwrap_or(crate::wallpaper::DEFAULT_ACCENT);
        Self::pick(active, urgent, [self.urgent, own, self.inactive])
    }

    /// The gradient to draw instead of [`Self::color`], if one is set.
    pub fn gradient(&self, active: bool, urgent: bool) -> Option<Gradient> {
        let gradients = [
            self.urgent_gradient,
            self.active_gradient,
            self.inactive_gradient,
        ];
        Self::pick(active, urgent, gradients)
    }

    /// One of `[urgent, active, inactive]`, in niri's order: urgent, then
    /// active.
    fn pick<T>(active: bool, urgent: bool, [on_urgent, on_active, otherwise]: [T; 3]) -> T {
        if urgent {
            on_urgent
        } else if active {
            on_active
        } else {
            otherwise
        }
    }
}

/// How scroll mode positions the focused column
/// (`org.tuna.shell.strip center-focused-column`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CenterFocusedColumn {
    /// Scroll only enough to show the whole column.
    #[default]
    Never,
    /// Center the column, within the strip's ends.
    Always,
    /// Center only when the column and its gaps exceed the work area.
    OnOverflow,
    /// Keep the column at the nearer edge of the work area, within the
    /// strip's ends (PaperWM's edge focus mode).
    Edge,
}

impl CenterFocusedColumn {
    /// The `org.tuna.shell.strip center-focused-column` nick.
    pub fn nick(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::Always => "always",
            Self::OnOverflow => "on-overflow",
            Self::Edge => "edge",
        }
    }

    /// The next value in the Super+Shift+C cycle: PaperWM's order, then
    /// niri's extra mode.
    pub fn next(self) -> Self {
        match self {
            Self::Never => Self::Always,
            Self::Always => Self::Edge,
            Self::Edge => Self::OnOverflow,
            Self::OnOverflow => Self::Never,
        }
    }

    /// The key's enum nick; unknown values retain niri's default.
    pub fn from_nick(nick: &str) -> Self {
        match nick {
            "always" => Self::Always,
            "on-overflow" => Self::OnOverflow,
            "edge" => Self::Edge,
            _ => Self::Never,
        }
    }
}

/// Space reserved at each edge of the work area around the scroll-mode
/// strip, in logical pixels (niri `struts`, PaperWM's screen margins),
/// besides the gap around columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StripStruts {
    pub left: i32,
    pub right: i32,
    pub top: i32,
    pub bottom: i32,
}

impl StripStruts {
    /// `area` less the struts. Struts that would leave less than `min`
    /// (or than the area itself, when smaller) shrink in proportion.
    fn inset(
        self,
        area: Rectangle<i32, Logical>,
        min: Size<i32, Logical>,
    ) -> Rectangle<i32, Logical> {
        let axis = |len: i32, start: i32, end: i32, min: i32| {
            let room = i64::from(len.saturating_sub(min).max(0));
            let (start, end) = (i64::from(start.max(0)), i64::from(end.max(0)));
            let total = start + end;
            let (start, total) = if total > room {
                (start * room / total, room)
            } else {
                (start, total)
            };
            (start as i32, len - total as i32)
        };
        let (x, w) = axis(area.size.w, self.left, self.right, min.w);
        let (y, h) = axis(area.size.h, self.top, self.bottom, min.h);
        Rectangle::new(
            (area.loc.x.saturating_add(x), area.loc.y.saturating_add(y)).into(),
            (w, h).into(),
        )
    }
}

/// Session-wide window-management mode (scrollable-tiling spec).
/// Manager-local like [`WindowLayout`]: the shell never sees it, it
/// only sees resulting geometry through rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionMode {
    /// Normal floating desktop (the default).
    #[default]
    Gnome,
    /// Horizontal scrollable strip; every window is a column.
    Scroll,
}

/// The keys of `org.tuna.shell.wm.actions` that `run_layout_action` runs.
pub(crate) const LAYOUT_ACTIONS: [&str; 4] = [
    "set-layout-windowed",
    "set-layout-scrolling",
    "set-layout-mosaic",
    "toggle-scrolling",
];

/// The keys of `org.tuna.shell.keybindings` that `run_shell_binding` runs.
pub(crate) const SHELL_WINDOW_BINDINGS: [&str; 7] = [
    "toggle-tiled-top-left",
    "toggle-tiled-top-right",
    "toggle-tiled-bottom-left",
    "toggle-tiled-bottom-right",
    "toggle-mosaic-float",
    "toggle-floating-layer",
    "toggle-recent-floating-window",
];

/// Mosaic's fixed Super+Ctrl(+Shift)+arrow chords by the key name
/// `RunAction` takes: the direction, and whether it swaps rather than
/// focuses.
pub(crate) const MOSAIC_ACTIONS: [(&str, tuna_shell_control::Direction, bool); 8] = {
    use tuna_shell_control::Direction::{Down, Left, Right, Up};
    [
        ("focus-left", Left, false),
        ("focus-right", Right, false),
        ("focus-up", Up, false),
        ("focus-down", Down, false),
        ("swap-left", Left, true),
        ("swap-right", Right, true),
        ("swap-up", Up, true),
        ("swap-down", Down, true),
    ]
};

/// The window layout the user chose (`org.tuna.shell.wm layout-mode`,
/// #2039).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LayoutMode {
    /// GNOME's floating windows (the default).
    #[default]
    Windowed,
    /// Mosaic, the experiment that arranges floating windows.
    Mosaic,
    /// Scroll mode's strip of columns.
    Scrolling,
}

impl LayoutMode {
    /// The GSettings nick.
    pub fn nick(self) -> &'static str {
        match self {
            Self::Windowed => "windowed",
            Self::Mosaic => "mosaic",
            Self::Scrolling => "scrolling",
        }
    }

    /// Parse a nick; unknown values fall back to the default.
    pub fn from_nick(nick: &str) -> Self {
        match nick {
            "mosaic" => Self::Mosaic,
            "scrolling" => Self::Scrolling,
            _ => Self::Windowed,
        }
    }

    /// The layout, and the one to go back to from scrolling, that the two
    /// `enabled` keys `layout-mode` replaced asked for. Each is `None`
    /// when the user never set it; with neither set there is nothing to
    /// migrate. Scrolling took precedence over Mosaic.
    pub fn migrate(strip: Option<bool>, mosaic: Option<bool>) -> Option<(Self, Self)> {
        if strip.is_none() && mosaic.is_none() {
            return None;
        }
        let under = if mosaic == Some(true) {
            Self::Mosaic
        } else {
            Self::Windowed
        };
        let mode = if strip == Some(true) {
            Self::Scrolling
        } else {
            under
        };
        Some((mode, under))
    }
}

/// Floating window manager over one workspace.
///
/// Owns the [`StateModel`] and the surface↔model index. The [`State`]
/// protocol object stays the caller: every method takes the seat handles
/// it needs from `state`, so input delivery, focus, and configure
/// round-trips share one call path for live events and tests.
/// Interactive pointer grab on one window (#58).
#[derive(Debug, Clone, Copy, PartialEq)]
enum PointerGrab {
    StripMove {
        owner: StripPointer,
        pointer_start: Point<f64, Logical>,
        geometry_start: Rectangle<i32, Logical>,
        slot: StripSlot,
        /// Whether the drop leaves the window in the floating layer,
        /// which a right click toggles (#1668). Nothing changes layer
        /// before the drop.
        to_floating: bool,
        /// The layout the window had before the move.
        layout_start: WindowLayout,
    },
    StripResize {
        owner: StripPointer,
        /// Effective edges: horizontal only when one side moves, vertical
        /// only where niri resizes a window height inside its column.
        edges: u32,
        pointer_start: Point<f64, Logical>,
        width_start: i32,
        width_before: ColumnWidth,
        height_start: i32,
    },
    /// Move: the window follows the pointer from where the drag began.
    /// `keyboard` marks mutter's keyboard move (Alt+F7, the window
    /// menu's Move): the arrow keys move it too. `origin` is where the
    /// window was when the move began, for Escape. `button` holds a
    /// pointer move; `layout_start` and `floating_start` are the window's
    /// layout and floating rectangle before it.
    Move {
        id: u64,
        button: Option<u32>,
        layout_start: WindowLayout,
        floating_start: Rectangle<i32, Logical>,
        pointer_start: Point<f64, Logical>,
        loc_start: Point<i32, Logical>,
        origin: Point<i32, Logical>,
        keyboard: bool,
    },
    /// Resize from `edges` (xdg ResizeEdge bits).
    Resize {
        id: u64,
        edges: u32,
        pointer_start: Point<f64, Logical>,
        geometry_start: Rectangle<i32, Logical>,
    },
}

/// Whose strip view an offset is (ADR 0019): one output's, on one
/// workspace, or on all of them (`None`: a secondary output while
/// `workspaces-only-on-primary` is on). Built by
/// [`WindowManager::key_for`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct StripKey {
    output: String,
    workspace: Option<u32>,
}

/// One strip's own view (ADR 0019).
#[derive(Debug, Clone, Copy, Default)]
struct StripViewState {
    /// Where the view is going, which layout and input use.
    offset: f64,
    /// Where it is drawn right now: chases `offset` on niri's
    /// view-movement spring, stepped once per frame by
    /// [`WindowManager::step_strip_view`]. Only render positions use it.
    shown: f64,
    /// The running view animation and its elapsed seconds, while the
    /// drawn view has not settled on the target.
    anim: Option<(crate::animation_settings::Track, f64)>,
}

impl StripViewState {
    fn snap(&mut self) {
        self.shown = self.offset;
        self.anim = None;
    }

    /// Advance the drawn view `dt` seconds; whether it is still moving.
    fn step(&mut self, settings: &crate::animation_settings::AnimationSettings, dt: f64) -> bool {
        use crate::animation_settings::Track;
        let target = self.offset;
        let (spring, t) = match self.anim {
            Some((spring, t)) if spring.to() == target => (spring, t + dt.max(0.0)),
            Some((spring, t)) => (
                Track::new(
                    settings.view_movement,
                    spring.value_at(t),
                    target,
                    spring.velocity_at(t),
                ),
                0.0,
            ),
            None if self.shown != target => (
                Track::new(settings.view_movement, self.shown, target, 0.0),
                0.0,
            ),
            None => return false,
        };
        if spring.done_at(t) {
            self.snap();
            return false;
        }
        self.shown = spring.value_at(t);
        self.anim = Some((spring, t));
        true
    }
}

/// Original strip ownership and view, retained until commit or cancellation.
#[derive(Debug, Clone, Copy, PartialEq)]
struct StripPointer {
    id: u64,
    button: u32,
    workspace: u32,
    work: Rectangle<i32, Logical>,
    offset: f64,
}

/// The dragged window's place in the strip during a strip move, by
/// `move-leaves-layout` when the move started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StripSlot {
    /// Kept until the drop.
    Reserved,
    /// Given up once the pointer has gone [`STRIP_TOUCH_THRESHOLD`].
    Leaving,
    /// Given up: the strip is laid out without the window.
    Left,
}

/// A strip move let go over the floating layer: the window as it was held,
/// and the pointer.
#[derive(Debug, Clone, Copy)]
struct FloatDrop {
    held: Rectangle<i32, Logical>,
    point: Point<f64, Logical>,
}

impl FloatDrop {
    /// The window's rectangle at its floating `size`: the pointer keeps
    /// its place across the width, and its distance from the top as far as
    /// the window reaches.
    fn at(self, size: Size<i32, Logical>) -> Rectangle<i32, Logical> {
        if size == self.held.size {
            return self.held;
        }
        let from = self.point - self.held.loc.to_f64();
        let across = from.x / f64::from(self.held.size.w.max(1));
        let down = from.y.min(f64::from((size.h - 1).max(0)));
        Rectangle::new(
            (
                (self.point.x - across * f64::from(size.w)).round() as i32,
                (self.point.y - down).round() as i32,
            )
                .into(),
            size,
        )
    }
}

/// Travel before a finger with the window-action modifier held on a strip
/// window scrolls the view or moves the window, and before a moved window
/// leaves the layout under `move-leaves-layout` (logical pixels).
const STRIP_TOUCH_THRESHOLD: f64 = 8.0;

/// A finger put down on a strip window with the window-action modifier
/// held (niri's touch move grab, #1672), until it starts a strip move.
#[derive(Debug, Clone, Copy, PartialEq)]
struct StripTouch {
    slot: u32,
    owner: StripPointer,
    start: Point<f64, Logical>,
    start_time: u32,
    /// The finger's last x while it scrolls the view (`strip_gesture` is
    /// then this finger's); `None` until it has gone far enough to tell.
    scroll_x: Option<f64>,
}

/// One strip column's width choice (niri `ColumnWidth`): a Super+R preset
/// slot (`None` is the width it opened with) or a fixed width (resized, or
/// chosen by its window), which preset cycling clears.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ColumnWidth {
    /// Work-area fraction the column opened with (`default-column-width`
    /// at that time).
    proportion: f64,
    /// Its window was asked to choose the width and has not committed one
    /// yet; until then the column is laid out at `proportion`.
    awaits_client: bool,
    preset: Option<usize>,
    fixed: Option<i32>,
    /// Super+F's full work-area width (niri `maximize-column`), over
    /// whichever width the column had, which it gets back on toggle.
    full: bool,
    /// How often the user gave the column a width of its own, for
    /// [`layout_snapshot`](WindowManager::layout_snapshot).
    own_sets: u64,
}

/// A client's minimum and maximum window size (zero: unconstrained).
type SizeHints = (Size<i32, Logical>, Size<i32, Logical>);

/// A window's height inside its strip column (niri `WindowHeight`).
#[derive(Debug, Clone, Copy, PartialEq)]
enum TileHeight {
    /// Shares the column's free height in proportion to its weight.
    Auto { weight: f64 },
    /// A fixed logical window height, set by an interactive resize.
    Fixed(i32),
}

impl TileHeight {
    const AUTO: Self = Self::Auto { weight: 1.0 };
}

/// Where a dragged strip window lands (niri `InsertPosition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StripInsert {
    /// A new column at this index among the remaining columns.
    Column(usize),
    /// Into remaining column `column`, before its tile `tile`.
    Tile { column: usize, tile: usize },
}

/// Neighbouring strip columns whole in the view together.
struct WholeColumns {
    /// Strip x of the first one's leading edge.
    start: i32,
    /// From there to the last one's trailing edge, gaps between included.
    span: i32,
    count: usize,
}

/// One laid-out strip column: its id, screen x (view offset applied),
/// width, and each member's y and height.
#[derive(Debug, Clone, PartialEq)]
struct StripColumnLayout {
    column: u64,
    x: i32,
    width: i32,
    tiles: Vec<(u64, i32, i32)>,
}

/// One tab of a tabbed column's indicator, where it is drawn this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TabIndicator {
    /// The member window this tab shows.
    pub id: u64,
    /// The segment on screen, in logical coordinates.
    pub rect: Rectangle<i32, Logical>,
    /// Whether this is the tab the column shows.
    pub active: bool,
    /// The column's opacity this frame ([`WindowManager::render_alpha`]).
    pub alpha: f32,
}

/// niri's default `tab-indicator` width and its gap from the column.
const TAB_INDICATOR_WIDTH: i32 = 4;
const TAB_INDICATOR_MARGIN: i32 = 5;
/// Space between two tabs of an indicator.
const TAB_INDICATOR_SPACING: i32 = 4;

/// xdg_toplevel ResizeEdge bits.
const EDGE_TOP: u32 = 1;
const EDGE_BOTTOM: u32 = 2;
const EDGE_LEFT: u32 = 4;
const EDGE_RIGHT: u32 = 8;
/// Longest time between the two presses of a double click on a resize edge
/// (niri's `DOUBLE_CLICK_TIME`), in milliseconds.
const RESIZE_DOUBLE_CLICK_MS: u32 = 400;
/// How far into the gap beside a full-width strip column its edges are
/// pressed: about what GTK's invisible resize border reaches.
const FULL_COLUMN_EDGE_REACH: i32 = 10;
/// Smallest size an interactive resize may reach.
pub const MIN_WINDOW_SIZE: (i32, i32) = (120, 80);
/// niri's `dnd-edge-view-scroll` trigger width: how close to the output's
/// side edge a client drag scrolls the view.
const DND_EDGE_TRIGGER: f64 = 30.0;

/// niri's `dnd-edge-view-scroll` maximum speed, in px/s, at the very edge.
const DND_EDGE_SPEED: f64 = 1500.0;

/// Distance from the top/side edge that snaps a dropped window.
pub const SNAP_EDGE_PX: f64 = 2.0;
/// Mutter's `MAX_UNMAXIMIZED_WINDOW_AREA` (window-private.h:212, mutter
/// 51): a first-mapped window larger than this share of the work area
/// opens maximized under `auto-maximize`.
pub const MAX_UNMAXIMIZED_WINDOW_AREA: f64 = 0.8;

/// New rectangle for a resize from `edges` by `(dx, dy)`, never smaller
/// than [`MIN_WINDOW_SIZE`]; the opposite edges stay put.
pub fn resized(
    start: Rectangle<i32, Logical>,
    edges: u32,
    dx: i32,
    dy: i32,
) -> Rectangle<i32, Logical> {
    let (mut x, mut y, mut w, mut h) = (start.loc.x, start.loc.y, start.size.w, start.size.h);
    if edges & EDGE_RIGHT != 0 {
        w = (start.size.w + dx).max(MIN_WINDOW_SIZE.0);
    }
    if edges & EDGE_BOTTOM != 0 {
        h = (start.size.h + dy).max(MIN_WINDOW_SIZE.1);
    }
    if edges & EDGE_LEFT != 0 {
        w = (start.size.w - dx).max(MIN_WINDOW_SIZE.0);
        x = start.loc.x + start.size.w - w;
    }
    if edges & EDGE_TOP != 0 {
        h = (start.size.h - dy).max(MIN_WINDOW_SIZE.1);
        y = start.loc.y + start.size.h - h;
    }
    Rectangle::new((x, y).into(), (w, h).into())
}

/// Mutter's sticky mouse focus: an activation in sloppy or mouse mode
/// keeps focus against stationary crossings until the pointer moves, and
/// against every crossing until it has moved 50 px.
#[derive(Debug, Clone, Copy)]
struct StickyFocus {
    /// Pointer travel since the activation.
    distance: f64,
}

/// A crossing waiting for the pointer to rest (Mutter's 25 ms poll).
#[derive(Debug, Clone, Copy)]
struct PointerRest {
    window: Option<u64>,
    pos: (i32, i32),
    due: std::time::Instant,
}

/// A grab started without raise-on-click: it raises at its end unless
/// it travelled the threshold (meta-window-drag.c).
#[derive(Debug, Clone, Copy)]
struct GrabRaise {
    id: u64,
    start: Point<f64, Logical>,
    /// Largest axis offset from `start` seen so far.
    distance: f64,
}

/// One eased window move of the keyboard's slide (`_animateWindow`).
#[derive(Debug, Clone, Copy)]
struct OskSlideMove {
    id: u64,
    from: i32,
    to: i32,
    start: std::time::Duration,
    duration: std::time::Duration,
}

/// What takes the pointer above every managed window
/// ([`WindowManager::chrome_at`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Chrome {
    /// A layer-shell surface of the shell.
    Layer,
    /// An override-redirect X11 window ([`unmanaged`]).
    #[cfg(feature = "xwayland")]
    Unmanaged,
}

/// The last pointer button press, as far as double clicks on a strip
/// window's resize edges go.
#[derive(Debug, Clone, Copy)]
struct ResizePress {
    button: u32,
    /// Event time, milliseconds (wraps).
    time: u32,
    /// Whether it completed a double click, once it asked for a resize: a
    /// client may ask twice for one press.
    double_click: Option<bool>,
}

/// The strip column with the focus, read before it goes to another
/// workspace: a dialog is attached only while its parent is on the same
/// workspace.
struct FocusedColumn {
    /// The window with the focus: one of `members` or a dialog.
    focused: u64,
    column: u64,
    /// The column's windows, top to bottom.
    members: Vec<u64>,
    /// `members` and their dialogs.
    family: Vec<u64>,
}

/// A scroll-mode focus mark drawn this frame
/// ([`WindowManager::focus_marks`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawnMark {
    pub workspace: u32,
    pub window: u64,
    /// The window's rectangle as drawn (logical); the mark goes around it.
    pub rect: Rectangle<i32, Logical>,
    /// Below 1 only while a fade-only workspace switch crossfades.
    pub alpha: f32,
    /// Whether this is the focused workspace's mark.
    pub focused: bool,
}

pub struct WindowManager {
    /// Active interactive move/resize, if any (#58).
    grab: Option<PointerGrab>,
    /// The press a strip resize may start from; `None` once the window
    /// menu's Resize ran, which is no click.
    resize_press: Option<ResizePress>,
    /// Where the grab's pointer or touch point is: the pointer position,
    /// or the touch point driving a move begun from a touch.
    grab_pos: Point<f64, Logical>,
    /// The touch slot driving `grab` (a header-bar drag begun by touch,
    /// or a Super+touch move); `None` while the pointer drives it.
    touch_grab: Option<u32>,
    /// The finger that may scroll the strip or move a window of it. Its
    /// slot is in `touch_swallowed` too, so once this is dropped the rest
    /// of the sequence goes nowhere.
    strip_touch: Option<StripTouch>,
    /// Touch slots whose begin a popup dismissal, modal dialog or
    /// window-move press consumed: the rest of the sequence goes nowhere.
    touch_swallowed: std::collections::HashSet<u32>,
    /// `wl_touch.cancel` rounds sent to clients (state file).
    touch_cancels: u64,
    /// Where each touch point the manager follows is now, by slot.
    touch_points: HashMap<u32, Point<f64, Logical>>,
    /// GNOME Shell's keyboard window slide (#349): which window the
    /// keyboard moved up, and its moves in flight.
    osk_slide: crate::osk::WindowSlide,
    osk_slide_moves: Vec<OskSlideMove>,
    /// When a retired touch capability goes ([`Self::retire_touch_capability`]).
    touch_retire_at: Option<std::time::Instant>,
    /// Window focused before it had a surface to focus (an X11 window
    /// mapped before association): the seat follows once it does.
    focus_awaits_surface: Option<u64>,
    /// X11 window holding the X server's input focus. Keyboard focus is
    /// Xwayland's wl_surface, which alone does not move X focus: without
    /// SetInputFocus the X server stays PointerRoot and keys reach
    /// whichever X11 window lies under the X pointer, not the focused one.
    #[cfg_attr(not(feature = "xwayland"), allow(dead_code))]
    x11_input_focus: Option<u64>,
    /// Button whose press dismissed a popup grab: its release is
    /// swallowed too, so the window beneath never sees half a click.
    swallowed_button: Option<u32>,
    /// The right button is down after toggling where a held move drops
    /// ([`WindowManager::toggle_move_target`]): its release is swallowed.
    /// Apart from `swallowed_button`, which may hold the move's own button.
    move_toggle_held: bool,
    model: StateModel,
    windows: HashMap<u64, ManagedWindow>,
    surface_index: HashMap<WlSurface, u64>,
    /// The managed X11 windows: ids, frames, maps waiting for a frame and
    /// the `WM_STATE` sent.
    #[cfg(feature = "xwayland")]
    x11: x11::X11Windows,
    /// Mapped override-redirect X11 windows (menus, tooltips), bottom to
    /// top: drawn and given the pointer, never managed (see
    /// [`unmanaged`]).
    #[cfg(feature = "xwayland")]
    x11_unmanaged: Vec<X11Surface>,
    /// The override-redirect surface an Xwayland keyboard grab holds the
    /// keyboard on ([`unmanaged`], `reconcile_x11_grab_lock`).
    #[cfg(feature = "xwayland")]
    x11_grab_lock: Option<WlSurface>,
    /// Model ids bottom-to-top; focus raises to the top.
    stacking: Vec<u64>,
    /// Windows kept across logins ([`crate::window_memory`]); none unless
    /// switched on.
    memory: Option<crate::window_memory::Memory>,
    /// The last column width given to each app ([`crate::width_memory`]).
    width_memory: crate::width_memory::WidthMemory,
    /// The saved place in the order of each window put back at login.
    remembered: HashMap<u64, usize>,
    /// Where restored windows stood in the strip, so that those that open
    /// later take their place among them.
    strip_restored: HashMap<u64, StripPlace>,
    /// The session is ending and every window session has been recorded as
    /// it stood: windows closing from now on change nothing.
    sessions_frozen: bool,
    // Explicit activation history is independent of raising transient families.
    // GNOME workspace.c focus_ancestor_or_mru_window uses MRU after detach.
    focus_history: Vec<u64>,
    /// Strip navigation with Super held (PaperWM): the windows it has
    /// selected, the current one first. Focus and the keyboard stay where
    /// they were until Super's release commits; empty when none is under
    /// way.
    strip_preview: Vec<u64>,
    /// The screen edge whose preview the pointer brought up
    /// ([`Self::edge_preview`]).
    edge_hover: Option<edge_preview::EdgeHover>,
    /// The pointer's stay at a screen edge, for the dwell activation.
    edge_visit: Option<edge_preview::EdgeVisit>,
    /// `org.tuna.shell.strip edge-preview-*`.
    edge_previews: EdgePreviewSettings,
    /// Windows denied focus as they mapped (`focus-new-windows` strict)
    /// that wait for their first size to be placed and stacked against the
    /// focus window ([`Self::settle_denied_focus`]).
    denied_focus: HashSet<u64>,
    cascade: i32,
    keyboard: Option<KeyboardHandle<State>>,
    pointer: Option<PointerHandle<State>>,
    /// Present while a touchscreen is (Mutter advertises the seat's
    /// touch capability only then).
    touch: Option<smithay::input::touch::TouchHandle<State>>,
    pointer_pos: Point<f64, Logical>,
    /// The shell's accelerator grabs, the keys held on them and what
    /// they fired (see [`accelerators`]).
    accelerators: accelerators::Accelerators,
    /// Input is going to the session-lock surface.
    lock_input_active: bool,
    /// The session is locked: from `engage_lock` (or the first
    /// [`Self::hold_lock_focus`]) until [`Self::unlock_input`]. While set,
    /// focus changes update the model only; the seat stays with the lock
    /// and `unlock_input` applies the model focus.
    session_locked: bool,
    /// Physical holds quarantined at unlock, until their genuine keyup.
    unlock_quarantined: HashSet<Keycode>,
    /// Unlock found no popup grab to return the keyboard to: the next
    /// reconcile re-delivers pointer focus, as after a grab.
    unlock_pointer_refocus: bool,
    /// A touchpad swipe began on the session-lock surface and has not
    /// ended: only its updates and end follow it there.
    lock_swipe: bool,
    /// Tablet tools in proximity (P-IN-05).
    tablet: tablet_input::TabletFocus,
    /// Window-menu requests `(window, x, y)` in global logical pixels,
    /// drained by the runtime for the shell.
    menu_requests: Vec<(u64, i32, i32)>,
    /// The wallpaper's right click and long press (GNOME's background
    /// menu); the runtime drains what they recognized for the shell.
    background: crate::background_menu::Gestures,
    /// The active workspace at the last reconcile.
    last_active_workspace: Option<u32>,
    /// The workspace last switched away from (niri
    /// `focus-workspace-previous`), renumbered with it; `None` once it is
    /// removed.
    departed_workspace: Option<u32>,
    /// The Alt-Tab switcher: its chords, session and drive events.
    switcher: switcher::Switcher,
    /// Shift, Ctrl, Alt and Super holds (see [`modifiers`]).
    modifiers: modifiers::HeldModifiers,
    /// Workspace-switcher popups `(index, count)` for the shell.
    workspace_popups: Vec<(u32, u32)>,
    /// A workspace key or wheel step that had nowhere to go: -1 before the
    /// first workspace, 1 past the last. The runtime shows it as the edge
    /// bump ([`crate::workspace_slide::WorkspaceSlide::bump`]) when asked.
    edge_bump: Option<i32>,
    /// Key repeat as last set: rate (keys/s, 0 off) and delay (ms).
    repeat: (i32, i32),
    a11y_shadow: crate::a11y_shadow::Shadow,
    keymap_generation: u64,
    remote_keymap: remote_keymap::RemoteKeymap,
    /// Built-in source changes are deferred until runtime releases old-map aids.
    input_source_switches: Vec<bool>,
    /// The locked layout the shell knows of: the one it last set, a keymap
    /// reload kept, or [`Self::take_input_source_change`] reported.
    shell_layout: u32,
    /// Session window-management mode (scrollable-tiling spec).
    /// Gnome by default; Super+Shift+T switches the whole session.
    mode: SessionMode,
    /// Horizontal strip view in logical pixels, per output and workspace:
    /// offset, drawn position and animation. Each target is clamped to
    /// that strip's overflow.
    strip_views: HashMap<StripKey, StripViewState>,
    /// The primary output's name, which the strip is on; the last one
    /// while no output is connected.
    strip_primary: String,
    /// The output keys and new windows go to in scroll mode (ADR 0019), by
    /// connector name: the last one pressed or focused.
    focused_output: String,
    /// The window whose output that is, so that it follows the window's
    /// moves; `None` after a press away from the focused window.
    focused_output_window: Option<u64>,
    /// Every output's name and rectangle, as last seen with one connected:
    /// what a strip's owner is drawn and takes input on.
    strip_output_rects: Vec<(String, Rectangle<i32, Logical>)>,
    animations_enabled: bool,
    column_animations: HashMap<u64, crate::animation::ColumnSpring>,
    /// `org.tuna.shell.strip`'s animation keys (#2025).
    animation_settings: crate::animation_settings::AnimationSettings,
    /// Super+wheel travel short of a whole detent, per axis (value120).
    strip_wheel: (f64, f64),
    /// When Super+wheel last switched workspace, for niri's cooldown.
    strip_wheel_workspace_at: Option<u32>,
    /// A three-finger touchpad swipe holding the strip view (niri's
    /// view gesture, [`crate::strip_swipe`]).
    strip_gesture: Option<crate::strip_swipe::StripGesture>,
    /// The output of the strip `strip_gesture` began on.
    strip_gesture_output: String,
    /// Where the view was when the top bar's position indicator took hold
    /// of it, for a cancelled drag.
    strip_scrollbar_held: Option<f64>,
    /// Dwell belongs to the active strip move, never an idle global timer.
    strip_edge_direction: i8,
    strip_edge_elapsed: f64,
    strip_edge_first_frame: bool,
    /// How often the user slid the strip view, for [`Self::layout_snapshot`]:
    /// the offset alone does not say who moved it.
    strip_slides: u64,
    /// The workspaces under numbers that compaction does not change, for
    /// [`Self::layout_snapshot`].
    workspace_keys: crate::layout_events::WorkspaceKeys,
    /// The drift key held down ([`Self::step_strip_drift`]).
    strip_drift: Option<StripDrift>,
    /// Where a client drag-and-drop is, and the work area it scrolls
    /// within, while one runs over the active scroll-mode workspace
    /// (niri's `dnd-edge-view-scroll`); set each tick by the runtime.
    client_dnd_edge: Option<(Point<f64, Logical>, Rectangle<i32, Logical>)>,
    /// The output under a strip move's pointer and its work area, for edge
    /// scrolling there.
    strip_move_work: Option<(String, Rectangle<i32, Logical>)>,
    /// Width choice per strip column ([`ManagedWindow::strip_column`]):
    /// recorded when the column enters the strip, so a later
    /// `default-column-width` leaves it alone. Columns with no member left
    /// drop their entry.
    strip_widths: HashMap<u64, ColumnWidth>,
    /// Strip columns shown as tabs (niri `toggle-column-tabbed-display`,
    /// Super+W). Every member takes the column's full height; only the
    /// active tab is drawn ([`Self::tab_active`]).
    strip_tabbed: HashSet<u64>,
    /// niri's live scrolling-layout options. The layout itself reads
    /// [`Self::strip_layout_gap`], which makes room for the borders.
    strip_gap: i32,
    strip_struts: StripStruts,
    strip_presets: Vec<f64>,
    /// Whether a strip move shows where it would drop
    /// (`org.tuna.shell.strip insert-hint`).
    insert_hint: bool,
    /// Whether a strip move takes its window out of the layout until the
    /// drop (`org.tuna.shell.strip move-leaves-layout`).
    move_leaves_layout: bool,
    /// Scroll mode's shortcuts (`org.tuna.shell.strip.keybindings`).
    strip_keys: StripKeys,
    /// How many leading workspaces dynamic compaction keeps in scroll mode
    /// (`org.tuna.shell.strip keep-named-workspaces`).
    kept_workspaces: u32,
    /// Workspace name each app id opens on in scroll mode
    /// (`org.tuna.shell.strip open-on-workspace`).
    open_on_workspace: HashMap<String, String>,
    /// GNOME's `workspace-names`, by position.
    workspace_names: Vec<String>,
    /// Names of the workspaces scroll mode shows without the top bar,
    /// trimmed (`org.tuna.shell.strip workspaces-without-top-bar`).
    without_top_bar: HashSet<String>,
    /// The names in `without_top_bar` whose bar Super+Ctrl+B brought back,
    /// for the session.
    top_bar_back: HashSet<String>,
    /// Width of columns opened from now on; 0 lets the window choose.
    strip_default_width: f64,
    /// Per-app rules for columns opened from now on (#2007).
    window_rules: WindowRules,
    /// Windows whose rule is not settled yet: a window may be mapped before
    /// its first commit, with its app id and title still on their way
    /// ([`Self::settle_window_rule`]).
    opening: HashMap<u64, Opening>,
    /// Farthest pointer focus may scroll the view, as a fraction of the
    /// work-area width.
    strip_hover_max_scroll: f64,
    /// PaperWM's `drift-speed`, in pixels per millisecond.
    strip_drift_speed: i32,
    center_focused_column: CenterFocusedColumn,
    /// How the focused strip column is marked (`org.tuna.shell.strip
    /// focus-indicator`, #1497).
    focus_indicator: FocusIndicator,
    /// The selection's look (`org.tuna.shell.strip selection-border-*`,
    /// #2027).
    selection_style: SelectionStyle,
    /// The ring's look (`org.tuna.shell.strip focus-ring-*`, #2027).
    focus_ring: FocusRing,
    /// The border around every strip window (`org.tuna.shell.strip
    /// border-*`, #2027).
    strip_border: FocusRing,
    /// Where scroll mode opens new windows (PaperWM `open-window-position`).
    open_position: OpenWindowPosition,
    /// Windows picked up in take mode (PaperWM `take-window`), in the
    /// order they were taken; they keep their slots until dropped.
    taken: Vec<u64>,
    /// `org.gnome.desktop.a11y.interface high-contrast`.
    high_contrast: bool,
    /// The PaperWM-style selection, in strip coordinates (the columns'
    /// own, before the view's offset).
    selection: Option<crate::animation::FocusMark>,
    /// The active workspace `selection` was last aimed on.
    selection_workspace: u32,
    /// Layouts chosen from the keyboard, for the runtime to write back to
    /// `org.tuna.shell.wm layout-mode` so the choice persists.
    mode_writes: Vec<LayoutMode>,
    /// Super+Shift+W cycles not yet written to `open-window-position`.
    position_writes: Vec<OpenWindowPosition>,
    /// Super+Shift+C cycles not yet written to `center-focused-column`.
    centering_writes: Vec<CenterFocusedColumn>,
    /// Super+Ctrl+B's choice for the workspaces not in `without_top_bar`,
    /// kept for the session; it applies in scroll mode only
    /// ([`Self::top_bar_hidden`]).
    top_bar_off: bool,
    /// Last strip column id handed out.
    next_strip_column: u64,
    /// Tile heights of the column under a direct strip resize, for
    /// cancellation (the grab itself stays `Copy`).
    strip_resize_heights: Vec<(u64, TileHeight)>,
    /// Client size limits the strip was last laid out with: a client
    /// changing them re-sizes its column (niri `update_window`).
    strip_hints: HashMap<u64, SizeHints>,
    /// The strip's column order (stacking order) when scroll mode was
    /// last left, put back when it returns: leaving raises the focused
    /// window, and a round trip must not reorder the columns (#1675).
    strip_stacking: Vec<u64>,
    /// Transient windows held out of the strip in scroll mode: they float
    /// over their parent (niri `open-floating` for parented windows).
    scroll_dialogs: HashSet<u64>,
    /// GNOME's workspace switch motion, stepped by the runtime once a
    /// frame. Only render positions use it.
    workspace_slide: crate::workspace_slide::WorkspaceSlide,
    /// Last hub overview flag seen (set by the runtime each tick).
    overview_open: bool,
    /// Window focused before the overview parked keyboard focus.
    pre_overview_focus: Option<u64>,
    /// The window left activated while the overview holds the keyboard
    /// (GNOME keeps the focused window's activated look there).
    overview_activated: Option<u64>,
    /// The window this manager last told it was activated. The shell's
    /// ActivateWindow sets the model's focus before the manager applies
    /// it, so the model cannot say which window to deactivate.
    activated: Option<u64>,
    /// Overview surface keyboard focus is parked on, if parked.
    overview_held: Option<WlSurface>,
    /// An exclusive-keyboard layer surface holding the keyboard (a
    /// modal dialog), released back to the focused window on unmap.
    exclusive_held: Option<WlSurface>,
    /// The focused window's close dialog, which has the keyboard for it.
    close_dialog_held: Option<WlSurface>,
    /// Where the close dialogs were drawn at the pointer's last repick.
    close_dialogs_picked: Vec<(u64, SurfacePlacement)>,
    /// Maximize/tile/fullscreen transitions (#496): layout changes
    /// queue here and the runtime draws them.
    size_changes: crate::size_change::SizeChanges<crate::size_change::Snapshot>,
    window_lifecycle: crate::window_lifecycle::Lifecycle,
    workspace_policy: tuna_shell_control::WorkspacePolicy,
    /// `org.gnome.mutter center-new-windows` (default on, as in GNOME).
    center_new_windows: bool,
    /// `org.gnome.mutter auto-maximize` (default on, as in GNOME).
    auto_maximize: bool,
    /// Per workspace, the windows GNOME's `show-desktop` key hid, bottom
    /// to top (mutter's `MetaWorkspace::showing_desktop`).
    showing_desktop: HashMap<u32, Vec<u64>>,
    /// Floating windows `maximize-vertically` / `maximize-horizontally`
    /// stretched, with the extent each axis goes back to.
    partial_maximized: HashMap<u64, PartialMaximize>,
    maximize_requested: HashSet<u64>,
    /// The shell's text direction: mutter mirrors automatic placement.
    right_to_left: bool,
    workspace_outputs: Vec<crate::workspace_policy::OutputBounds>,
    floating_workareas: Vec<(String, crate::output_constraints::Rect)>,
    /// The output layout in effect when the last output went away: the
    /// windows' monitors stay valid while none is connected (Mutter
    /// keeps `window->monitor` and `preferred_logical_monitor`), so the
    /// next output change re-homes them from there.
    unplugged_outputs: Vec<(String, Rectangle<i32, Logical>)>,
    workspace_tracker: crate::workspace_tracker::WorkspaceTracker,
    modal_dim: crate::modal_dim::ModalDim,
    icon_geometries: HashMap<u64, Rectangle<i32, Logical>>,
    /// GNOME's focus policy (`org.gnome.desktop.wm.preferences`), live.
    focus_policy: crate::focus_policy::FocusPolicy,
    /// Mutter's `pointer_window` at the last crossing (`Some(None)`: no
    /// window, i.e. the desktop or shell chrome); `None` before the first.
    pointer_window: Option<Option<u64>>,
    /// Window-model and scene changes since the last completed pointer repick.
    pointer_scene_revision: u64,
    pointer_scene_dirty: std::cell::Cell<bool>,
    /// Windows sprung on in the mosaic since the last completed repick.
    pointer_scene_moved: std::cell::Cell<bool>,
    /// Where on the surface under it the client last heard the pointer is.
    pointer_local: Option<Point<f64, Logical>>,
    sticky_focus: Option<StickyFocus>,
    pointer_rest: Option<PointerRest>,
    /// Pending auto-raise `(window, due)`.
    auto_raise: Option<(u64, std::time::Instant)>,
    grab_raise: Option<GrabRaise>,
    /// Mutter's edge-resistance data for the window being moved, built
    /// when the move began (`meta_window_drag_ensure_edge_resistance_data`).
    move_edges: Option<(u64, crate::edge_resistance::EdgeData)>,
    /// The last move step snapped (Shift held): no tiling then, and the
    /// release does not tile (`end_grab_op`'s `last_edge_resistance_flags`).
    move_snapping: bool,
    /// Mutter's alive checks and the close dialog (#1035).
    alive: alive::AliveState,
    /// The window moved with a client drag (xdg_toplevel_drag_v1).
    toplevel_drag: Option<toplevel_drag::ToplevelWindowDrag>,
    /// Mutter's suspend state of the native windows (#503).
    suspension: crate::suspend::Suspension,
    /// Mutter's `demands-attention` and `urgent` flags.
    attention: attention::Attention,
    /// Mosaic mode (experiment, `org.tuna.shell.mosaic`). It stays on
    /// underneath scroll mode, which is how leaving scroll mode finds the
    /// previous layout.
    mosaic: mosaic::Mosaic,
    /// Windows hidden from captures ([`Self::capture_excluded`]).
    capture_marks: HashSet<u64>,
    /// Verified launcher app ids (`org.tuna.shell.launcher app-ids`, #1686).
    launcher_app_ids: HashSet<String>,
    /// Scratch overlay window rules (`org.tuna.shell.scratch`).
    scratch_rules: crate::scratch::OverlayRules,
    /// Apps whose windows are clipped to rounded corners although their
    /// client draws them square (`org.tuna.shell.wm round-corner-app-ids`,
    /// #3511).
    round_corner_app_ids: HashSet<String>,
    /// Every app's windows are clipped too (`round-all-corners`, #3991).
    round_all_corners: bool,
    /// [`Self::round_corner_generation`].
    round_corner_generation: u32,
}

/// The apps `round-corner-app-ids` lists until the setting is read: Zen
/// Browser, by its Wayland app id, its desktop file's and its Flatpak's.
pub const DEFAULT_ROUND_CORNER_APP_IDS: [&str; 3] = ["zen", "zen-browser", "app.zen_browser.zen"];

/// The radius, in logical pixels, a window of `layout` is clipped to when
/// it is on the round-corner list: libadwaita's, for a floating or strip
/// window. Maximized, tiled and fullscreen windows are square, as is a
/// strip window told it is fullscreen.
fn rounded_radius(layout: WindowLayout, windowed_fullscreen: bool) -> i32 {
    match layout {
        WindowLayout::Strip if windowed_fullscreen => 0,
        WindowLayout::Floating | WindowLayout::Strip => {
            crate::background_effect::WINDOW_CORNER_RADIUS
        }
        WindowLayout::Maximized
        | WindowLayout::Tiled(_)
        | WindowLayout::Fullscreen
        | WindowLayout::StripFullscreen => 0,
    }
}

/// Where strip edge scrolling reads its input from: the pointer position,
/// the work area it scrolls within, the workspace it belongs to, the
/// trigger width, and the speed in px/s. A strip move keeps its own band
/// and speed; a client drag follows niri's defaults.
struct StripEdgeSource {
    /// The output of the strip it scrolls.
    output: String,
    pos: Point<f64, Logical>,
    work: Rectangle<i32, Logical>,
    workspace: u32,
    trigger: f64,
    speed: f64,
}

/// A held drift key, from its press ([`WindowManager::drift_strip`]).
#[derive(Debug, Clone, Copy)]
struct StripDrift {
    keycode: u32,
    /// The press's own step in pixels, negative toward the first column.
    step: f64,
    work: Rectangle<i32, Logical>,
    /// The workspace and the selected window it began on.
    workspace: u32,
    focus: Option<u64>,
    /// Seconds held, by the frames drawn.
    held: f64,
    first_frame: bool,
}

/// How long the seat keeps advertising touch after the last remote
/// touchscreen left.
pub const TOUCH_RETIRE_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

/// One sliding output: its logical rectangle, the slide's axis and where
/// its workspaces' wallpapers start along it.
pub type SlidePages = (
    Rectangle<i32, Logical>,
    crate::workspace_slide::Axis,
    Vec<i32>,
);

impl WindowManager {
    /// The output whose own slide moves `id` when workspaces are on every
    /// output; `None` keeps the primary's distance (`workspaces-only-on-primary`).
    fn slide_output(&self, id: u64) -> Option<crate::workspace_policy::OutputBounds> {
        if self.workspace_policy.only_on_primary {
            return None;
        }
        if let Some(rect) = self.on_strip_owner_rect(id) {
            return self
                .workspace_outputs
                .iter()
                .find(|o| (o.x, o.y) == (rect.loc.x, rect.loc.y))
                .copied();
        }
        let g = self.windows.get(&id)?.geometry;
        crate::workspace_policy::output_of(
            (g.loc.x, g.loc.y, g.size.w, g.size.h),
            &self.workspace_outputs,
        )
        .copied()
    }

    /// `id`'s slide placement this frame on its own output.
    fn frame_slide_placement(
        &self,
        id: u64,
        workspace: u32,
    ) -> Option<crate::workspace_slide::Placement> {
        match self.slide_output(id) {
            Some(output) => self
                .workspace_slide
                .frame_placement_on(workspace, (output.width, output.height)),
            None => self.workspace_slide.frame_placement(workspace),
        }
    }

    /// Each sliding output's logical rectangle, with the slide's axis and
    /// where its workspaces' wallpapers start along it this frame
    /// ([`crate::workspace_slide::WorkspaceSlide::pages_on`]).
    pub fn slide_pages(&self) -> Vec<SlidePages> {
        self.workspace_outputs
            .iter()
            .filter(|output| output.primary || !self.workspace_policy.only_on_primary)
            .filter_map(|output| {
                let pages = self
                    .workspace_slide
                    .frame_pages_on((output.width, output.height))?;
                let rect = Rectangle::new(
                    (output.x, output.y).into(),
                    (output.width, output.height).into(),
                );
                Some((rect, self.workspace_slide.axis(), pages))
            })
            .collect()
    }

    /// The rectangle window `id` is drawn in, if it is cut to one: a strip
    /// column and its dialogs to the strip's output, any other window to
    /// its output while a per-monitor slide runs.
    pub fn window_clip(&self, id: u64) -> Option<Rectangle<i32, Logical>> {
        self.strip_clip(id).or_else(|| self.slide_output_rect(id))
    }

    /// What of `rect`, window `id`'s visual bell flash, is drawn: `None`
    /// when [`window_clip`](Self::window_clip) leaves nothing.
    pub fn flash_rect(
        &self,
        id: u64,
        rect: Rectangle<i32, Logical>,
    ) -> Option<Rectangle<i32, Logical>> {
        match self.window_clip(id) {
            Some(clip) => rect.intersection(clip),
            None => Some(rect),
        }
    }

    /// Whether `id` is a strip column or a dialog of one. Such a window is
    /// on the strip's output wherever its rectangle is (ADR 0019).
    pub(crate) fn on_strip(&self, id: u64) -> bool {
        let column = |id| {
            matches!(
                self.window_layout(id),
                Some(WindowLayout::Strip | WindowLayout::StripFullscreen)
            )
        };
        self.mode == SessionMode::Scroll
            && (column(id)
                || self
                    .application_window(id)
                    .is_some_and(|root| root != id && column(root)))
    }

    /// The strip's output, for a window [`on_strip`](Self::on_strip) to be
    /// drawn and take input in. A column being moved under the pointer is
    /// shown wherever the pointer takes it.
    fn strip_clip(&self, id: u64) -> Option<Rectangle<i32, Logical>> {
        let root = self.application_window(id);
        let moved = matches!(
            self.grab,
            Some(PointerGrab::StripMove { owner, .. }) if root == Some(owner.id)
        ) || self
            .toplevel_strip_dragged()
            .is_some_and(|lifted| root == Some(lifted));
        self.on_strip_owner_rect(id).filter(|_| !moved)
    }

    /// The connector name of the output that owns window `id`'s strip:
    /// its application window's, for a dialog or popup. A window floating
    /// over per-output strips belongs to the one of the output it is on,
    /// however it got there.
    fn strip_owner(&self, id: u64) -> &str {
        let root = self.application_window(id).unwrap_or(id);
        let Some(window) = self.windows.get(&root) else {
            return &self.strip_primary;
        };
        if window.strip_floating {
            if let Some((name, _)) = Self::output_of(window.geometry, &self.strip_output_rects) {
                return name;
            }
        }
        &window.strip_output
    }

    /// The rectangle of [`Self::strip_owner`]'s output.
    fn strip_owner_rect(&self, id: u64) -> Option<Rectangle<i32, Logical>> {
        let owner = self.strip_owner(id);
        self.strip_output_rects
            .iter()
            .find_map(|(name, rect)| (name == owner).then_some(*rect))
            .filter(|rect| !rect.is_empty())
    }

    /// [`Self::strip_owner_rect`] of a window [`on_strip`](Self::on_strip).
    /// Asked first: in GNOME mode and for a floating window it is the
    /// cheaper answer.
    fn on_strip_owner_rect(&self, id: u64) -> Option<Rectangle<i32, Logical>> {
        self.on_strip(id)
            .then(|| self.strip_owner_rect(id))
            .flatten()
    }

    /// What of `rect` window `id` shows in: a strip column or its dialog
    /// only the part on the strip's output, `None` when none of it is.
    fn shown_in(&self, id: u64, rect: Rectangle<i32, Logical>) -> Option<Rectangle<i32, Logical>> {
        match self.strip_clip(id) {
            Some(clip) => rect.intersection(clip),
            None => Some(rect),
        }
    }

    /// The output of `outputs` window `id`, at `rect`, is on: the strip's
    /// for a column or its dialog, else the one `rect` overlaps most.
    fn output_on<'a>(
        &self,
        id: u64,
        rect: Rectangle<i32, Logical>,
        outputs: &'a [(String, Rectangle<i32, Logical>)],
    ) -> Option<&'a (String, Rectangle<i32, Logical>)> {
        match self.strip_home_output(id) {
            Some(home) => outputs.iter().find(|(name, _)| *name == home),
            None => Self::output_of(rect, outputs),
        }
    }

    /// The visible windows, each with the rectangle whose output gives it
    /// its surface scale and frame pacing: the strip's output for a column
    /// or its dialog, wherever it is scrolled.
    pub fn scale_targets(&self) -> Vec<(Window, Rectangle<i32, Logical>)> {
        self.visible_entries()
            .into_iter()
            .map(|(id, window, geometry)| (window, self.scale_rect(id, geometry)))
            .collect()
    }

    /// The rectangle whose output gives window `id`, at `geometry`, its
    /// scale.
    pub(crate) fn scale_rect(
        &self,
        id: u64,
        geometry: Rectangle<i32, Logical>,
    ) -> Rectangle<i32, Logical> {
        self.on_strip_owner_rect(id).unwrap_or(geometry)
    }

    /// Whether window `id` takes input at `pos`, as far as its
    /// [`strip_clip`](Self::strip_clip) goes: not on another output.
    fn inside_strip_clip(&self, id: u64, pos: Point<f64, Logical>) -> bool {
        self.strip_clip(id).is_none_or(|clip| {
            contains(clip, pos)
                || !self.workspace_outputs.iter().any(|o| {
                    let other = Rectangle::new((o.x, o.y).into(), (o.width, o.height).into());
                    other != clip && contains(other, pos)
                })
        })
    }

    /// Logical output rectangle to clip `id` to while a per-monitor slide is
    /// active (`workspaces-only-on-primary` false; `workspaceAnimation.js:17-24,201-212`).
    pub fn slide_output_rect(&self, id: u64) -> Option<Rectangle<i32, Logical>> {
        if !self.workspace_slide.running() || self.on_all_workspaces(id) {
            return None;
        }
        self.slide_output(id).map(|output| {
            Rectangle::new(
                (output.x, output.y).into(),
                (output.width, output.height).into(),
            )
        })
    }

    /// Whether `id` is a column, or a dialog of one, in a strip shown on
    /// every workspace: by its owner, wherever its rectangle is.
    fn on_sticky_strip(&self, id: u64) -> bool {
        self.workspace_policy.only_on_primary
            && self.on_strip(id)
            && self.strip_owner(id) != self.strip_primary
    }

    /// Keep the columns of strips shown on every workspace on the active
    /// one in the model, so that whatever asks a window's workspace finds
    /// them there, and they land on it when they stop being secondary.
    fn follow_sticky_strips(&mut self) {
        let active = self.model.active_workspace();
        let ids: Vec<u64> = self
            .windows
            .keys()
            .copied()
            .filter(|id| {
                self.on_sticky_strip(*id)
                    && self
                        .model
                        .window(*id)
                        .is_some_and(|entry| entry.workspace != active)
            })
            .collect();
        for id in ids {
            self.model.update(
                id,
                crate::state::WindowUpdate {
                    workspace: Some(active),
                    ..Default::default()
                },
            );
        }
    }

    fn on_all_workspaces(&self, id: u64) -> bool {
        self.windows.get(&id).is_some_and(|window| {
            window.sticky
                || self.on_sticky_strip(id)
                || (self.workspace_policy.only_on_primary
                    && !self.on_strip(id)
                    && crate::workspace_policy::on_secondary(
                        (
                            window.geometry.loc.x,
                            window.geometry.loc.y,
                            window.geometry.size.w,
                            window.geometry.size.h,
                        ),
                        &self.workspace_outputs,
                    ))
        })
    }

    /// Output scale/mode changes alter logical workareas independently of client
    /// requests. Preserve fitting windows that were fully visible, and title
    /// bars that were visible, once per change.
    /// Output changes the runtime reports to
    /// [`relocate_for_monitors_changed`](Self::relocate_for_monitors_changed)
    /// are handled there, which takes over this baseline: this pass catches
    /// the workarea changes nothing re-homed (the nested output's size and
    /// scale, a sensor rotation).
    fn reconcile_floating_workareas(&mut self, state: &State) {
        if self.grab.is_some() {
            return;
        }
        // The common idle tick must not allocate a fresh output-name cache.
        if state.outputs.len() == self.floating_workareas.len()
            && state
                .outputs
                .iter()
                .zip(&self.floating_workareas)
                .all(|(output, (name, area))| {
                    output.name == *name && *area == floating_workarea(output.loc, output.size)
                })
        {
            return;
        }
        let current = output_workareas(state);
        let mut moved = Vec::new();
        for (&id, window) in &mut self.windows {
            if window.layout != WindowLayout::Floating || window.unplaced {
                continue;
            }
            if let Some((x, y, _, _)) = crate::output_constraints::reposition_on_output(
                rect_tuple(window.geometry),
                &self.floating_workareas,
                &current,
            ) {
                window.geometry.loc = (x, y).into();
                moved.push(id);
            }
        }
        self.floating_workareas = current;
        for id in moved {
            self.configure(id, self.model.focused() == Some(id));
        }
    }

    fn refresh_workspace_affinity(&mut self, state: &State) {
        self.refresh_strip_primary(state);
        self.workspace_outputs = state
            .hot_corner_outputs()
            .into_iter()
            .map(|(rect, primary)| crate::workspace_policy::OutputBounds {
                x: rect.loc.x,
                y: rect.loc.y,
                width: rect.size.w,
                height: rect.size.h,
                primary,
            })
            .collect();
        let changes: Vec<_> = self
            .windows
            .keys()
            .copied()
            .filter_map(|id| {
                let on_all_workspaces = self.on_all_workspaces(id);
                (self.model.window(id)?.on_all_workspaces != on_all_workspaces)
                    .then_some((id, on_all_workspaces))
            })
            .collect();
        // Mutter's `meta_window_on_all_workspaces_changed`: a window
        // leaving the sticky state (unstuck, or moved from a secondary
        // output onto the primary with `workspaces-only-on-primary`)
        // lands on the currently active workspace, not the one it had
        // before it became sticky.
        let active = self.model.active_workspace();
        for (id, on_all_workspaces) in changes {
            self.model.update(
                id,
                crate::state::WindowUpdate {
                    on_all_workspaces: Some(on_all_workspaces),
                    workspace: (!on_all_workspaces).then_some(active),
                    ..Default::default()
                },
            );
        }
        self.follow_sticky_strips();
    }

    pub fn apply_workspace_policy(
        &mut self,
        state: &mut State,
        policy: tuna_shell_control::WorkspacePolicy,
    ) {
        let regroup = self.workspace_policy.only_on_primary != policy.only_on_primary;
        self.workspace_policy = policy;
        if regroup && self.mode == SessionMode::Scroll {
            self.refresh_strip_primary(state);
            self.regroup_strips(state);
        }
        if !policy.capture_exclusion {
            self.capture_marks.clear();
        }
        self.refresh_workspace_affinity(state);
        if self
            .model
            .set_fixed_workspace_count((!policy.dynamic).then_some(policy.fixed_count))
        {
            self.focus_topmost(state, self.model.active_workspace());
        }
    }

    /// Mutter's automatic placement preferences: `center-new-windows`
    /// and the text direction its first-fit and cascade mirror under.
    /// Applies to windows placed from now on, as in mutter. The workspace
    /// strip mirrors under the same text direction.
    pub fn set_window_placement(&mut self, center_new_windows: bool, right_to_left: bool) {
        self.center_new_windows = center_new_windows;
        self.right_to_left = right_to_left;
        self.workspace_slide.set_right_to_left(right_to_left);
    }

    /// Follow `org.gnome.mutter auto-maximize` live; it decides for
    /// windows placed from now on, as in mutter.
    pub fn set_auto_maximize(&mut self, enabled: bool) {
        self.auto_maximize = enabled;
    }

    /// Last known pointer position, for position-less events (button
    /// presses) that need a location, e.g. the Activities-strip trigger.
    pub fn pointer_pos(&self) -> Point<f64, Logical> {
        self.pointer_pos
    }

    fn touch_point_for(
        &self,
        slot: smithay::backend::input::TouchSlot,
    ) -> Option<Point<f64, Logical>> {
        let id = u32::try_from(i32::from(slot)).ok()?;
        self.touch_points.get(&id).copied()
    }

    /// Where the active client drag is: the pointer for a pointer drag
    /// (or when no drag runs), or the dragging finger for a touch drag.
    pub fn client_dnd_pos(&self, state: &State) -> Point<f64, Logical> {
        if state.client_dnd_pointer() {
            return self.pointer_pos;
        }
        if let Some((slot, start)) = state.client_dnd_touch() {
            return self.touch_point_for(slot).unwrap_or(start);
        }
        self.pointer_pos
    }

    /// Whether the seat's Num Lock is on (Mouse Keys stand aside).
    /// Num Lock, or `None` before the seat has a keyboard.
    pub fn keyboard_num_lock(&self) -> Option<bool> {
        self.keyboard
            .as_ref()
            .map(|keyboard| keyboard.modifier_state().num_lock)
    }

    pub fn num_lock(&self) -> bool {
        self.keyboard
            .as_ref()
            .is_some_and(|keyboard| keyboard.modifier_state().num_lock)
    }

    /// Actual LEDs after the seat's XKB state processed delivered input.
    pub(crate) fn keyboard_led_state(&self) -> Option<smithay::input::keyboard::LedState> {
        self.keyboard.as_ref().map(|keyboard| keyboard.led_state())
    }

    /// Empty manager; attaches keyboard and pointer capabilities to the
    /// state's seat and keeps their handles for input routing.
    pub fn new(state: &mut State) -> Self {
        let seat = state.seat_mut();
        let keyboard = seat.add_keyboard(XkbConfig::default(), 200, 200).ok();
        let pointer = Some(seat.add_pointer());
        Self {
            model: StateModel::new(),
            windows: HashMap::new(),
            surface_index: HashMap::new(),
            #[cfg(feature = "xwayland")]
            x11: x11::X11Windows::default(),
            #[cfg(feature = "xwayland")]
            x11_unmanaged: Vec::new(),
            #[cfg(feature = "xwayland")]
            x11_grab_lock: None,
            stacking: Vec::new(),
            focus_history: Vec::new(),
            strip_preview: Vec::new(),
            edge_hover: None,
            edge_visit: None,
            edge_previews: EdgePreviewSettings::default(),
            denied_focus: HashSet::new(),
            cascade: 0,
            keyboard,
            pointer,
            touch: None,
            pointer_pos: (0.0, 0.0).into(),
            accelerators: accelerators::Accelerators::default(),
            lock_input_active: false,
            session_locked: false,
            unlock_quarantined: HashSet::new(),
            unlock_pointer_refocus: false,
            lock_swipe: false,
            tablet: tablet_input::TabletFocus::default(),
            menu_requests: Vec::new(),
            background: crate::background_menu::Gestures::default(),
            last_active_workspace: None,
            departed_workspace: None,
            switcher: switcher::Switcher::default(),
            modifiers: modifiers::HeldModifiers::default(),
            workspace_popups: Vec::new(),
            edge_bump: None,
            swallowed_button: None,
            move_toggle_held: false,
            focus_awaits_surface: None,
            x11_input_focus: None,
            grab: None,
            resize_press: None,
            grab_pos: Point::default(),
            touch_grab: None,
            strip_touch: None,
            touch_swallowed: Default::default(),
            touch_cancels: 0,
            touch_retire_at: None,
            touch_points: HashMap::new(),
            osk_slide: crate::osk::WindowSlide::default(),
            osk_slide_moves: Vec::new(),
            mode: SessionMode::Gnome,
            strip_views: HashMap::new(),
            strip_primary: String::new(),
            focused_output: String::new(),
            focused_output_window: None,
            strip_output_rects: Vec::new(),
            animations_enabled: true,
            column_animations: HashMap::new(),
            animation_settings: Default::default(),
            strip_wheel: (0.0, 0.0),
            strip_wheel_workspace_at: None,
            strip_gesture: None,
            strip_gesture_output: String::new(),
            strip_scrollbar_held: None,
            strip_edge_direction: 0,
            strip_edge_elapsed: 0.0,
            strip_edge_first_frame: false,
            strip_slides: 0,
            workspace_keys: Default::default(),
            strip_drift: None,
            client_dnd_edge: None,
            strip_move_work: None,
            strip_widths: HashMap::new(),
            strip_tabbed: HashSet::new(),
            strip_gap: Self::STRIP_GAP,
            strip_struts: StripStruts::default(),
            strip_presets: Self::STRIP_PRESETS.to_vec(),
            insert_hint: true,
            // The setting's default is on, and the runtime applies it. A bare
            // manager keeps the slot, so the tests built on one cover the
            // opt-out.
            move_leaves_layout: false,
            strip_keys: StripKeys::default(),
            kept_workspaces: 0,
            open_on_workspace: HashMap::new(),
            workspace_names: Vec::new(),
            without_top_bar: HashSet::new(),
            top_bar_back: HashSet::new(),
            strip_default_width: Self::STRIP_DEFAULT_PROPORTION,
            window_rules: WindowRules::default(),
            opening: HashMap::new(),
            strip_hover_max_scroll: 0.0,
            strip_drift_speed: Self::STRIP_DRIFT_SPEED,
            center_focused_column: CenterFocusedColumn::default(),
            focus_indicator: FocusIndicator::default(),
            selection_style: SelectionStyle::default(),
            focus_ring: FocusRing::default(),
            strip_border: FocusRing::border_default(),
            open_position: OpenWindowPosition::default(),
            taken: Vec::new(),
            high_contrast: false,
            selection: None,
            selection_workspace: 0,
            mode_writes: Vec::new(),
            position_writes: Vec::new(),
            centering_writes: Vec::new(),
            top_bar_off: false,
            next_strip_column: 0,
            strip_resize_heights: Vec::new(),
            strip_hints: HashMap::new(),
            strip_stacking: Vec::new(),
            scroll_dialogs: HashSet::new(),
            workspace_slide: Default::default(),
            // add_keyboard below: 200 ms delay, 200 keys/s.
            repeat: (200, 200),
            a11y_shadow: Default::default(),
            keymap_generation: 1,
            remote_keymap: Default::default(),
            input_source_switches: Vec::new(),
            shell_layout: 0,
            overview_open: false,
            pre_overview_focus: None,
            overview_activated: None,
            activated: None,
            overview_held: None,
            exclusive_held: None,
            close_dialog_held: None,
            close_dialogs_picked: Vec::new(),
            size_changes: Default::default(),
            window_lifecycle: Default::default(),
            workspace_policy: Default::default(),
            center_new_windows: true,
            auto_maximize: true,
            showing_desktop: HashMap::new(),
            partial_maximized: HashMap::new(),
            maximize_requested: HashSet::new(),
            right_to_left: false,
            workspace_outputs: Vec::new(),
            floating_workareas: Vec::new(),
            unplugged_outputs: Vec::new(),
            workspace_tracker: Default::default(),
            modal_dim: Default::default(),
            icon_geometries: Default::default(),
            focus_policy: Default::default(),
            pointer_window: None,
            pointer_scene_revision: u64::MAX,
            pointer_scene_dirty: std::cell::Cell::new(true),
            pointer_scene_moved: Default::default(),
            pointer_local: None,
            sticky_focus: None,
            pointer_rest: None,
            auto_raise: None,
            grab_raise: None,
            move_edges: None,
            move_snapping: false,
            alive: alive::AliveState::new(state),
            toplevel_drag: None,
            suspension: Default::default(),
            attention: Default::default(),
            mosaic: Default::default(),
            memory: None,
            width_memory: Default::default(),
            remembered: HashMap::new(),
            strip_restored: HashMap::new(),
            sessions_frozen: false,
            capture_marks: HashSet::new(),
            launcher_app_ids: HashSet::new(),
            scratch_rules: Default::default(),
            round_corner_app_ids: DEFAULT_ROUND_CORNER_APP_IDS
                .iter()
                .map(|id| (*id).to_owned())
                .collect(),
            round_all_corners: false,
            round_corner_generation: 0,
        }
    }

    /// Set the apps whose windows are clipped to rounded corners
    /// (`org.tuna.shell.wm round-corner-app-ids`, #3511); none turns it off.
    pub fn set_round_corner_app_ids<I, S>(&mut self, ids: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let ids: HashSet<String> = ids
            .into_iter()
            .map(|id| id.as_ref().to_owned())
            .filter(|id| !id.is_empty())
            .collect();
        if ids != self.round_corner_app_ids {
            self.round_corner_app_ids = ids;
            self.round_corner_generation = self.round_corner_generation.wrapping_add(1);
        }
    }

    /// Round every app's windows, listed or not
    /// (`org.tuna.shell.wm round-all-corners`, #3991).
    pub fn set_round_all_corners(&mut self, on: bool) {
        if on != self.round_all_corners {
            self.round_all_corners = on;
            self.round_corner_generation = self.round_corner_generation.wrapping_add(1);
        }
    }

    /// Changes when the settings that pick the rounded windows do. No
    /// client damages its corners then, so the frame signature carries it.
    pub fn round_corner_generation(&self) -> u32 {
        self.round_corner_generation
    }

    /// The radius, in logical pixels, window `id` is clipped to at its
    /// corners: libadwaita's for a floating or strip window of a listed app
    /// ([`Self::set_round_corner_app_ids`]), or of any normal window or
    /// dialog with [`Self::set_round_all_corners`], else 0.
    pub fn round_corner_radius(&self, id: u64) -> i32 {
        let listed = self
            .model
            .window(id)
            .and_then(|entry| entry.app_id.as_deref())
            .is_some_and(|app| self.round_corner_app_ids.contains(app));
        // X11 docks, splashes, menus and the like are not app windows.
        let rounded = listed || (self.round_all_corners && self.lifecycle_kind(id).is_some());
        match self.windows.get(&id) {
            Some(window) if rounded => rounded_radius(window.layout, window.windowed_fullscreen),
            _ => 0,
        }
    }

    /// Update the configured `org.tuna.shell.launcher app-ids` set (#1686).
    /// Re-evaluates mapped windows so live changes take effect at once.
    pub fn set_launcher_app_ids<I, S>(&mut self, state: &mut State, ids: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let next: HashSet<String> = ids
            .into_iter()
            .map(|s| s.as_ref().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        if next == self.launcher_app_ids {
            return;
        }
        self.launcher_app_ids = next;
        let ids: Vec<u64> = self.windows.keys().copied().collect();
        for id in ids {
            let launcher = self.is_launcher(id);
            self.model.update(
                id,
                WindowUpdate {
                    skip_taskbar: Some(launcher),
                    ..Default::default()
                },
            );
            if launcher {
                self.focus_history.retain(|other| *other != id);
                self.scroll_dialogs.remove(&id);
                if self.window_layout(id) != Some(WindowLayout::Floating) {
                    self.restore_layout(id);
                }
                if !self.windows.get(&id).is_some_and(|w| w.unplaced) {
                    self.center_launcher(state, id);
                }
                self.configure(id, self.model.focused() == Some(id));
            } else if self.takes_column(id) {
                self.apply_layout(state, id, WindowLayout::Strip);
            }
        }
        self.keep_above_on_top();
        if self.mode == SessionMode::Scroll {
            self.relayout_strip(state);
        }
    }

    /// Configured launcher app ids (`org.tuna.shell.launcher app-ids`).
    pub fn launcher_app_ids(&self) -> &HashSet<String> {
        &self.launcher_app_ids
    }

    /// Whether `id` qualifies as a verified launcher toplevel: its
    /// `wp_security_context_v1` app id is in `launcher_app_ids` (#1686).
    pub fn is_launcher(&self, id: u64) -> bool {
        self.windows
            .get(&id)
            .and_then(|w| w.security_app_id.as_deref())
            .is_some_and(|app_id| self.launcher_app_ids.contains(app_id))
    }

    fn is_launcher_family(&self, id: u64, parents: &HashMap<u64, u64>) -> bool {
        self.is_launcher(id)
            || crate::transient_family::ancestors(id, parents)
                .into_iter()
                .any(|ancestor| self.is_launcher(ancestor))
    }

    /// Output containing the pointer, falling back to `new_window_output`.
    fn pointer_output(&self, state: &State) -> Option<Rectangle<i32, Logical>> {
        let pos = state.pointer_location().unwrap_or(self.pointer_pos);
        state
            .outputs
            .iter()
            .find(|entry| {
                Rectangle::new(entry.loc.into(), entry.size)
                    .to_f64()
                    .contains(pos)
            })
            .or_else(|| state.new_window_output())
            .map(|entry| Rectangle::new(entry.loc.into(), entry.size))
    }

    fn center_on_work_area(
        size: Size<i32, Logical>,
        work: Rectangle<i32, Logical>,
    ) -> Rectangle<i32, Logical> {
        let clamped: Size<i32, Logical> = (size.w.min(work.size.w), size.h.min(work.size.h)).into();
        let x = (work.loc.x + (work.size.w - clamped.w) / 2).max(work.loc.x);
        let y = (work.loc.y + (work.size.h - clamped.h) / 2).max(work.loc.y);
        Rectangle::new((x, y).into(), clamped)
    }

    fn center_launcher(&mut self, state: &State, id: u64) {
        let target = self.pointer_output(state);
        let work = Self::placement_work_area(state, target);
        if work.size.w <= 0 || work.size.h <= 0 {
            return;
        }
        if let Some(window) = self.windows.get_mut(&id) {
            let size = if window.geometry.size.w > 0 && window.geometry.size.h > 0 {
                window.geometry.size
            } else {
                (DEFAULT_WIDTH, DEFAULT_HEIGHT).into()
            };
            window.geometry = Self::center_on_work_area(size, work);
        }
        self.note_preferred_output(state, id);
    }

    /// Previous visible non-launcher window on the active workspace, for
    /// returning focus when a launcher closes or loses focus (#1686).
    fn previous_visible_window(&self) -> Option<u64> {
        let visible: HashSet<_> = self
            .visible_entries()
            .into_iter()
            .map(|(id, _, _)| id)
            .collect();
        self.focus_history
            .iter()
            .copied()
            .find(|id| visible.contains(id) && !self.is_launcher(*id))
            .or_else(|| {
                self.stacking
                    .iter()
                    .rev()
                    .copied()
                    .find(|id| visible.contains(id) && !self.is_launcher(*id))
            })
    }

    /// Record the hub overview flag (the runtime calls this each tick
    /// after polling control). The next [`reconcile`](Self::reconcile)
    /// steers focus.
    pub fn set_overview_open(&mut self, open: bool) {
        if self.overview_open != open {
            self.pointer_scene_dirty.set(true);
        }
        self.overview_open = open;
        if open {
            self.strip_drift = None;
        }
    }

    /// Whether keyboard focus is currently parked on the overview.
    pub fn overview_focus_held(&self) -> bool {
        self.overview_held.is_some()
    }

    /// Compositor-owned state model (revisioned windows/focus).
    pub fn model(&self) -> &StateModel {
        &self.model
    }

    /// Mutable model for control-command application.
    pub fn model_mut(&mut self) -> &mut StateModel {
        &mut self.model
    }

    /// Every mapped window on every workspace, bottom to top, for the
    /// overview (#54). Excludes verified launcher windows (#1686).
    pub fn overview_windows(&self) -> Vec<crate::overview::OverviewWindow> {
        let parents = self.transient_parents();
        let depths = self.mosaic_paint_order(&parents);
        self.stacking
            .iter()
            .filter(|id| !self.is_launcher_family(**id, &parents))
            .filter_map(|id| {
                let entry = self.model.window(*id)?;
                let window = self.windows.get(id)?;
                let (drawn, shown) = self.mosaic_desktop_place(*id, &parents)?;
                Some(crate::overview::OverviewWindow {
                    id: *id,
                    // A sticky window sits on whichever workspace shows.
                    workspace: if self.on_all_workspaces(*id) {
                        self.model.active_workspace()
                    } else {
                        entry.workspace
                    },
                    geometry: window.geometry,
                    origin: if self.mode == SessionMode::Scroll
                        && matches!(
                            self.window_layout(self.strip_anchor(*id)),
                            Some(WindowLayout::Strip | WindowLayout::StripFullscreen)
                        ) {
                        self.strip_owner_rect(*id).unwrap_or_default().loc
                    } else {
                        Point::default()
                    },
                    drawn,
                    shown,
                    depth: depths.iter().position(|other| other == id)?,
                })
            })
            .collect()
    }

    /// Every managed window's id, in no particular order.
    pub fn window_ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.windows.keys().copied()
    }

    /// Which of the manager's per-window structures still name window
    /// `id`. Empty once a closed window is fully forgotten (#1088);
    /// effect state the runtime steps every frame (map/close effects,
    /// modal dimming) counts too.
    pub fn window_references(&self, id: u64) -> Vec<&'static str> {
        let mut held = Vec::new();
        let mut check = |name, holds: bool| {
            if holds {
                held.push(name);
            }
        };
        check("model", self.model.window(id).is_some());
        check("windows", self.windows.contains_key(&id));
        check(
            "surface_index",
            self.surface_index.values().any(|v| *v == id),
        );
        #[cfg(feature = "xwayland")]
        check("x11_index", self.x11.has_id(id));
        #[cfg(feature = "xwayland")]
        check("x11_iconic", self.x11.has_iconic(id));
        #[cfg(feature = "xwayland")]
        check("x11_identity", self.x11.has_identity(id));
        check("stacking", self.stacking.contains(&id));
        check("focus_history", self.focus_history.contains(&id));
        check("strip_preview", self.strip_preview.contains(&id));
        check("denied_focus", self.denied_focus.contains(&id));
        check(
            "focus_awaits_surface",
            self.focus_awaits_surface == Some(id),
        );
        check("x11_input_focus", self.x11_input_focus == Some(id));
        check("pre_overview_focus", self.pre_overview_focus == Some(id));
        check("overview_activated", self.overview_activated == Some(id));
        check("activated", self.activated == Some(id));
        check("pointer_window", self.pointer_window == Some(Some(id)));
        check(
            "pointer_rest",
            self.pointer_rest.is_some_and(|r| r.window == Some(id)),
        );
        check("auto_raise", self.auto_raise.is_some_and(|(w, _)| w == id));
        check("grab_raise", self.grab_raise.is_some_and(|g| g.id == id));
        check(
            "column_animations",
            self.column_animations.contains_key(&id),
        );
        check("mosaic_springs", self.mosaic_springs_name(id));
        check("strip_hints", self.strip_hints.contains_key(&id));
        check(
            "strip_resize_heights",
            self.strip_resize_heights.iter().any(|(w, _)| *w == id),
        );
        check("icon_geometries", self.icon_geometries.contains_key(&id));
        check(
            "menu_requests",
            self.menu_requests.iter().any(|(w, _, _)| *w == id),
        );
        check("size_changes", self.size_changes.holds(id));
        check("window_lifecycle", self.window_lifecycle.holds(id));
        check("modal_dim", self.modal_dim.holds(id));
        check("alive", self.alive_holds(id));
        held
    }

    /// The Wayland surface of window `id`, if it has one.
    pub fn surface_of(&self, id: u64) -> Option<WlSurface> {
        self.windows
            .get(&id)
            .and_then(|w| w.surface.wl_surface())
            .map(|s| s.into_owned())
    }

    /// GNOME considers an application standalone if one of its windows has
    /// no live transient parent. Read actual role/X11 metadata, not app-id text.
    pub fn is_standalone(&self, id: u64) -> bool {
        if self
            .windows
            .get(&id)
            .and_then(|w| w.x11_parent)
            .is_some_and(|parent| self.windows.contains_key(&parent))
        {
            return false;
        }
        self.windows
            .get(&id)
            .is_some_and(|window| match window.surface.underlying_surface() {
                WindowSurface::Wayland(toplevel) => {
                    !read_parent(toplevel).is_some_and(|parent| parent.is_alive())
                }
                #[cfg(feature = "xwayland")]
                WindowSurface::X11(surface) => !surface
                    .is_transient_for()
                    .is_some_and(|parent| self.x11.contains(parent)),
            })
    }

    /// GNOME assigns a transient window to its ultimate mapped parent app,
    /// including imported cross-client parents. Cycles fall back to the
    /// original window; never recurse through untrusted role metadata.
    pub fn application_window(&self, id: u64) -> Option<u64> {
        let mut current = id;
        let mut seen = std::collections::HashSet::new();
        loop {
            if !seen.insert(current) {
                return self.windows.contains_key(&id).then_some(id);
            }
            self.windows.get(&current)?;
            let parent = self.transient_parent(current);
            match parent {
                Some(parent) => current = parent,
                None => return Some(current),
            }
        }
    }

    /// Whether scroll mode keeps `id` out of the strip: it has a parent
    /// shown on its workspace. A parent cycle counts as no parent.
    fn scroll_attached(&self, id: u64) -> bool {
        if self.mode != SessionMode::Scroll {
            return false;
        }
        let Some(root) = self.application_window(id).filter(|root| *root != id) else {
            return false;
        };
        let workspace = |id| self.model.window(id).map(|entry| entry.workspace);
        self.on_all_workspaces(id) || workspace(id) == workspace(root)
    }

    /// Whether scroll mode shows `id` as a column of the strip: any
    /// window but a launcher, a dialog on its parent and one the user or a
    /// window rule floated.
    fn takes_column(&self, id: u64) -> bool {
        self.mode == SessionMode::Scroll
            && self.windows.get(&id).is_some_and(|w| !w.strip_floating)
            && !self.is_launcher(id)
            && !self.is_scratch_overlay(id)
            && !self.scroll_attached(id)
    }

    /// Whether `id` was floated above the strip (#1668); `None` for a
    /// window that has no choice: outside scroll mode, a dialog on its
    /// parent, a launcher. Scratch overlays always float above the strip.
    pub fn strip_floated(&self, id: u64) -> Option<bool> {
        let window = self.windows.get(&id)?;
        if self.mode != SessionMode::Scroll || self.is_launcher(id) || self.scroll_attached(id) {
            return None;
        }
        Some(self.is_scratch_overlay(id) || window.strip_floating)
    }

    /// Whether scroll mode's own rules hold for moving, resizing and
    /// placing `id`, instead of GNOME's: any window that was not floated.
    fn strip_rules(&self, id: u64) -> bool {
        self.mode == SessionMode::Scroll && self.strip_floated(id) != Some(true)
    }

    /// The floating layer's windows and their dialogs, for the shell's
    /// switcher (`floating_windows`). Scratch overlays are not listed.
    pub fn floating_windows(&self) -> FloatingWindows {
        let mut windows: Vec<u64> = self
            .windows
            .keys()
            .copied()
            .filter(|id| {
                !self.is_scratch_overlay(self.strip_anchor(*id)) && self.floats_over_strip(*id)
            })
            .collect();
        windows.sort_unstable();
        windows.truncate(MAX_FLOATING_WINDOWS);
        FloatingWindows { windows }
    }

    /// Whether `id` is in scroll mode's floating layer, itself or as the
    /// dialog of a window there. GNOME's window management applies to it.
    pub fn floats_over_strip(&self, id: u64) -> bool {
        self.strip_floated(self.strip_anchor(id)) == Some(true)
    }

    /// The strip window that stands for `id`: its anchor, or for a window
    /// of the floating layer the one focused last in the strip.
    fn strip_home(&self, id: u64) -> Option<u64> {
        if self.floats_over_strip(id) {
            self.last_strip_window(&self.strip_key_on(id, self.model.active_workspace()))
        } else {
            Some(self.strip_anchor(id))
        }
    }

    /// The window of `workspace`'s strip focused last, itself or through
    /// a dialog, else its last one.
    fn last_strip_window(&self, key: &StripKey) -> Option<u64> {
        let columns = self.strip_columns_on(key);
        self.strip_recent()
            .map(|id| self.strip_anchor(id))
            .find(|id| Self::strip_locate(&columns, *id).is_some())
            .or_else(|| columns.last()?.1.last().copied())
    }

    /// niri's `toggle-window-floating`: move `id` from the strip to the
    /// floating layer, where it takes its floating rectangle back, or
    /// into the strip right of the column focused last. False for a window
    /// that has no choice ([`Self::strip_floated`]).
    pub fn toggle_strip_float(&mut self, state: &mut State, id: u64) -> bool {
        let Some(floated) = self.strip_floated(id) else {
            return false;
        };
        self.cancel_strip_pointer(state);
        if self.grab_window() == Some(id) {
            self.grab = None;
            self.touch_grab = None;
            self.grab_raise = None;
            self.move_edges = None;
            self.move_snapping = false;
        }
        let Some(workspace) = self.model.window(id).map(|entry| entry.workspace) else {
            return false;
        };
        let key = self.strip_key_on(id, workspace);
        let home = self.last_strip_window(&key).filter(|_| floated);
        if floated {
            self.set_strip_floating(id, false);
            let mut columns = self.strip_columns_on(&key);
            if let (Some((own, _)), Some(home)) = (Self::strip_locate(&columns, id), home) {
                let column = columns.remove(own);
                let slot = Self::strip_locate(&columns, home).map_or(own, |(at, _)| at + 1);
                columns.insert(slot, column);
                self.write_strip_columns(&key, columns);
            }
            self.apply_layout(state, id, WindowLayout::Strip);
        } else {
            self.lift_from_strip(id);
        }
        self.finish_layer_change(state, id);
        true
    }

    fn set_strip_floating(&mut self, id: u64, floating: bool) {
        // Back from the floating layer, it joins the strip of the output it
        // was floating on.
        let output = self.strip_owner(id).to_owned();
        let home = self.strip_home_on(self.preferred_output(id), &output);
        if let Some(window) = self.windows.get_mut(&id) {
            if !floating {
                window.strip_output = output;
                window.preferred_output = home;
            }
            window.strip_floating = floating;
            // A window that newly floats, or is tiled, is in sight.
            window.float_hidden = false;
        }
    }

    /// Take column window `id` into the floating layer, at its floating
    /// rectangle. The caller lays the strip out again.
    fn lift_from_strip(&mut self, id: u64) {
        self.set_strip_floating(id, true);
        self.taken.retain(|other| *other != id);
        self.column_animations.remove(&id);
        // A column of its own again, should it come back.
        self.detach_strip_column(id);
        self.restore_window(id);
        self.raise_family(id);
    }

    /// Settle the strip after window `id` changed between it and the
    /// floating layer.
    fn finish_layer_change(&mut self, state: &mut State, id: u64) {
        // The user's choice, by key, menu or drag: no window rule undoes it.
        if let Some(opening) = self.opening.get_mut(&id) {
            opening.asked_float = true;
        }
        self.pointer_scene_dirty.set(true);
        self.follow_focus(state);
        self.relayout_strip(state);
        // Greppable end-to-end signal for the CI proof.
        eprintln!(
            "tuna-compositor: window {id} now in the {}",
            if self.strip_floated(id) == Some(true) {
                "floating layer"
            } else {
                "strip"
            }
        );
    }

    /// niri's right click or second-finger tap during an interactive move:
    /// toggle whether the window held with the left button (with `touch`,
    /// by a finger) drops into the strip or into the floating layer (#1668,
    /// #1672). The move goes on either way. False when no such move of a
    /// window with that choice ([`Self::strip_floated`]) is held.
    fn toggle_move_target(&mut self, state: &mut State, touch: bool) -> bool {
        const LEFT: u32 = crate::focus_policy::BUTTON_LEFT;
        if self.touch_grab.is_some() != touch {
            return false;
        }
        match self.grab {
            Some(PointerGrab::StripMove { owner, .. })
                if owner.button == LEFT
                    && self.strip_floated(owner.id).is_some()
                    && self.strip_pointer_valid(state, owner) =>
            {
                if let Some(PointerGrab::StripMove { to_floating, .. }) = self.grab.as_mut() {
                    *to_floating = !*to_floating;
                }
            }
            Some(PointerGrab::Move {
                id,
                button,
                layout_start,
                floating_start,
                pointer_start,
                loc_start,
                keyboard: false,
                ..
            }) if (touch || button == Some(LEFT)) && self.strip_floated(id) == Some(true) => {
                let Some((workspace, size)) = self
                    .model
                    .window(id)
                    .map(|entry| entry.workspace)
                    .zip(self.windows.get(&id).map(|window| window.geometry.size))
                else {
                    return false;
                };
                let Some(window) = self.windows.get_mut(&id) else {
                    return false;
                };
                let held = std::mem::replace(&mut window.geometry.loc, floating_start.loc);
                let owner = StripPointer {
                    id,
                    button: LEFT,
                    workspace,
                    work: self.strip_owner_work_area(state, id),
                    offset: self.strip_offset_of(&self.strip_key_of(id)),
                };
                if !self.strip_pointer_valid(state, owner) {
                    // Nowhere to drop it in this strip: the click does
                    // nothing, but stays the move's.
                    if let Some(window) = self.windows.get_mut(&id) {
                        window.geometry.loc = held;
                    }
                    return true;
                }
                // From here on the window keeps its place from before the
                // move and is only drawn at the pointer, like a column.
                self.grab = None;
                self.move_edges = None;
                self.move_snapping = false;
                self.center_scroll_dialogs(state);
                self.grab = Some(PointerGrab::StripMove {
                    owner,
                    pointer_start,
                    geometry_start: Rectangle::new(loc_start, size),
                    slot: StripSlot::Left,
                    to_floating: false,
                    layout_start,
                });
            }
            _ => return false,
        }
        self.relayout_strip(state);
        self.observe_strip_edge();
        self.pointer_scene_dirty.set(true);
        true
    }

    /// Drop a strip move's window in the floating layer, where GNOME's
    /// edge tiling applies.
    fn commit_float_move(&mut self, state: &mut State, id: u64, drop: FloatDrop) {
        if self.strip_floated(id) == Some(false) {
            self.lift_from_strip(id);
        }
        if let Some(window) = self.windows.get_mut(&id) {
            window.geometry = drop.at(window.geometry.size);
            window.float_drop = window.unplaced.then_some(drop);
        }
        self.note_preferred_output(state, id);
        match self.move_snap_target(state, drop.point) {
            Some(Snap::Maximize) => {
                self.set_maximized(state, id, true);
            }
            Some(Snap::Tile(side)) => {
                self.set_tiled(state, id, side);
            }
            None => {}
        }
        self.finish_layer_change(state, id);
    }

    /// PaperWM's scratch layer on the floating layer (#2012): hide and
    /// recall the floating windows of the active workspace. False outside
    /// scroll mode, in the overview and with no floating window there.
    pub fn floating_layer(
        &mut self,
        state: &mut State,
        toggle: tuna_shell_control::features::floating_layer::FloatingLayer,
    ) -> bool {
        use tuna_shell_control::features::floating_layer::FloatingLayer;
        if self.mode != SessionMode::Scroll || self.overview_open {
            return false;
        }
        // Most recently focused first. A dialog counts for its parent's
        // window; scratch overlays always stay in sight.
        let mut seen = HashSet::new();
        let floating: Vec<u64> = self
            .focus_history
            .iter()
            .chain(self.stacking.iter().rev())
            .map(|id| self.strip_anchor(*id))
            .filter(|id| {
                seen.insert(*id)
                    && self.strip_floated(*id) == Some(true)
                    && !self.is_scratch_overlay(*id)
                    && self.on_active_workspace(*id)
                    && !self.is_minimized(*id)
            })
            .collect();
        let Some(&recent) = floating.first() else {
            return false;
        };
        // The one of its family used last takes the focus back.
        let unminimized = self.hidden_by_minimize();
        let last = self
            .focus_history
            .iter()
            .copied()
            .find(|id| !unminimized.contains(id) && self.strip_anchor(*id) == recent)
            .unwrap_or(recent);
        let hidden = self.hidden_windows();
        let focused = self.model.focused();
        let hide = match toggle {
            FloatingLayer::ToggleLayer => floating.iter().any(|id| !hidden.contains(id)),
            FloatingLayer::ToggleRecent => {
                focused.is_some_and(|id| floating.contains(&self.strip_anchor(id)))
            }
        };
        let targets = match (toggle, focused) {
            (FloatingLayer::ToggleLayer, _) => floating,
            (FloatingLayer::ToggleRecent, Some(id)) if hide => vec![self.strip_anchor(id)],
            (FloatingLayer::ToggleRecent, _) => vec![recent],
        };
        // The strip that takes the focus over, read while its window has it.
        let strip = focused.map_or_else(
            || self.active_strip_key(),
            |id| self.strip_key_on(id, self.model.active_workspace()),
        );
        for id in &targets {
            if let Some(window) = self.windows.get_mut(id) {
                window.float_hidden = hide;
            }
        }
        self.pointer_scene_dirty.set(true);
        if hide {
            let hidden = self.hidden_windows();
            self.cancel_strip_pointer(state);
            if self.grab_window().is_some_and(|id| hidden.contains(&id)) {
                self.grab = None;
                self.touch_grab = None;
                self.grab_raise = None;
                self.move_edges = None;
                self.move_snapping = false;
            }
            if focused.is_some_and(|id| hidden.contains(&id)) {
                let next = self.strip_last_focused(&strip);
                self.apply_focus(state, next);
            }
        } else if toggle == FloatingLayer::ToggleRecent {
            self.raise_family(recent);
            self.focus(state, Some(last));
        } else if focused.is_none() {
            self.apply_focus_raise(state, Some(last), false);
        }
        // Greppable end-to-end signal for the CI proof.
        eprintln!(
            "tuna-compositor: floating windows {targets:?} {}",
            if hide { "hidden" } else { "shown" }
        );
        true
    }

    /// niri's `switch-focus-between-floating-and-tiling`: focus the window
    /// focused last in the other layer. False when that has none.
    fn switch_strip_layer(&mut self, state: &mut State) -> bool {
        let floating = self
            .strip_focused()
            .is_some_and(|id| self.floats_over_strip(id));
        // In scroll mode, on the focused output only.
        let output = self.active_strip_output();
        let hidden = self.hidden_windows();
        let target = self
            .focus_history
            .iter()
            .chain(self.stacking.iter().rev())
            .copied()
            .find(|id| {
                self.on_active_workspace(*id)
                    && !hidden.contains(id)
                    && !self.is_launcher(*id)
                    && self.floats_over_strip(*id) != floating
                    && self.strip_owner(*id) == output
            });
        if target.is_some() {
            self.apply_focus(state, target);
        }
        target.is_some()
    }

    /// Raise `id` with its dialogs among the windows floating above the
    /// strip, whose column order the stacking keeps. False when nothing
    /// was floated or `id` is a column.
    fn raise_over_strip(&mut self, id: u64) -> bool {
        if self.mode != SessionMode::Scroll || !self.windows.values().any(|w| w.strip_floating) {
            return false;
        }
        let over = |id: &u64| self.scroll_dialogs.contains(id) || self.floats_over_strip(*id);
        if !over(&id) {
            return false;
        }
        let (mut layer, mut stacking): (Vec<u64>, Vec<u64>) =
            self.stacking.iter().copied().partition(over);
        let mut parents = self.transient_parents();
        parents.retain(|_, parent| layer.contains(parent));
        crate::transient_family::raise_family(&mut layer, id, &parents);
        let above = self
            .windows
            .iter()
            .filter_map(|(id, w)| w.above.then_some(*id))
            .collect();
        let above = crate::transient_family::inherit_flags(&parents, &above, layer.iter().copied());
        layer.sort_by_key(|id| above.contains(id));
        stacking.append(&mut layer);
        self.stacking = stacking;
        self.pointer_scene_dirty.set(true);
        true
    }

    /// The window strip commands act on for `id`: a floating dialog
    /// stands for the column of the window it belongs to.
    fn strip_anchor(&self, id: u64) -> u64 {
        if self.scroll_attached(id) {
            self.application_window(id).unwrap_or(id)
        } else {
            id
        }
    }

    /// Follow parent changes in scroll mode: a window that gained a
    /// parent leaves the strip, one that lost it joins as a column.
    fn sync_scroll_dialogs(&mut self, state: &mut State) {
        if self.mode != SessionMode::Scroll {
            return;
        }
        let now: HashSet<u64> = self
            .windows
            .keys()
            .copied()
            .filter(|id| self.scroll_attached(*id))
            .collect();
        if now == self.scroll_dialogs {
            self.center_scroll_dialogs(state);
            return;
        }
        self.cancel_strip_pointer(state);
        let old = std::mem::replace(&mut self.scroll_dialogs, now);
        let joined: Vec<u64> = self.scroll_dialogs.difference(&old).copied().collect();
        for id in joined {
            // Over a floating parent, not in its own old place in the strip.
            if let Some(parent) = self.transient_parent(id) {
                if self.floats_over_strip(id) {
                    self.place_above(parent, id);
                }
            }
            let focused = self.model.focused() == Some(id);
            let Some(window) = self.windows.get_mut(&id) else {
                continue;
            };
            if window.layout != WindowLayout::Strip {
                continue;
            }
            window.set_layout(WindowLayout::Floating);
            if let Some(restore) = window.restore {
                window.geometry.size = restore.size;
            }
            // Never sized by its client: let it choose, as at map.
            let uncommitted = window
                .surface
                .wl_surface()
                .is_some_and(|surface| committed_size(&surface).is_none());
            if uncommitted {
                window.unplaced = true;
                window.restore = None;
            }
            self.configure(id, focused);
        }
        for id in old.difference(&self.scroll_dialogs.clone()) {
            if self.takes_column(*id) {
                self.apply_layout(state, *id, WindowLayout::Strip);
            }
        }
        self.follow_focus(state);
        self.relayout_strip(state);
    }

    /// Center `id` on its parent, below the top of `work`. A dialog
    /// wider than its column stays on screen while the parent is, and
    /// leaves with it, edge to edge, as the strip scrolls it away.
    fn center_on_parent(&mut self, id: u64, work: Rectangle<i32, Logical>) {
        let Some(parent) = self.transient_parent(id).and_then(|p| self.geometry(p)) else {
            return;
        };
        if let Some(window) = self.windows.get_mut(&id) {
            let size = window.geometry.size;
            let right = (work.loc.x + work.size.w).max(parent.loc.x + parent.size.w);
            let x = (parent.loc.x + (parent.size.w - size.w) / 2)
                .min(right - size.w)
                .max(work.loc.x.min(parent.loc.x));
            let y = (parent.loc.y + (parent.size.h - size.h) / 2).max(work.loc.y);
            window.geometry.loc = (x, y).into();
        }
    }

    /// The floating dialogs of scroll mode, parents before children.
    fn scroll_dialogs_by_depth(&self) -> Vec<u64> {
        let parents = self.transient_parents();
        let mut ids: Vec<u64> = self.scroll_dialogs.iter().copied().collect();
        ids.sort_unstable_by_key(|id| {
            (crate::transient_family::ancestors(*id, &parents).len(), *id)
        });
        ids
    }

    /// Keep each floating dialog centered on its parent's column. Those
    /// of a dragged window keep their place relative to it instead.
    fn center_scroll_dialogs(&mut self, state: &State) {
        if self.scroll_dialogs.is_empty() {
            return;
        }
        let dragged = self.grab.and_then(Self::strip_grab_owner);
        for id in self.scroll_dialogs_by_depth() {
            // A dialog stands where its column does: a column of its own,
            // should it lose its parent, stays there.
            let output = self.strip_owner(id).to_owned();
            let parents = self.windows.get(&self.strip_anchor(id));
            let home = parents.and_then(|window| window.preferred_output.as_deref());
            let home = self.strip_home_on(home, &output);
            if let Some(window) = self.windows.get_mut(&id) {
                window.strip_output = output;
                window.preferred_output = home;
            }
            if dragged.is_some_and(|owner| self.strip_anchor(id) == owner.id) {
                continue;
            }
            if self
                .windows
                .get(&id)
                .is_some_and(|w| w.layout == WindowLayout::Floating)
            {
                self.center_on_parent(id, self.strip_owner_work_area(state, id));
            }
        }
    }

    /// Shared parent lookup for placement, modality and app association.
    /// External relationships retain model IDs rather than reusable XIDs.
    pub fn transient_parent(&self, id: u64) -> Option<u64> {
        let window = self.windows.get(&id)?;
        if let Some(parent) = window.x11_parent.filter(|p| self.windows.contains_key(p)) {
            return Some(parent);
        }
        match window.surface.underlying_surface() {
            WindowSurface::Wayland(toplevel) => read_parent(toplevel)
                .filter(|p| p.is_alive())
                .and_then(|p| self.surface_index.get(&p).copied()),
            #[cfg(feature = "xwayland")]
            WindowSurface::X11(surface) => surface
                .is_transient_for()
                .and_then(|xid| self.x11.id_of(xid)),
        }
    }

    fn transient_parents(&self) -> HashMap<u64, u64> {
        self.windows
            .keys()
            .filter_map(|id| self.transient_parent(*id).map(|p| (*id, p)))
            .collect()
    }

    /// Logical hiding follows every transient ancestor, while own minimize
    /// flags remain independent for restore and lifecycle transitions.
    pub fn hidden_by_minimize(&self) -> HashSet<u64> {
        self.with_dialogs(|_, window| window.minimized)
    }

    /// The windows out of sight on their workspace: minimized or hidden
    /// with the floating layer, each with its dialogs.
    pub fn hidden_windows(&self) -> HashSet<u64> {
        let mut hidden = self
            .with_dialogs(|id, window| window.float_hidden && self.strip_floated(id) == Some(true));
        // A scratch overlay stays in sight, whatever its parent does.
        hidden.retain(|id| !self.is_scratch_overlay(*id));
        hidden.extend(self.hidden_by_minimize());
        hidden
    }

    /// The windows `flag` holds for, and their dialogs.
    fn with_dialogs(&self, flag: impl Fn(u64, &ManagedWindow) -> bool) -> HashSet<u64> {
        let flags = self
            .windows
            .iter()
            .filter_map(|(id, w)| flag(*id, w).then_some(*id))
            .collect();
        crate::transient_family::inherit_flags(
            &self.transient_parents(),
            &flags,
            self.windows.keys().copied(),
        )
    }

    fn activation_target(&mut self, requested: u64) -> u64 {
        let parents = self.transient_parents();
        for id in crate::transient_family::ancestors(requested, &parents) {
            if let Some(window) = self.windows.get_mut(&id) {
                window.minimized = false;
                window.float_hidden = false;
            }
        }
        let target = self.modal_target(requested);
        for id in crate::transient_family::ancestors(target, &parents) {
            if let Some(window) = self.windows.get_mut(&id) {
                window.minimized = false;
                window.float_hidden = false;
            }
        }
        self.sync_x11_iconic();
        target
    }

    fn raise_family(&mut self, id: u64) {
        if self.raise_over_strip(id) {
            return;
        }
        let parents = self.transient_parents();
        crate::transient_family::raise_family(&mut self.stacking, id, &parents);
        self.keep_above_on_top();
    }

    #[cfg(feature = "xwayland")]
    fn reconcile_x11_parents(&mut self, state: &mut State) {
        let requests = std::mem::take(&mut state.protocols.x11_interop.requests);
        for (surface, parent) in requests {
            if state.protocols.shortcut_locked || !surface.is_alive() {
                continue;
            }
            let Some(child) = self.surface_index.get(&surface).copied() else {
                continue;
            };
            if child == parent || !self.is_x11(parent) {
                continue;
            }
            let parent_live = self
                .windows
                .get(&parent)
                .is_some_and(|window| window.surface.alive());
            if !parent_live {
                continue;
            }
            if let Some(window) = self.windows.get_mut(&child) {
                window.x11_parent = Some(parent);
            }
            self.place_above(parent, child);
            if let Some(geometry) = self.geometry(child) {
                state.window_origins.insert(surface.clone(), geometry.loc);
                state.refresh_initial_surface_scale(&surface);
            }
            if let Some(workspace) = self.model.window(parent).map(|w| w.workspace) {
                self.move_to_workspace(state, child, workspace);
            }
            if self.model.focused() == Some(parent) {
                self.apply_focus(state, Some(parent));
            }
        }
        // Publish the original X11 objects, including managed parents whose
        // Wayland buffer has not yet associated. The request path checks life
        // and captures the model generation before deferred scene mutation.
        state.protocols.x11_interop.parents = self
            .x11
            .iter()
            .filter_map(|(xid, id)| {
                let window = self.windows.get(&id)?;
                match window.surface.underlying_surface() {
                    WindowSurface::X11(surface)
                        if surface.alive() && !surface.is_override_redirect() =>
                    {
                        Some((xid, (id, surface.clone())))
                    }
                    _ => None,
                }
            })
            .collect();
    }

    /// GNOME's GetWindows picker allows ordinary toplevels and dialogs,
    /// but excludes X11 notification/menu/tooltip/splash/toolbar roles.
    /// Read live XWM metadata so a property change updates the next snapshot.
    pub fn is_introspect_eligible(&self, id: u64) -> bool {
        self.windows
            .get(&id)
            .is_some_and(|window| match window.surface.underlying_surface() {
                WindowSurface::Wayland(toplevel) => toplevel.wl_surface().is_alive(),
                #[cfg(feature = "xwayland")]
                WindowSurface::X11(surface) => {
                    !surface.is_override_redirect() && introspect_x11_type(surface.window_type())
                }
            })
    }

    /// Actual X11 resource identity for diagnostic journeys, never authority.
    pub fn x11_window_id(&self, id: u64) -> Option<u32> {
        #[cfg(feature = "xwayland")]
        if let Some(window) = self.windows.get(&id) {
            if let WindowSurface::X11(surface) = window.surface.underlying_surface() {
                return Some(surface.window_id());
            }
        }
        let _ = id;
        None
    }

    /// The frame of an X11 window for diagnostic journeys, never
    /// authority: whether a frames-client frame holds it, its visible
    /// borders (left, right, top, bottom: the client's
    /// `_NET_FRAME_EXTENTS`), and the rectangle of the X11 window that
    /// carries its surface, larger than the window by the invisible
    /// borders (shadow and resize handles).
    pub fn x11_frame_state(&self, id: u64) -> Option<(bool, [i32; 4], [i32; 4])> {
        #[cfg(feature = "xwayland")]
        if let Some(window) = self.windows.get(&id) {
            if let WindowSurface::X11(surface) = window.surface.underlying_surface() {
                let frame = X11Frame::of(surface);
                let visible = frame.extents.visible;
                let buffer = surface.geometry();
                return Some((
                    frame.framed,
                    [visible.left, visible.right, visible.top, visible.bottom],
                    [buffer.loc.x, buffer.loc.y, buffer.size.w, buffer.size.h],
                ));
            }
        }
        let _ = id;
        None
    }

    /// Where window `id`'s surface is drawn and takes input, for diagnostic
    /// journeys, never authority: the rectangle of its buffer (the
    /// window's rectangle grown by its client-side shadow) and the
    /// bounding box of what its input region adds, both in global logical
    /// coordinates. No input rectangle when the surface set no region (it
    /// takes input all over); nothing before the first buffer, or while
    /// an X11 window has no surface (between the frame it lost or gained
    /// and the X11 window that carries its surface next).
    pub fn surface_input_state(&self, id: u64) -> Option<([i32; 4], Option<[i32; 4]>)> {
        use smithay::wayland::compositor::{RectangleKind, SurfaceAttributes};
        let surface = self.surface_of(id)?;
        let placement = self.drawn_placement(id, &surface)?;
        let size = buffer_size(&surface)?;
        let input = with_states(&surface, |states| {
            states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .input_region
                .as_ref()
                .map(|region| {
                    region
                        .rects
                        .iter()
                        .filter(|(kind, _)| matches!(kind, RectangleKind::Add))
                        .map(|(_, rect)| *rect)
                        .reduce(|all, rect| all.merge(rect))
                        .unwrap_or_default()
                })
        });
        let global = |rect: Rectangle<i32, Logical>| {
            let corner = |at: Point<i32, Logical>| -> Point<i32, Logical> {
                placement.to_global(at.to_f64()).to_i32_round()
            };
            let (from, to) = (corner(rect.loc), corner(rect.loc + rect.size.to_point()));
            [from.x, from.y, to.x - from.x, to.y - from.y]
        };
        Some((global(Rectangle::from_size(size)), input.map(global)))
    }

    /// The sandboxed app X11 window `id` belongs to, for the published
    /// window snapshot only, never authority (see [`x11_identity`]).
    pub(crate) fn x11_sandboxed_app_id(&self, id: u64) -> Option<String> {
        #[cfg(feature = "xwayland")]
        {
            self.x11.sandboxed_app_id(id)
        }
        #[cfg(not(feature = "xwayland"))]
        {
            let _ = id;
            None
        }
    }

    /// The running Xwayland's PID, which is no X11 application's.
    #[cfg(feature = "xwayland")]
    pub(crate) fn set_xwayland_pid(&mut self, pid: Option<u32>) {
        self.x11.set_server_pid(pid);
    }

    /// Whether window `id` is an X11 window (through Xwayland).
    pub fn is_x11(&self, id: u64) -> bool {
        #[cfg(feature = "xwayland")]
        {
            self.windows
                .get(&id)
                .is_some_and(|w| matches!(w.surface.underlying_surface(), WindowSurface::X11(_)))
        }
        #[cfg(not(feature = "xwayland"))]
        {
            let _ = id;
            false
        }
    }

    /// Switch to `workspace` by id, if it exists.
    pub fn switch_to_workspace(&mut self, state: &mut State, workspace: u32) -> bool {
        let list = self.model.workspaces().to_vec();
        let (Some(from), Some(to)) = (
            list.iter()
                .position(|w| *w == self.model.active_workspace()),
            list.iter().position(|w| *w == workspace),
        ) else {
            return false;
        };
        self.switch_relative(state, to as i32 - from as i32)
    }

    /// Windows bottom-to-top with their geometry, for frame production.
    /// Only the active workspace renders; other workspaces keep their
    /// surfaces mapped but hidden.
    pub fn visible_windows(&self) -> Vec<(Window, Rectangle<i32, Logical>)> {
        self.visible_entries()
            .into_iter()
            .map(|(_, window, geometry)| (window, geometry))
            .collect()
    }

    /// [`visible_windows`](Self::visible_windows) where they are drawn
    /// this frame: column widths and positions spring to their targets,
    /// shifted by how far the animated view still trails its target. Every other use (input, configure,
    /// output scale) keeps the target geometry.
    ///
    /// During a workspace switch both workspaces draw, offset along the
    /// strip (see [`crate::workspace_slide`]).
    pub fn render_windows(&self) -> Vec<(Window, Rectangle<i32, Logical>)> {
        self.render_entries()
            .into_iter()
            .map(|(_, window, geometry)| (window, geometry))
            .collect()
    }

    /// [`render_windows`](Self::render_windows) with their ids.
    pub fn render_entries(&self) -> Vec<(u64, Window, Rectangle<i32, Logical>)> {
        if self.workspace_slide.running() {
            return self.sliding_entries();
        }
        let mut visible: HashSet<_> = self.visible_entries().into_iter().map(|e| e.0).collect();
        for id in self.mosaic_hidden_dialogs() {
            visible.remove(&id);
        }
        let active = self.model.active_workspace();
        self.presentation_order()
            .into_iter()
            .filter_map(|id| {
                let w = self.windows.get(&id)?;
                let animating = self.window_lifecycle.is_minimizing(id)
                    && (self.on_all_workspaces(id)
                        || self
                            .model
                            .window(id)
                            .is_some_and(|entry| entry.workspace == active));
                (visible.contains(&id) || animating)
                    .then(|| (id, w.surface.clone(), self.drawn(id, w.geometry)))
            })
            .collect()
    }

    /// GNOME map/destroy effects accept normal windows and dialogs only.
    pub fn lifecycle_kind(&self, id: u64) -> Option<crate::window_lifecycle::Kind> {
        use crate::window_lifecycle::Kind;
        let window = self.windows.get(&id)?;
        match window.surface.underlying_surface() {
            WindowSurface::Wayland(_) => Some(if self.transient_parent(id).is_some() {
                Kind::Dialog
            } else {
                Kind::Normal
            }),
            #[cfg(feature = "xwayland")]
            WindowSurface::X11(surface) => match surface.window_type() {
                None | Some(WmWindowType::Normal) => Some(Kind::Normal),
                Some(WmWindowType::Dialog) => Some(Kind::Dialog),
                _ => None,
            },
        }
    }

    pub fn is_fullscreen(&self, id: u64) -> bool {
        self.windows.get(&id).is_some_and(|w| {
            matches!(
                w.layout,
                WindowLayout::Fullscreen | WindowLayout::StripFullscreen
            )
        })
    }

    /// Whether `surface` is part of a window that is fullscreen on, or
    /// covers, the output called `name` of `outputs`. Hidden windows count:
    /// they are still fullscreen there. So does a scroll-mode column that is
    /// scrolled away: its geometry stays its output's.
    pub fn is_fullscreen_on(
        &self,
        surface: &WlSurface,
        name: &str,
        outputs: &[(String, Rectangle<i32, Logical>)],
    ) -> bool {
        let mut root = surface.clone();
        while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
            root = parent;
        }
        self.windows
            .iter()
            .filter(|(_, window)| window.surface.wl_surface().is_some_and(|s| *s == root))
            .any(|(id, window)| {
                self.output_on(*id, window.geometry, outputs)
                    .is_some_and(|(output, rect)| {
                        output == name
                            && (self.is_fullscreen(*id) || window.geometry.contains_rect(*rect))
                    })
            })
    }

    /// Whether `id` is a scroll-mode column whose client is told it is
    /// fullscreen ([`Self::set_windowed_fullscreen`]).
    pub fn is_windowed_fullscreen(&self, id: u64) -> bool {
        self.windows
            .get(&id)
            .is_some_and(|window| window.windowed_fullscreen)
    }

    /// Shell-published dash icon bounds for `id`.
    pub fn icon_geometry(&self, id: u64) -> Option<Rectangle<i32, Logical>> {
        self.icon_geometries.get(&id).copied()
    }
    /// The client's own minimize target: X11 `_NET_WM_ICON_GEOMETRY`, as
    /// Mutter's `meta_window_get_icon_geometry` reports it (Wayland clients
    /// have no such request).
    pub fn client_icon_geometry(&self, id: u64) -> Option<Rectangle<i32, Logical>> {
        match self.windows.get(&id)?.surface.underlying_surface() {
            #[cfg(feature = "xwayland")]
            WindowSurface::X11(surface) => surface.icon_geometry(),
            _ => None,
        }
    }
    /// Published dash icon bounds as `[window, x, y, w, h]`, by window id.
    pub fn icon_geometries_json(&self) -> serde_json::Value {
        let mut rows: Vec<_> = self
            .icon_geometries
            .iter()
            .map(|(id, r)| {
                [
                    *id as i64,
                    r.loc.x.into(),
                    r.loc.y.into(),
                    r.size.w.into(),
                    r.size.h.into(),
                ]
            })
            .collect();
        rows.sort_unstable();
        serde_json::json!(rows)
    }
    /// Replace trusted shell-published global logical dash icon bounds.
    pub fn set_icon_geometries(&mut self, geometries: Vec<(u64, Rectangle<i32, Logical>)>) {
        self.icon_geometries = geometries
            .into_iter()
            .filter(|(id, r)| self.windows.contains_key(id) && r.size.w > 0 && r.size.h > 0)
            .collect();
    }

    /// Whether Mutter attaches the X11 window `dialog` to its transient
    /// parent `parent`: `meta_window_x11_recalc_window_type` makes a dialog
    /// (an untyped transient is one) with `_NET_WM_STATE_MODAL` a modal
    /// dialog, and `meta_window_should_attach_to_parent` attaches that to a
    /// normal or dialog window.
    #[cfg(feature = "xwayland")]
    fn x11_attaches(&self, dialog: &X11Surface, parent: u64) -> bool {
        // Smithay's name for the _NET_WM_STATE_MODAL state.
        dialog.is_popup()
            && matches!(dialog.window_type(), None | Some(WmWindowType::Dialog))
            && self
                .windows
                .get(&parent)
                .and_then(|window| window.surface.x11_surface())
                .is_none_or(|parent| {
                    matches!(
                        parent.window_type(),
                        None | Some(WmWindowType::Normal | WmWindowType::Dialog)
                    )
                })
    }

    pub fn modal_dim(&self) -> &crate::modal_dim::ModalDim {
        &self.modal_dim
    }
    pub fn step_modal_dim(
        &mut self,
        now: std::time::Duration,
        policy: tuna_shell_control::motion::MotionPolicy,
        animate: bool,
        enabled: bool,
    ) {
        let alive = self.windows.keys().copied().collect();
        // GNOME Shell 51 _checkDimming uses has_attached_dialogs(). Mutter 51
        // has_attached_foreach_func checks attached && !unmanaging, without
        // consulting minimized/visibility. A managed independently minimized
        // modal therefore keeps its parent dimmed until detached or destroyed.
        let parents = self
            .windows
            .iter()
            .filter_map(|(id, w)| match w.surface.underlying_surface() {
                WindowSurface::Wayland(top)
                    if read_modal(top) && committed_size(top.wl_surface()).is_some() =>
                {
                    self.transient_parent(*id)
                }
                #[cfg(feature = "xwayland")]
                WindowSurface::X11(dialog) => self
                    .transient_parent(*id)
                    .filter(|parent| self.x11_attaches(dialog, *parent)),
                _ => None,
            })
            .collect();
        self.modal_dim.set_enabled(enabled);
        self.modal_dim.step(&alive, &parents, now, policy, animate);
    }
    pub fn window_lifecycle(&self) -> &crate::window_lifecycle::Lifecycle {
        &self.window_lifecycle
    }
    pub fn window_lifecycle_mut(&mut self) -> &mut crate::window_lifecycle::Lifecycle {
        &mut self.window_lifecycle
    }

    /// Size-change transitions in flight and queued (#496).
    pub fn size_changes(&self) -> &crate::size_change::SizeChanges<crate::size_change::Snapshot> {
        &self.size_changes
    }

    pub fn size_changes_mut(
        &mut self,
    ) -> &mut crate::size_change::SizeChanges<crate::size_change::Snapshot> {
        &mut self.size_changes
    }

    /// Queue GNOME's size-change transition for a layout change that
    /// moved `id` off `old`: only for a placed, shown, ordinary window
    /// (GNOME animates `NORMAL` windows only) outside the strip.
    fn note_size_change(&mut self, id: u64, old: Rectangle<i32, Logical>) {
        if self.strip_rules(id) || self.transient_parent(id).is_some() {
            return;
        }
        let Some(window) = self.windows.get(&id) else {
            return;
        };
        let shown = self
            .visible_entries()
            .iter()
            .any(|(other, _, _)| *other == id);
        if window.unplaced || !shown || window.geometry == old {
            return;
        }
        let new = window.geometry;
        // Springing in the mosaic, it starts where it is drawn, scaled.
        match self.mosaic_take_spring(id) {
            Some(drawn) => self.size_changes.request_scaled(id, drawn, new),
            None => self.size_changes.request(id, old, new),
        }
    }

    fn sliding_entries(&self) -> Vec<(u64, Window, Rectangle<i32, Logical>)> {
        let mut hidden = self.hidden_windows();
        hidden.extend(self.hidden_by_tabs());
        hidden.extend(self.mosaic_hidden_dialogs());
        self.presentation_order()
            .iter()
            .filter_map(|id| {
                let window = self.windows.get(id).filter(|_| !hidden.contains(id))?;
                let mut geometry = self.drawn(*id, window.geometry);
                if !self.on_all_workspaces(*id) {
                    let workspace = self.model.window(*id)?.workspace;
                    let slide = self.frame_slide_placement(*id, workspace)?;
                    geometry.loc += (slide.dx, slide.dy).into();
                }
                Some((*id, window.surface.clone(), geometry))
            })
            .collect()
    }

    /// Opacity of `window` this frame: below 1 only while a fade-only
    /// workspace switch crossfades.
    pub fn render_alpha(&self, window: &Window) -> f32 {
        if !self.workspace_slide.running() {
            return 1.0;
        }
        self.windows
            .iter()
            .find(|(id, w)| w.surface == *window && !self.on_all_workspaces(**id))
            .and_then(|(id, _)| Some((*id, self.model.window(*id)?.workspace)))
            .and_then(|(id, workspace)| self.frame_slide_placement(id, workspace))
            .map_or(1.0, |placement| placement.alpha)
    }

    /// Workspaces that count as occupied without a window on them.
    fn occupying_workspaces(&mut self, now: std::time::Instant) -> Vec<u32> {
        let mut occupying = self.workspace_tracker.occupying_workspaces(now);
        // Kept named workspaces count as occupied, like a startup lease; a
        // fixed count ignores them.
        if self.session_mode() == SessionMode::Scroll {
            occupying.extend(0..self.kept_workspaces);
        }
        occupying
    }

    /// Reconcile topology once before redraw, after window/client requests.
    /// An interactive drag keeps its destination indices stable until release.
    pub fn reconcile_dynamic_workspaces(
        &mut self,
        overview_dragging: bool,
        animation_now: std::time::Duration,
        output: (i32, i32),
        motion: tuna_shell_control::motion::MotionPolicy,
    ) {
        let now = std::time::Instant::now();
        let keep_alive = self.occupying_workspaces(now);
        let retained = self.workspace_tracker.retained_workspaces(now);
        if self.grab.is_some() || self.toplevel_strip_dragged().is_some() || overview_dragging {
            return;
        }
        let previous_active = self.model.active_workspace();
        if let Some(indices) = self
            .model
            .reconcile_dynamic_workspaces_with_remap(&keep_alive, &retained)
        {
            self.remap_strip_offsets(&indices);
            self.remap_departed_workspace(&indices);
            self.remap_mosaic(&indices);
            self.remap_mosaic_homes(&indices);
            self.workspace_tracker.remap(&indices);
            let active = self.model.active_workspace();
            if active != previous_active {
                let path = self.slide_path(output);
                // This is the same workspace after renumbering, not a user switch.
                self.workspace_slide.observe(
                    active,
                    self.model.workspaces(),
                    path,
                    motion,
                    true,
                    animation_now,
                );
                self.last_active_workspace = Some(active);
            }
        }
    }

    pub fn workspace_lease_deadline(&self) -> Option<std::time::Instant> {
        self.workspace_tracker.next_deadline()
    }

    /// Mutter's suspend state (#503). `shown` lists the windows something
    /// on screen shows this frame (the scene, window clones, casts); the
    /// runtime calls this before a frame is drawn and after. A native
    /// window not shown for Mutter's 3 s is suspended; a shown one
    /// resumes at once, so it is told before the frame that draws it.
    /// Each change is one configure with or without `suspended`; clients
    /// older than xdg-shell v6 are never told.
    pub fn update_suspended(&mut self, shown: &[u64], now: std::time::Instant) {
        let windows = self
            .windows
            .iter()
            .filter(|(_, window)| {
                matches!(
                    window.surface.underlying_surface(),
                    WindowSurface::Wayland(_)
                )
            })
            .map(|(id, _)| (*id, shown.contains(id)));
        for (id, suspended) in self.suspension.update(windows, now) {
            let Some(WindowSurface::Wayland(toplevel)) = self
                .windows
                .get(&id)
                .map(|window| window.surface.underlying_surface())
            else {
                continue;
            };
            if toplevel.version() < XDG_TOPLEVEL_STATE_SUSPENDED_SINCE {
                continue;
            }
            toplevel.with_pending_state(|pending| {
                if suspended {
                    pending.states.set(xdg_toplevel::State::Suspended);
                } else {
                    pending.states.unset(xdg_toplevel::State::Suspended);
                }
            });
            toplevel.send_pending_configure();
        }
    }

    /// When the next hidden window is due to be suspended.
    pub fn suspend_deadline(&self) -> Option<std::time::Instant> {
        self.suspension.deadline()
    }

    /// Whether window `id` is suspended (Mutter's `SUSPENDED`).
    pub fn is_suspended(&self, id: u64) -> bool {
        self.suspension.is_suspended(id)
    }

    /// Every suspended window, in id order.
    pub fn suspended_windows(&self) -> Vec<u64> {
        self.suspension.suspended()
    }

    /// Root surfaces of the suspended windows whose clients were told
    /// (xdg-shell v6 and later). Mutter sends hidden surfaces no frame
    /// callbacks; these get none until they resume.
    pub fn told_suspended_surfaces(&self) -> Vec<WlSurface> {
        self.suspension
            .suspended()
            .into_iter()
            .filter_map(
                |id| match self.windows.get(&id)?.surface.underlying_surface() {
                    WindowSurface::Wayland(toplevel)
                        if toplevel.version() >= XDG_TOPLEVEL_STATE_SUSPENDED_SINCE =>
                    {
                        Some(toplevel.wl_surface().clone())
                    }
                    _ => None,
                },
            )
            .collect()
    }

    /// The workspace switch motion (stepped by the runtime).
    pub fn workspace_slide(&self) -> &crate::workspace_slide::WorkspaceSlide {
        &self.workspace_slide
    }

    /// What a key, wheel or other model switch slides along on a primary
    /// output of that size: scroll mode stacks its workspaces vertically, as
    /// niri does (ADR 0016). A swipe brings its own axis.
    pub fn slide_path(&self, output: (i32, i32)) -> crate::workspace_slide::SlidePath {
        use crate::workspace_slide::{Axis, SlidePath};
        let axis = match self.mode {
            SessionMode::Scroll => Axis::Vertical,
            SessionMode::Gnome => Axis::Horizontal,
        };
        SlidePath { output, axis }
    }

    /// The strip's animation settings in Scroll mode; every other mode
    /// keeps the defaults.
    pub fn mode_animation_settings(&self) -> crate::animation_settings::AnimationSettings {
        if self.mode == SessionMode::Scroll {
            self.animation_settings
        } else {
            crate::animation_settings::AnimationSettings::gnome()
        }
    }

    /// Follow the active workspace once a frame
    /// ([`WorkspaceSlide::observe`](crate::workspace_slide::WorkspaceSlide::observe)).
    pub fn observe_workspace_slide(
        &mut self,
        output: (i32, i32),
        policy: tuna_shell_control::MotionPolicy,
        suspended: bool,
        now: std::time::Duration,
    ) {
        let settings = self.mode_animation_settings();
        let path = self.slide_path(output);
        self.workspace_slide
            .set_switch_animation(settings.workspace_switch, settings.time);
        self.workspace_slide.observe(
            self.model.active_workspace(),
            self.model.workspaces(),
            path,
            policy,
            suspended,
            now,
        );
    }

    pub fn workspace_slide_mut(&mut self) -> &mut crate::workspace_slide::WorkspaceSlide {
        &mut self.workspace_slide
    }

    /// How far the workspace switch shifts `id` this frame (zero when no
    /// switch is drawn or the window is on every workspace).
    pub fn slide_offset(&self, id: u64) -> Point<i32, Logical> {
        if !self.workspace_slide.running() || self.on_all_workspaces(id) {
            return Point::default();
        }
        self.model
            .window(id)
            .and_then(|entry| self.frame_slide_placement(id, entry.workspace))
            .map_or_else(Point::default, |slide| (slide.dx, slide.dy).into())
    }

    /// Where `id` is drawn this frame (see
    /// [`render_windows`](Self::render_windows)).
    pub fn render_geometry(&self, id: u64) -> Option<Rectangle<i32, Logical>> {
        self.geometry(id).map(|geometry| self.drawn(id, geometry))
    }

    /// Where window `id`, at `geometry`, is drawn: on its way to its place
    /// in the mosaic, else [`shifted`](Self::shifted).
    fn drawn(&self, id: u64, geometry: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
        self.mosaic_drawn(id)
            .unwrap_or_else(|| self.shifted(id, geometry))
    }

    /// Where window `id`'s `surface` is drawn with the window at `frame`:
    /// up-left of it by the client-side shadow, both scaled while the
    /// window springs to its place in the mosaic (unless its opening effect
    /// draws it). Drawing, hit-testing and input all go by this.
    pub(crate) fn surface_placement(
        &self,
        id: u64,
        surface: &WlSurface,
        frame: Rectangle<i32, Logical>,
    ) -> SurfacePlacement {
        let shadow = crate::popup::window_geometry_loc(surface).to_f64();
        // An unmapped tree has no committed bounds to scale yet.
        let scale = committed_size(surface)
            .filter(|_| !self.window_lifecycle.arriving(id))
            .and_then(|committed| self.mosaic_scale(id, committed))
            .unwrap_or((1.0, 1.0));
        let origin = frame.loc.to_f64() - Point::from((shadow.x * scale.0, shadow.y * scale.1));
        SurfacePlacement {
            // On whole pixels, as it is drawn.
            origin: origin.to_i32_round::<i32>().to_f64(),
            scale,
        }
    }

    /// Where window `id`'s `surface` takes input: in its slot of Mosaic's
    /// stash, where its spring has it, else at its geometry.
    fn drawn_placement(&self, id: u64, surface: &WlSurface) -> Option<SurfacePlacement> {
        self.mosaic_stash_placement(id, surface).or_else(|| {
            let frame = self.mosaic_drawn(id).or_else(|| self.geometry(id))?;
            Some(self.surface_placement(id, surface, frame))
        })
    }

    /// The popups of window `id`'s `surface`, with the window at `frame`.
    pub(crate) fn window_popups(
        &self,
        id: u64,
        surface: &WlSurface,
        frame: Rectangle<i32, Logical>,
    ) -> Vec<crate::popup::PlacedPopup> {
        let scale = self.surface_placement(id, surface, frame).scale;
        crate::popup::placed_popups_scaled(surface, frame.loc, scale)
    }

    /// `geometry` moved by the strip view's lag when `id` is a strip
    /// column: drawn x = target x + (target offset - drawn offset).
    fn shifted(&self, id: u64, mut geometry: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
        // A floating dialog moves with its parent's drawn column.
        if self.scroll_dialogs.contains(&id)
            && self.window_layout(id) == Some(WindowLayout::Floating)
        {
            let anchor = self.strip_anchor(id);
            if let Some(target) = self.geometry(anchor).filter(|_| anchor != id) {
                let drawn = self.shifted(anchor, target);
                geometry.loc.x = geometry
                    .loc
                    .x
                    .saturating_add(drawn.loc.x.saturating_sub(target.loc.x));
                geometry.loc.y = geometry
                    .loc
                    .y
                    .saturating_add(drawn.loc.y.saturating_sub(target.loc.y));
            }
            return geometry;
        }
        let mut geometry = self.strip_shifted(id, geometry);
        if let Some(PointerGrab::StripMove {
            owner,
            pointer_start,
            geometry_start,
            ..
        }) = self.grab
        {
            if id == owner.id {
                let delta = self.strip_family_translation(owner.id, pointer_start, geometry_start);
                geometry.loc.x = (i64::from(geometry.loc.x) + delta.0) as i32;
                geometry.loc.y = (i64::from(geometry.loc.y) + delta.1) as i32;
            }
        }
        geometry
    }

    fn strip_family_translation(
        &self,
        root: u64,
        pointer_start: Point<f64, Logical>,
        geometry_start: Rectangle<i32, Logical>,
    ) -> (i64, i64) {
        let Some(window) = self.windows.get(&root) else {
            return (0, 0);
        };
        let base = self.strip_shifted(root, window.geometry);
        let point = self.grab_point();
        // f64-to-integer casts saturate, but adding those i32 values did
        // not. Bound deltas before arithmetic and clamp ONE translation
        // against every family member's extents, preserving attachment.
        let delta = |now: f64, start: f64| {
            (now - start)
                .round()
                .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i64
        };
        let requested = (
            i64::from(geometry_start.loc.x) + delta(point.x, pointer_start.x)
                - i64::from(base.loc.x),
            i64::from(geometry_start.loc.y) + delta(point.y, pointer_start.y)
                - i64::from(base.loc.y),
        );
        let mut x = (i64::from(i32::MIN), i64::from(i32::MAX));
        let mut y = x;
        for (id, window) in &self.windows {
            if self.strip_anchor(*id) != root {
                continue;
            }
            let g = self.strip_shifted(*id, window.geometry);
            x.0 = x.0.max(i64::from(i32::MIN) - i64::from(g.loc.x));
            x.1 =
                x.1.min(i64::from(i32::MAX) - i64::from(g.loc.x) - i64::from(g.size.w.max(0)));
            y.0 = y.0.max(i64::from(i32::MIN) - i64::from(g.loc.y));
            y.1 =
                y.1.min(i64::from(i32::MAX) - i64::from(g.loc.y) - i64::from(g.size.h.max(0)));
        }
        if x.0 > x.1 || y.0 > y.1 {
            return (0, 0);
        }
        (requested.0.clamp(x.0, x.1), requested.1.clamp(y.0, y.1))
    }

    /// Where strip coordinate `x` of window `id` is drawn. The layout may
    /// round the view offset another way than drawing does; at rest a
    /// window is drawn exactly where it was laid out.
    fn strip_drawn_x(&self, id: u64, x: i32) -> i32 {
        let view = self.strip_view_of(id);
        let rounding =
            (view.offset.round() as i32).saturating_sub(self.strip_column_layout_offset(id));
        x.saturating_add(rounding)
            .saturating_sub(view.shown.round() as i32)
    }

    fn strip_shifted(
        &self,
        id: u64,
        mut geometry: Rectangle<i32, Logical>,
    ) -> Rectangle<i32, Logical> {
        if self.mode == SessionMode::Scroll
            && self.window_layout(id) == Some(WindowLayout::Strip)
            && self.toplevel_strip_dragged() != Some(id)
        {
            if let Some(animation) = self.column_animations.get(&id) {
                geometry = animation.value();
                geometry.loc.x = self.strip_drawn_x(id, geometry.loc.x);
            } else {
                geometry = self.strip_view_shifted(id, geometry);
            }
        }
        geometry
    }

    /// `geometry` moved by how far the drawn strip view is behind.
    fn strip_view_shifted(
        &self,
        id: u64,
        mut geometry: Rectangle<i32, Logical>,
    ) -> Rectangle<i32, Logical> {
        let view = self.strip_view_of(id);
        geometry.loc.x = geometry
            .loc
            .x
            .saturating_add((view.offset - view.shown).round() as i32);
        geometry
    }

    /// Visible windows bottom-to-top with their ids and target geometry.
    fn visible_entries(&self) -> Vec<(u64, Window, Rectangle<i32, Logical>)> {
        let active = self.model.active_workspace();
        let mut hidden = self.hidden_windows();
        hidden.extend(self.hidden_by_tabs());
        self.presentation_order()
            .into_iter()
            .filter(|id| {
                self.model
                    .window(*id)
                    .is_some_and(|entry| entry.workspace == active)
                    || self.on_all_workspaces(*id)
            })
            .filter_map(|id| {
                self.windows
                    .get(&id)
                    .filter(|_| !hidden.contains(&id))
                    .map(|w| (id, w.surface.clone(), w.geometry))
            })
            .collect()
    }

    /// Whether the pointer is over a visible fullscreen window. Hidden or
    /// minimized windows and fullscreen windows on another output do not
    /// suppress that output's hot corner.
    pub fn fullscreen_at(&self, pos: Point<f64, Logical>) -> bool {
        self.visible_entries().iter().any(|(id, _, geometry)| {
            self.windows.get(id).is_some_and(|window| {
                matches!(
                    window.layout,
                    WindowLayout::Fullscreen | WindowLayout::StripFullscreen
                )
            }) && geometry.to_f64().contains(pos)
                && self.inside_strip_clip(*id, pos)
        })
    }

    /// Names of the outputs a fullscreen window covers, as Mutter marks a
    /// monitor `in-fullscreen` (`check_fullscreen_func`) for GNOME Shell
    /// to hide the top bar there (layout.js `trackFullscreen`, #1894): the
    /// topmost visible window on the output is fullscreen, or is a
    /// transient of a fullscreen window (a dialog over a fullscreen
    /// video keeps the bar hidden). Any other window above it on that
    /// output brings the bar back, as does un-fullscreening, minimizing
    /// or leaving the workspace. A window in the Mosaic stash counts at its
    /// slot, and its hidden dialogs do not count.
    pub fn fullscreen_outputs(&self, outputs: &[(String, Rectangle<i32, Logical>)]) -> Vec<String> {
        let entries = self.presented_entries();
        let mut decided: Vec<&str> = Vec::new();
        let mut fullscreen = Vec::new();
        for (id, _, geometry) in entries.iter().rev() {
            for (name, rect) in outputs {
                if decided.contains(&name.as_str()) {
                    continue;
                }
                let strip = self.strip_clip(*id);
                if strip.is_some() && name != self.strip_owner(*id) {
                    continue;
                }
                let covers = strip
                    .unwrap_or(*rect)
                    .intersection(*geometry)
                    .is_some_and(|overlap| overlap.size.w > 0 && overlap.size.h > 0);
                if !covers {
                    continue;
                }
                decided.push(name);
                if self.fullscreen_or_over_fullscreen(*id) {
                    fullscreen.push(name.clone());
                }
            }
            if decided.len() == outputs.len() {
                break;
            }
        }
        fullscreen
    }

    /// Whether `id` is fullscreen or a transient (at any depth) of a
    /// fullscreen window.
    fn fullscreen_or_over_fullscreen(&self, id: u64) -> bool {
        let mut current = Some(id);
        // Bounded: a parent cycle must not hang the frame.
        for _ in 0..16 {
            let Some(window) = current else {
                return false;
            };
            if self.is_fullscreen(window) {
                return true;
            }
            current = self.transient_parent(window);
        }
        false
    }

    /// Whether a normal window or dialog shown on the active workspace
    /// reaches the top bar placed at `panel` (Blur my Shell's
    /// `has_window_near_panel`, `window_proximity.js`): see
    /// [`reaches_panel`]. Minimized and hidden windows never do.
    pub fn window_near_panel(&self, panel: Rectangle<i32, Logical>) -> bool {
        self.presented_entries().iter().any(|(id, _, frame)| {
            !self.is_launcher(*id)
                && self.lifecycle_kind(*id).is_some()
                && self
                    .shown_in(*id, *frame)
                    .is_some_and(|shown| reaches_panel(panel, shown))
        })
    }

    /// The windows `policy` blurs behind as a whole (Blur my Shell's
    /// applications): each toplevel surface with its window frame's
    /// region, surface-local, so client-side shadows stay unblurred, and
    /// rounded at the corners a floating or strip window's client draws
    /// rounded (#1871; maximized, tiled and fullscreen ones are square,
    /// [`edge_states`]).
    pub fn blurred_windows(
        &self,
        policy: &crate::background_effect::WindowBlurPolicy,
    ) -> Vec<(WlSurface, Vec<Rectangle<i32, Logical>>)> {
        if *policy == crate::background_effect::WindowBlurPolicy::default() {
            return Vec::new();
        }
        self.windows
            .iter()
            .filter_map(|(id, window)| {
                let app = self.model.window(*id).and_then(|e| e.app_id.clone());
                if !policy.blurs(app.as_deref()) {
                    return None;
                }
                let surface = window.surface.wl_surface()?.into_owned();
                let origin = crate::popup::surface_origin(&surface, window.geometry.loc);
                let loc = window.geometry.loc - origin;
                let frame = Rectangle::new(loc, window.geometry.size);
                // Told it is fullscreen, the client draws no corners.
                let radius = rounded_radius(window.layout, window.windowed_fullscreen);
                Some((
                    surface,
                    crate::background_effect::frame_region(frame, radius),
                ))
            })
            .collect()
    }

    /// Which normal windows and dialogs shown on the active workspace
    /// reach the shell's dock at `dock` on the output at `output` (Dash
    /// to Dock's intellihide, `intellihide.js`): frames intersecting the
    /// dock, those of the focused window's app, the maximized or
    /// fullscreen ones, and whether a fullscreen window covers the
    /// output. Minimized and hidden windows never count.
    pub fn dock_overlap(
        &self,
        dock: Rectangle<i32, Logical>,
        output: Rectangle<i32, Logical>,
    ) -> crate::control::DockOverlap {
        let app_of = |id: u64| self.model.window(id).and_then(|entry| entry.app_id.clone());
        let focused = self.model.focused();
        let focused_app = focused.map(|id| (id, app_of(id)));
        let mut overlap = crate::control::DockOverlap::default();
        for (id, _, frame) in self.presented_entries() {
            if self.is_launcher(id) || self.lifecycle_kind(id).is_none() {
                continue;
            }
            let Some(frame) = self.shown_in(id, frame) else {
                continue;
            };
            let layout = self.windows.get(&id).map(|window| window.layout);
            let fullscreen = self.is_fullscreen(id);
            if fullscreen && frame.overlaps(output) {
                overlap.fullscreen = true;
            }
            if !frame.overlaps(dock) {
                continue;
            }
            overlap.any = true;
            if fullscreen || layout == Some(WindowLayout::Maximized) {
                overlap.maximized = true;
            }
            if let Some((focused, app)) = &focused_app {
                let same = *focused == id || (app.is_some() && app_of(id) == *app);
                overlap.focused_app |= same;
            }
        }
        overlap
    }

    /// Wayland surfaces of mapped X11 windows, managed and unmanaged,
    /// for frame production. The state's toplevel list only covers
    /// native windows, and Xwayland paces its content commits on frame
    /// callbacks, so without these an X11 window presents nothing and
    /// renders invisible. (xwayland feature only.)
    #[cfg(feature = "xwayland")]
    pub fn x11_surfaces(&self) -> Vec<WlSurface> {
        self.windows
            .values()
            .filter(|window| matches!(window.surface.underlying_surface(), WindowSurface::X11(_)))
            .filter_map(|window| {
                window
                    .surface
                    .wl_surface()
                    .map(|surface| surface.into_owned())
            })
            .chain(self.x11_unmanaged_surfaces())
            .collect()
    }

    /// Reconcile live surfaces with the model: map new toplevels, drop
    /// dead ones, sync titles, and drain client window-state requests.
    /// Called once per loop tick after client dispatch, and directly
    /// by tests.
    #[cfg(feature = "xwayland")]
    pub(crate) fn x11_icon_identities(&self) -> Vec<(u32, u64)> {
        self.x11.iter().collect()
    }

    pub fn reconcile(&mut self, state: &mut State) {
        self.sync_focused_output(state);
        if self
            .grab
            .and_then(Self::strip_grab_owner)
            .is_some_and(|owner| !self.strip_pointer_valid(state, owner))
        {
            self.cancel_strip_pointer(state);
        }
        if self
            .strip_touch
            .is_some_and(|touch| !self.strip_pointer_valid(state, touch.owner))
        {
            self.drop_strip_touch(state);
        }
        self.reconcile_floating_workareas(state);
        self.refresh_workspace_affinity(state);
        // Popups (#88): drop dead trees, and once the last grabbed popup
        // is gone hand keyboard focus back to the focused window.
        state.popups.cleanup();
        state.strip_popup_parents = self
            .windows
            .iter()
            .filter(|(id, _)| self.on_strip(**id))
            .filter_map(|(_, w)| w.surface.wl_surface().map(|s| s.into_owned()))
            .collect();
        state.window_origins = self
            .visible_windows()
            .into_iter()
            .filter_map(|(w, g)| w.wl_surface().map(|s| (s.into_owned(), g.loc)))
            .collect();
        state.refresh_color_preferences();
        state.refresh_ime_cursor_origins();
        // Never pull focus out from under a live grab.
        let grabbed = state.popup_grab_active();
        let popup_refocus = state.take_popup_refocus() && !grabbed;
        // Unlock already handed the keyboard back without raising
        // (`unlock_input`); only the pointer is re-delivered here.
        let unlock_refocus = std::mem::take(&mut self.unlock_pointer_refocus) && !grabbed;
        if popup_refocus {
            self.restore_keyboard_owner(state);
            state.owe_panel_leave(std::time::Instant::now());
        }
        state.send_panel_leaves(std::time::Instant::now());
        // The grab (or the lock) held pointer focus wherever the pointer
        // went: re-deliver it where the pointer is now, so the surface it
        // left hears the leave (a panel button drops its hover).
        if (popup_refocus || unlock_refocus) && self.pointer.is_some() {
            let pos = self.pointer_pos;
            let time = state.input_time_ms();
            self.pointer_motion(state, pos, time);
        }
        let live: Vec<ToplevelSurface> = state.toplevels();
        let mut seen = Vec::with_capacity(live.len());
        for surface in &live {
            let wl = surface.wl_surface().clone();
            match self.surface_index.get(&wl).copied() {
                Some(id) => {
                    seen.push(id);
                    if let Some(opening) = self.opening.get_mut(&id) {
                        opening.committed = crate::xdg_session::has_committed(&wl);
                    }
                    self.sync_title(state, id, surface);
                }
                None => {
                    let id = self.map(state, surface);
                    seen.push(id);
                }
            }
        }
        // Toplevels attached to a drag since the last tick, now mapped.
        self.reconcile_toplevel_drag(state);
        self.apply_mapped_session_restores(state);
        // After session restores, which win. Before windows close below,
        // which forgets their workspaces until the next compaction, and
        // before any client request: a launch activation must find the
        // window sent away, and a maximize or fullscreen request the layer
        // it is in.
        for id in self.committed_openings() {
            self.settle_rule_placement(state, id);
        }
        self.follow_capture_marks();
        for (surface, id) in &self.surface_index {
            self.model.set_icon(*id, state.window_icons.get(surface));
        }
        // Liveness runs over the unified handles: `Window::alive`
        // delegates per variant, so native and X11 windows drop on
        // the same path.
        let gone: Vec<u64> = self
            .windows
            .iter()
            .filter(|(_, window)| !window.surface.alive())
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            self.unmap(state, id);
        }
        // Discard destruction records for roles that never entered the model.
        state.closed_toplevel_parents.clear();
        #[cfg(feature = "xwayland")]
        self.drain_x11_events(state);
        #[cfg(feature = "xwayland")]
        self.reconcile_x11_parents(state);
        #[cfg(feature = "xwayland")]
        self.sync_x11_positions();
        #[cfg(feature = "xwayland")]
        self.sync_x11_window_geometry();
        // Smithay's Window geometry uses a cached surface-tree bounding box.
        // Refresh it after dispatched commits (including unsynchronized
        // subsurfaces) before render-time width scaling reads the geometry.
        // A newly constructed Window otherwise keeps its zero-size bbox.
        for window in self.windows.values() {
            window.surface.on_commit();
        }
        self.place_committed(state);
        self.adopt_client_sizes();
        self.adopt_strip_widths(state);
        self.reassert_strip_sizes();
        self.refresh_mosaic(state);
        self.sync_scroll_dialogs(state);
        self.refresh_strip_hints(state);
        self.refresh_workspace_affinity(state);
        self.retain_strip_preview(state, Self::on_active_workspace);
        // Super's release went elsewhere (the lock, a blanked screen), or
        // the overview is about to take the keyboard: end the navigation.
        if !self.modifiers.super_held() || self.overview_open || self.mode != SessionMode::Scroll {
            self.commit_strip_preview(state);
        }
        // Focus tracks the active workspace: a model-level switch (e.g.
        // shell FocusWorkspace) that strands focus on a hidden window
        // refocuses the new topmost here, converging seat focus and
        // Activated states on the next tick.
        let active = self.model.active_workspace();
        let hidden = self.hidden_windows();
        let stranded = self.model.focused().is_some_and(|id| {
            hidden.contains(&id)
                || (!self.on_all_workspaces(id)
                    && self
                        .model
                        .window(id)
                        .is_some_and(|entry| entry.workspace != active))
        });
        // Arriving on a workspace with nothing focused focuses its top
        // window, as GNOME does, whichever path switched (keys, shell).
        let arrived = self.last_active_workspace != Some(active) && self.model.focused().is_none();
        self.last_active_workspace = Some(active);
        if stranded || arrived {
            self.focus_topmost(state, active);
        }
        // Client window-state requests drain last so a request that
        // arrived with a surface's first commits (e.g. initial
        // maximized) applies after the surface is mapped.
        self.drain_window_requests(state);
        self.settle_window_rules(state);
        self.drain_pointer_warps(state);
        #[cfg(feature = "xwayland")]
        self.sync_seat_focus(state);
        // Overview focus parks last so newly mapped windows never
        // hold focus past this tick while the overview is open.
        self.reconcile_overview_focus(state);
        self.reconcile_exclusive_layer(state);
        self.reconcile_close_dialog_focus(state);
        self.reconcile_gone_layer(state);
        #[cfg(feature = "xwayland")]
        self.reconcile_x11_grab_lock(state);
        // Transient parents and maps change who minimize hides.
        self.sync_x11_iconic();
        // The shell's ext-foreign-toplevel-list follows the model as it
        // stands after this tick's maps, title changes and unmaps (#1046).
        state.sync_foreign_toplevels(self.model.revision(), self.model.windows());
        let _ = seen;
    }

    /// Park keyboard (and selection) focus on the shell overview while
    /// open; restore the previous window on dismiss. An explicit `focus`
    /// while parked chooses the window restored on close. A vanished
    /// overview surface restores early so keys never route into a dead
    /// surface. While the shell navigates its app grid or window picker
    /// by keyboard, the park moves to that surface and back to search
    /// when it lets go (GNOME's overview focus chain).
    fn reconcile_overview_focus(&mut self, state: &mut State) {
        if self.overview_open {
            match (
                state.overview_keyboard_surface(),
                self.overview_held.clone(),
            ) {
                (Some(target), held) if held.as_ref() != Some(&target) => {
                    if held.is_none() {
                        let pre = self
                            .model
                            .focused()
                            .filter(|id| !self.is_launcher(*id))
                            .or_else(|| self.focus_history.first().copied());
                        self.pre_overview_focus = pre;
                        // Mutter keeps the focus window while the stage
                        // holds the keys: it stays activated.
                        self.overview_activated = self.model.focused();
                    }
                    self.model.set_focused(None);
                    let serial = SERIAL_COUNTER.next_serial();
                    if let Some(keyboard) = self.keyboard.clone() {
                        keyboard.set_focus(state, Some(target.clone()), serial);
                    }
                    state.sync_selection_focus(Some(&target));
                    if *WINDOW_TRACE {
                        eprintln!("tuna-compositor: overview focus parked");
                    }
                    self.overview_held = Some(target);
                }
                (None, Some(_)) => {
                    self.restore_pre_overview_focus(state);
                }
                _ => {}
            }
        } else if self.overview_held.is_some() {
            self.restore_pre_overview_focus(state);
        }
    }

    /// Restore the pre-overview window (or the topmost live one) after
    /// dismiss or surface loss.
    /// wlr-layer-shell keyboard exclusivity: while a top or overlay
    /// surface asking for it is mapped, it holds the keyboard (GNOME's
    /// modal dialogs grab it the same way); on unmap the focused window
    /// gets it back. The overview park takes precedence while open.
    fn reconcile_exclusive_layer(&mut self, state: &mut State) {
        if self.overview_held.is_some() {
            return;
        }
        let wanted = crate::layer::exclusive_keyboard_layer(state);
        if wanted == self.exclusive_held {
            return;
        }
        self.commit_strip_preview(state);
        let serial = SERIAL_COUNTER.next_serial();
        match wanted.clone() {
            Some(surface) => {
                // Its own open menu has the keyboard already (the panel,
                // next in line once a banner under that menu gave way).
                let target = state
                    .popup_grab_surface()
                    .filter(|_| state.popup_grab_root().as_ref() == Some(&surface))
                    .cloned()
                    .unwrap_or(surface);
                if let Some(keyboard) = self.keyboard.clone() {
                    keyboard.set_focus(state, Some(target.clone()), serial);
                }
                state.sync_selection_focus(Some(&target));
            }
            None => {
                // A menu open elsewhere (the date menu, over a notification
                // banner that had the keyboard) keeps it: losing it to the
                // window would close the menu. Its closing hands it over.
                let menu = state
                    .popup_grab_root()
                    .filter(|root| self.exclusive_held.as_ref() != Some(root))
                    .and_then(|_| state.popup_grab_surface().cloned());
                if let Some(menu) = menu {
                    if let Some(keyboard) = self.keyboard.clone() {
                        keyboard.set_focus(state, Some(menu.clone()), serial);
                    }
                    state.sync_selection_focus(Some(&menu));
                } else {
                    // The surface no longer holds the keyboard from the
                    // window that takes it now.
                    self.exclusive_held = None;
                    let focused = self.model.focused();
                    self.apply_focus(state, focused);
                }
            }
        }
        self.exclusive_held = wanted;
    }

    /// An on-demand layer surface gets the keyboard from a press on it
    /// ([`Self::press_focus`]), not by being mapped. Once it is gone the
    /// keyboard goes back to whoever should have it.
    fn reconcile_gone_layer(&mut self, state: &mut State) {
        let gone = self
            .keyboard
            .as_ref()
            .and_then(|keyboard| keyboard.current_focus())
            .is_some_and(|surface| state.dead_layer_surfaces.contains(&surface.id()));
        if gone && !self.session_locked && !state.popup_grab_active() {
            self.restore_keyboard_owner(state);
        }
    }

    fn restore_pre_overview_focus(&mut self, state: &mut State) {
        self.overview_held = None;
        // The park took the keyboard from an exclusive layer surface that
        // held it: `reconcile_exclusive_layer` hands it over again (#2530).
        self.exclusive_held = None;
        let visible: HashSet<_> = self
            .visible_entries()
            .into_iter()
            .map(|(id, _, _)| id)
            .collect();
        let restore = self
            .pre_overview_focus
            .filter(|id| visible.contains(id) && !self.is_launcher(*id))
            .or_else(|| {
                self.stacking
                    .iter()
                    .rev()
                    .copied()
                    .find(|id| visible.contains(id) && !self.is_launcher(*id))
            })
            .or_else(|| {
                self.stacking
                    .iter()
                    .rev()
                    .copied()
                    .find(|id| visible.contains(id))
            });
        // The window focused before, or picked since, is gone: the one
        // that takes over gains focus like any other.
        let replaced = self
            .pre_overview_focus
            .take()
            .is_some_and(|id| Some(id) != restore && !self.is_launcher(id));
        if let Some(old) = self.overview_activated.take() {
            if Some(old) != restore {
                self.deactivate(old);
            }
        }
        if replaced {
            self.apply_focus(state, restore);
            if let Some(id) = restore {
                self.focus_output_of(id);
            }
            self.sync_focused_output(state);
        } else {
            // A pick in the overview moved the focused output already.
            self.keeping_focused_output(state, |manager, state| {
                manager.apply_focus(state, restore);
            });
        }
        if *WINDOW_TRACE {
            eprintln!("tuna-compositor: overview focus restored");
        }
    }

    /// Register one toplevel: model insert with cascaded geometry,
    /// initial configure, and focus. Returns the model id. The
    /// unified handle is constructed once here and stored; ingest
    /// never rebuilds it (a fresh construction mints a new id).
    fn map(&mut self, state: &mut State, surface: &ToplevelSurface) -> u64 {
        let title = read_title(surface).unwrap_or_else(|| "untitled".to_owned());
        let app_id = read_app_id(surface);
        let security_app_id = surface
            .wl_surface()
            .client()
            .and_then(|client| crate::ClientState::security_context_of(&client))
            .and_then(|ctx| ctx.app_id)
            .filter(|id| !id.is_empty());
        let launcher = security_app_id
            .as_deref()
            .is_some_and(|id| self.launcher_app_ids.contains(id));
        let window = Window::new_wayland_window(surface.clone());
        // A launch of this app is over: its window is here (#1193).
        if let Some(app_id) = app_id.as_deref() {
            state.startup.window_mapped([app_id]);
        }
        let id = self.insert_managed_skipped(&title, app_id.as_deref(), launcher);
        self.surface_index.insert(surface.wl_surface().clone(), id);
        let target = if launcher {
            self.pointer_output(state)
        } else {
            state
                .initial_outputs
                .get(surface.wl_surface())
                .and_then(|name| state.outputs.iter().find(|entry| &entry.name == name))
                .or_else(|| state.new_window_output())
                .map(|entry| Rectangle::new(entry.loc.into(), entry.size))
        };
        let geometry = if launcher {
            let work = Self::placement_work_area(state, target);
            if work.size.w > 0 && work.size.h > 0 {
                Self::center_on_work_area((DEFAULT_WIDTH, DEFAULT_HEIGHT).into(), work)
            } else {
                self.cascade_geometry()
            }
        } else {
            self.placement_on(state, None, target, self.center_new_windows)
        };
        // With a real output the client chooses its size first (Mutter's
        // empty initial configure); headless tests keep the cascade.
        let unplaced = Self::work_area(state).size.w > 0;
        let strip_column = self.alloc_strip_column();
        let strip_output =
            self.strip_output_for(state.new_window_output().map(|entry| entry.name.as_str()));
        self.windows.insert(
            id,
            ManagedWindow {
                surface: window,
                geometry,
                layout: WindowLayout::Floating,
                restore: None,
                strip_column,
                strip_output,
                strip_height: TileHeight::AUTO,
                strip_shared: false,
                resize_click: None,
                unplaced,
                client_size: None,
                strip_reasserted: None,
                restore_unplaced: false,
                awaits_own_size: false,
                float_drop: None,
                minimized: false,
                windowed_fullscreen: false,
                strip_floating: false,
                float_hidden: false,
                above: false,
                sticky: false,
                scratch_overlay: false,
                x11_parent: None,
                preferred_output: None,
                unconstrained: None,
                security_app_id,
                open_rule: OpenRule::Pending,
                sent_moves: 0,
            },
        );
        self.opening.insert(
            id,
            Opening {
                committed: crate::xdg_session::has_committed(surface.wl_surface()),
                ..Opening::default()
            },
        );
        self.place_transient(surface, id);
        self.float_by_rule(id);
        // A window its session restores (xdg-session-management): the
        // client hears `restored` before the configure carrying it. It
        // stays where the session had it, not where a rule would open it.
        let restore = state.window_sessions.take_restore(surface.wl_surface());
        if restore.is_some() {
            self.leave_to_its_app(id);
        }
        self.open_on_rule_output(state, id, restore.is_none());
        if let Some(restore) = restore {
            restore.announce();
            self.apply_session_restore(state, id, &restore.state);
        }
        self.finish_map(state, id);
        id
    }

    /// Shared tail of every map path (native and X11): stacking slot,
    /// scroll-mode membership, initial configure, and focus.
    /// Stacking index a new strip window is inserted at under the
    /// open-window-position setting; `None` appends. `after_focused` is the
    /// stacking index of the focused column's anchor.
    fn open_slot(&self, id: u64, after_focused: Option<usize>) -> Option<usize> {
        let workspace = self.model.active_workspace();
        let columns = self.strip_columns_on(&self.strip_key_on(id, workspace));
        let first_of = |column: Option<&(u64, Vec<u64>)>| {
            column
                .and_then(|(_, members)| members.iter().copied().next())
                .and_then(|id| self.stacking.iter().position(|other| *other == id))
        };
        let focused_column = || {
            let focused = self.opens_beside(id)?;
            let (column, _) = Self::strip_locate(&columns, focused)?;
            first_of(columns.get(column))
        };
        match self.open_position {
            OpenWindowPosition::Right => after_focused.map(|index| index + 1),
            OpenWindowPosition::Left => focused_column().or(after_focused.map(|index| index + 1)),
            OpenWindowPosition::Start => first_of(columns.first()),
            OpenWindowPosition::End => None,
            // Into the focused column, under or over the focused window.
            OpenWindowPosition::Below => after_focused.map(|index| index + 1),
            OpenWindowPosition::Above => after_focused,
        }
    }

    /// The strip window `id` opens beside: the focused one, or the one
    /// focused before `id` if that has the focus already.
    fn opens_beside(&self, id: u64) -> Option<u64> {
        let key = self.strip_key_on(id, self.model.active_workspace());
        match self.model.focused()? {
            focused if focused == id => self.last_strip_window(&key),
            focused => self
                .strip_home(focused)
                .filter(|home| self.strip_owner(*home) == key.output)
                .or_else(|| self.last_strip_window(&key)),
        }
    }

    fn finish_map(&mut self, state: &mut State, id: u64) {
        self.sync_scratch_overlay(state, id);
        let order = self.place_remembered(state, id);
        // A window sent to its named workspace is a new column at the end
        // there, whatever has focus here.
        let sent = self.open_on_named_workspace(id);
        self.stack_opened(id, sent);
        self.keep_above_on_top();
        // Forced strip membership: windows mapped mid-scroll join the
        // strip as columns, except dialogs, which float centered on
        // their parent above the strip (niri), verified launchers,
        // scratch overlays, and those a window rule floats.
        if self.is_scratch_overlay(id) {
            // Scratch overlay windows stay floating, above, and sticky.
            self.scroll_dialogs.remove(&id);
        } else if self.scroll_attached(id) {
            self.scroll_dialogs.insert(id);
        } else if self.takes_column(id) {
            self.apply_layout(state, id, WindowLayout::Strip);
        } else if self.strip_floated(id) == Some(true) {
            self.raise_over_strip(id);
        }
        // A window that opened into a column has that column's home now,
        // not only the output the column stands on.
        if self.column_mate_home(id).is_some() {
            self.note_preferred_output(state, id);
        }
        self.focus_opened(state, id);
        if let Some(order) = order {
            self.order_remembered(state, id, order);
        }
        self.order_strip_restored(state, id);
    }

    /// Give a window that opens its place in the stacking order, and so in
    /// the strip: the one `open-window-position` says, or the last if it was
    /// `sent` to another workspace.
    fn stack_opened(&mut self, id: u64, sent: bool) {
        // niri opens a new column right of the focused one; floating
        // windows (and launchers) go on top.
        let columnar = self.mode == SessionMode::Scroll
            && !self.is_launcher(id)
            && !self.is_scratch_overlay(id)
            && self.windows.get(&id).is_some_and(|w| !w.strip_floating);
        let beside = columnar.then(|| self.opens_beside(id)).flatten();
        let after_focused =
            beside.and_then(|beside| self.stacking.iter().position(|other| *other == beside));
        if !self.stacking.contains(&id) {
            // Below/above join the focused window's column.
            let column = beside
                .filter(|_| {
                    !sent
                        && !self.strip_restored.contains_key(&id)
                        && matches!(
                            self.open_position,
                            OpenWindowPosition::Below | OpenWindowPosition::Above
                        )
                })
                .and_then(|beside| self.windows.get(&beside))
                .map(|window| window.strip_column);
            if columnar && !sent {
                let before = self.strip_before(id, column);
                if let Some(opening) = self.opening.get_mut(&id) {
                    opening.beside = Some(before);
                }
                let owner = beside.map(|beside| self.strip_owner(beside).to_owned());
                if let (Some(column), Some(owner), Some(window)) =
                    (column, owner, self.windows.get_mut(&id))
                {
                    window.strip_column = column;
                    window.strip_output = owner;
                }
            }
            let slot = if columnar && !sent {
                self.open_slot(id, after_focused)
            } else {
                None
            };
            match slot {
                Some(index) => self.stacking.insert(index, id),
                None => self.stacking.push(id),
            }
        }
    }

    /// The active workspace's strip before a window opens in it, into
    /// `joined` if it is to share a column.
    fn strip_before(&self, id: u64, joined: Option<u64>) -> StripBefore {
        let workspace = self.model.active_workspace();
        let key = self.strip_key_on(id, workspace);
        let columns = self.strip_columns_on(&key);
        let alone = columns
            .iter()
            .find_map(|(column, members)| match members[..] {
                [id] if Some(*column) == joined => Some((id, self.windows.get(&id)?.strip_height)),
                _ => None,
            });
        let last = self
            .opening
            .values()
            .filter_map(|opening| opening.beside.as_ref());
        StripBefore {
            order: last.map(|before| before.order + 1).max().unwrap_or(0),
            workspace,
            offset: self.strip_offset_of(&key),
            recent: self.last_strip_window(&key),
            output: key.output,
            joined,
            alone,
        }
    }

    /// Focus a window that opens, if it is in sight.
    fn focus_opened(&mut self, state: &mut State, id: u64) {
        // Minimized windows, and windows restored to another workspace,
        // map without focus (Mutter focuses only what it shows).
        let elsewhere = !self.on_all_workspaces(id)
            && self
                .model
                .window(id)
                .is_some_and(|entry| entry.workspace != self.model.active_workspace());
        if elsewhere || self.hidden_windows().contains(&id) {
            self.configure(id, false);
            return;
        }
        if !self.new_window_takes_focus(id) {
            self.deny_focus_on_map(state, id);
            return;
        }
        self.configure(id, true);
        // A window mapping while the overview holds focus (launched
        // from search or the dash) is the one focused when it closes,
        // as in GNOME; otherwise the pre-overview window would win.
        if self.overview_held.is_some() {
            self.focus_parked(Some(id));
            // Parked as activated, so the call below sees a reassertion.
            self.focus_output_of(id);
        }
        self.focus_raise_keeping_grab(state, Some(id), true);
    }

    /// The first workspace named `name`, without surrounding spaces and
    /// case-sensitive. Never a workspace that does not exist.
    fn named_workspace(&self, name: &str) -> Option<u32> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        let position = self.workspace_names.iter().position(|n| n.trim() == name)?;
        self.model.workspaces().get(position).copied()
    }

    /// Whether `id` may open on a named workspace: in scroll mode, and not
    /// a launcher, a dialog or a window on all workspaces, or bound for a
    /// strip shown on all of them (an X11 window is asked before it has its
    /// column).
    fn may_open_on_named_workspace(&self, id: u64) -> bool {
        let for_every_workspace = self.workspace_policy.only_on_primary
            && self.takes_column(id)
            && self.strip_owner(id) != self.strip_primary;
        self.mode == SessionMode::Scroll
            && !for_every_workspace
            && !self.is_launcher(id)
            && !self.on_all_workspaces(id)
            && self.transient_parent(id).is_none()
    }

    /// Where `open-on-workspace` puts `id`, asked once its app id is known;
    /// every later call answers `None`, and so does one for the workspace
    /// the window is on.
    fn take_named_workspace(&mut self, id: u64) -> Option<u32> {
        let entry = self.model.window(id)?;
        let app_id = entry.app_id.as_ref()?;
        let current = entry.workspace;
        let target = self
            .open_on_workspace
            .get(app_id)
            .and_then(|name| self.named_workspace(name))
            .filter(|target| *target != current);
        let window = self.windows.get_mut(&id)?;
        if window.open_rule != OpenRule::Pending {
            return None;
        }
        window.open_rule = OpenRule::Asked;
        let target = target.filter(|_| self.may_open_on_named_workspace(id))?;
        if let Some(opening) = self.opening.get_mut(&id) {
            opening.home = Some(current);
        }
        Some(target)
    }

    /// Where `id`'s window rule puts it, asked once it has made its first
    /// commit: `None` if no rule names a workspace. The answer is final and
    /// may be the workspace the window is on. A name without a workspace
    /// gives the one the window was on before `open-on-workspace`.
    fn take_rule_workspace(&mut self, id: u64) -> Option<u32> {
        let opening = self.opening.get_mut(&id)?;
        if !opening.committed || std::mem::replace(&mut opening.asked_workspace, true) {
            return None;
        }
        let home = opening.home;
        let entry = self.model.window(id)?;
        let current = entry.workspace;
        let name = self
            .window_rules
            .open_on_workspace(entry.app_id.as_deref(), &entry.title)?;
        let target = self.named_workspace(name).or(home).unwrap_or(current);
        let open_rule = self.windows.get(&id)?.open_rule;
        if open_rule == OpenRule::Done || !self.may_open_on_named_workspace(id) {
            return None;
        }
        // Already sent there by `open-on-workspace`, it stays `Sent`.
        if target != current || !matches!(open_rule, OpenRule::Sent(_)) {
            self.set_open_rule(id, OpenRule::Done);
        }
        Some(target)
    }

    /// Put a window being mapped on its named workspace: its window rule's,
    /// else that of `open-on-workspace`. Returns whether it went to another
    /// one.
    fn open_on_named_workspace(&mut self, id: u64) -> bool {
        let Some(workspace) = self
            .take_rule_workspace(id)
            .or_else(|| self.take_named_workspace(id))
        else {
            return false;
        };
        if self
            .model
            .window(id)
            .is_some_and(|entry| entry.workspace == workspace)
        {
            return false;
        }
        self.model.update(
            id,
            WindowUpdate {
                workspace: Some(workspace),
                ..Default::default()
            },
        );
        self.set_open_rule(id, OpenRule::Sent(std::time::Instant::now()));
        true
    }

    /// Move a mapped window that has made its first commit to the workspace
    /// its window rule names. Returns whether a rule names one.
    fn settle_rule_workspace(&mut self, state: &mut State, id: u64) -> bool {
        let home = self.opening.get(&id).and_then(|opening| opening.home);
        let Some(workspace) = self.take_rule_workspace(id) else {
            return false;
        };
        let current = self.model.window(id).map(|entry| entry.workspace);
        if current == Some(workspace) {
            return true;
        }
        if home == Some(workspace) {
            self.reopen_at_home(state, id, workspace);
        } else {
            self.send_to_named_workspace(state, id, workspace);
        }
        true
    }

    /// Open `id` as usual on `home`, where it was before `open-on-workspace`
    /// sent it away.
    fn reopen_at_home(&mut self, state: &mut State, id: u64, home: u32) {
        self.move_to_workspace(state, id, home);
        self.note_sent_move(id);
        self.stacking.retain(|other| *other != id);
        self.stack_opened(id, home != self.model.active_workspace());
        // It may have joined a column, whose width is not its rule's.
        self.settle_strip_columns();
        if let Some(opening) = self.opening.get_mut(&id) {
            opening.rule_full = false;
        }
        self.focus_opened(state, id);
        self.follow_focus(state);
        self.relayout_strip(state);
    }

    /// Move a mapped window whose app id has only now arrived to its named
    /// workspace.
    fn move_to_named_workspace(&mut self, state: &mut State, id: u64) {
        self.settle_rule_placement(state, id);
    }

    /// Move a mapped window to its named workspace. Focus it took by opening
    /// goes back to the window that had it.
    fn send_to_named_workspace(&mut self, state: &mut State, id: u64, workspace: u32) {
        let visible: HashSet<_> = self
            .visible_entries()
            .into_iter()
            .map(|(id, _, _)| id)
            .collect();
        let previous = self
            .focus_history
            .iter()
            .copied()
            .find(|other| *other != id && visible.contains(other));
        if self.overview_held.is_some() {
            if self.pre_overview_focus == Some(id) {
                self.focus_parked(previous);
            }
            // The overview has the keyboard. A window keeping the model's
            // focus would be stranded there, and the replacement picked for
            // it would take the focused output along.
            if self.model.focused() == Some(id) {
                self.model.set_focused(None);
            }
        } else if self.model.focused() == Some(id) {
            self.keeping_focused_output(state, |manager, state| {
                manager.apply_focus(state, previous);
            });
        }
        let opened_in = self.windows.get(&id).map(|window| window.strip_column);
        self.move_to_workspace(state, id, workspace);
        self.note_sent_move(id);
        // As when it is sent while mapping, it is the last column there,
        // its dialogs above it. If it leaves a column it shared here, it
        // takes a new column's width, not that column's.
        let own = self.windows.get(&id).map(|window| window.strip_column);
        if let Some(own) = own.filter(|_| own != opened_in) {
            let width = if self.opening.contains_key(&id) {
                self.new_column_width_for(id)
            } else {
                self.new_column_width()
            };
            self.strip_widths.insert(own, width);
        }
        let parents = self.transient_parents();
        crate::transient_family::raise_family(&mut self.stacking, id, &parents);
        if workspace != self.model.active_workspace() {
            self.set_open_rule(id, OpenRule::Sent(std::time::Instant::now()));
        }
        self.follow_focus(state);
        self.relayout_strip(state);
    }

    /// `id` was moved to another workspace, and not by the user.
    fn note_sent_move(&mut self, id: u64) {
        if let Some(window) = self.windows.get_mut(&id) {
            window.sent_moves = window.sent_moves.wrapping_add(1);
        }
    }

    fn set_open_rule(&mut self, id: u64, rule: OpenRule) {
        if let Some(window) = self.windows.get_mut(&id) {
            window.open_rule = rule;
        }
    }

    /// Whether an activation asked for at `asked` (when its token was made)
    /// belongs to the launch of a window sent to its named workspace, out
    /// of sight. The launcher's token is older than the window; one from a
    /// later click is not, and activates.
    fn is_sent_launch_activation(&self, id: u64, asked: std::time::Instant) -> bool {
        self.windows.get(&id).is_some_and(|window| {
            matches!(window.open_rule, OpenRule::Sent(at) if asked < at + LAUNCH_ACTIVATION_GRACE)
        }) && !self.on_active_workspace(id)
    }

    /// Activate `id` as its client asked. A window sent to its named
    /// workspace opened where the user was not looking, so this goes there:
    /// focus on a hidden workspace would not hold.
    fn activate_for_client(&mut self, state: &mut State, id: u64) {
        let sent = self
            .windows
            .get(&id)
            .is_some_and(|window| matches!(window.open_rule, OpenRule::Sent(_)));
        if sent && !self.on_active_workspace(id) {
            if let Some(workspace) = self.model.window(id).map(|entry| entry.workspace) {
                self.switch_to_workspace(state, workspace);
            }
        }
        self.activate(state, Some(id), self.focus_policy.raise_on_click);
    }

    /// Mutter's `display->focus_window`: the model focus, or while the
    /// overview parks the keyboard the window it parked from (Mutter keeps
    /// its focus window while the stage holds the keys). A launcher stands
    /// where GNOME has its overview, so the window focused before it counts.
    fn wm_focus_window(&self) -> Option<u64> {
        let focus = if self.overview_held.is_some() {
            self.pre_overview_focus
        } else {
            self.model.focused()
        }?;
        if !self.is_launcher(focus) {
            return Some(focus);
        }
        let hidden = self.hidden_by_minimize();
        self.focus_history
            .iter()
            .copied()
            .find(|id| self.on_active_workspace(*id) && !hidden.contains(id))
    }

    /// `window_state_on_map`'s `focus-new-windows` rule for `id`: with
    /// strict, only a transient of the focus window, at any depth, takes
    /// focus as it maps. A launcher is shell UI and always does.
    fn new_window_takes_focus(&self, id: u64) -> bool {
        let parents = self.transient_parents();
        let focus = self.wm_focus_window();
        let transient_of_focus = crate::transient_family::ancestors(id, &parents)
            .into_iter()
            .skip(1)
            .any(|ancestor| Some(ancestor) == focus);
        self.focus_policy.new_window_takes_focus(transient_of_focus)
            || self.is_launcher_family(id, &parents)
    }

    /// `meta_window_show` for a window denied focus on map: it is shown
    /// inactive. The rest waits for its first size when the client still
    /// chooses one ([`Self::place_committed`]).
    fn deny_focus_on_map(&mut self, state: &mut State, id: u64) {
        self.configure(id, false);
        if self.windows.get(&id).is_some_and(|w| w.unplaced) {
            self.denied_focus.insert(id);
        } else {
            let restored = self.opening.get(&id).is_some_and(|o| o.restored);
            self.settle_denied_focus(state, id, !restored);
        }
    }

    /// `meta_window_show`'s `needs_stacking_adjustment`, against the window
    /// that has focus now: next after it in MRU order, out of its way where
    /// possible (`place`: automatic placement chose the position, not a
    /// session or the user), then on the floating desktop just below it when
    /// they overlap or click focus raises on click. An overlapped window
    /// demands attention. The strip keeps its column order, and the mosaic
    /// lays its windows out side by side itself.
    fn settle_denied_focus(&mut self, state: &mut State, id: u64, place: bool) {
        if !self.on_active_workspace(id) || self.hidden_by_minimize().contains(&id) {
            return;
        }
        let Some(focus) = self.wm_focus_window().filter(|focus| *focus != id) else {
            return;
        };
        if self.new_window_takes_focus(id) {
            // Its parent was named, or took focus, after it mapped.
            self.focus_opened(state, id);
            return;
        }
        // ensure_mru_position_after: Alt+Tab reaches it next.
        self.focus_history.retain(|other| *other != id);
        if let Some(at) = self.focus_history.iter().position(|other| *other == focus) {
            self.focus_history.insert(at + 1, id);
        }
        let mosaic = self.mosaic_enabled() && self.mode == SessionMode::Gnome;
        if place && !mosaic {
            self.avoid_focus_window(state, id, focus);
        }
        let (Some(rect), Some(avoid)) = (self.geometry(id), self.geometry(focus)) else {
            return;
        };
        let overlaps = !mosaic && rect.overlaps(avoid);
        if self.mode == SessionMode::Gnome
            && self.focus_policy.denied_window_stacks_below_focus(overlaps)
        {
            self.stack_just_below(id, focus);
        }
        if overlaps {
            self.set_demands_attention(id);
        }
    }

    /// place.c's `META_PLACE_FLAG_DENIED_FOCUS_AND_NOT_TRANSIENT`: a
    /// floating window that overlaps the focus window moves to a first fit
    /// against that window alone, else to the side of it with the most
    /// room (`find_most_freespace`), else to the work area's corner.
    /// Transients stay centred on their parent.
    fn avoid_focus_window(&mut self, state: &State, id: u64, focus: u64) {
        let Some(window) = self.windows.get(&id) else {
            return;
        };
        if window.layout != WindowLayout::Floating || self.transient_parent(id).is_some() {
            return;
        }
        let rect = window.geometry;
        let Some(avoid) = self.geometry(focus) else {
            return;
        };
        if !rect.overlaps(avoid) {
            return;
        }
        let output_at = |loc: Point<i32, Logical>| {
            state
                .outputs
                .iter()
                .find(|entry| Rectangle::new(entry.loc.into(), entry.size).contains(loc))
                .map(|entry| Rectangle::new(entry.loc.into(), entry.size))
        };
        let work = Self::placement_work_area(state, output_at(rect.loc));
        if work.size.w <= 0 || work.size.h <= 0 {
            return;
        }
        let loc = first_fit(rect.size, &[avoid], work, self.right_to_left)
            .or_else(|| {
                let work = Self::placement_work_area(state, output_at(avoid.loc));
                let loc = most_freespace(rect, avoid, work)?;
                // constrain_fully_onscreen: level with the focus window, it
                // may reach past the far edge.
                let end = work.loc + work.size - rect.size;
                let x = loc.x.min(end.x).max(work.loc.x);
                let y = loc.y.min(end.y).max(work.loc.y);
                Some((x, y).into())
            })
            .unwrap_or(work.loc);
        if let Some(window) = self.windows.get_mut(&id) {
            window.geometry.loc = loc;
        }
        self.pointer_scene_dirty.set(true);
    }

    /// `meta_window_stack_just_below`: `id` directly beneath `below` when
    /// it is above it, though never below its own parent; Always on Top
    /// windows keep their partition.
    fn stack_just_below(&mut self, id: u64, below: u64) {
        let (Some(from), Some(at)) = (
            self.stacking.iter().position(|other| *other == id),
            self.stacking.iter().position(|other| *other == below),
        ) else {
            return;
        };
        if from < at {
            return;
        }
        let parent = self
            .transient_parent(id)
            .and_then(|parent| self.stacking.iter().position(|other| *other == parent));
        let at = parent.map_or(at, |parent| at.max(parent + 1));
        self.stacking.remove(from);
        self.stacking.insert(at.min(from), id);
        self.keep_above_on_top();
    }

    /// Where a new floating window goes. With a real output this follows
    /// mutter's automatic placement (`meta_window_place`): with
    /// `center-new-windows` (GNOME's default) the first window on an
    /// empty workspace is centered in the work area and later ones
    /// cascade from it; without it the window takes the first free fit
    /// from the work area's corner, else cascades from that corner. The
    /// result stays inside the work area (never under the top bar).
    /// Without an output (headless tests) the plain cascade from the
    /// origin stands.
    /// Automatic placement for a window that brings its own
    /// size (X11 clients ask for one at map); `None` uses the default.
    /// X11 dialogs and splash screens are always centered, as mutter's
    /// `window_place_centered` does whatever the preference.
    #[cfg(feature = "xwayland")]
    fn placement_sized(
        &mut self,
        state: &State,
        wanted: Option<Size<i32, Logical>>,
        always_centered: bool,
    ) -> Rectangle<i32, Logical> {
        let target = state
            .new_window_output()
            .map(|entry| Rectangle::new(entry.loc.into(), entry.size));
        let centered = always_centered || self.center_new_windows;
        self.placement_on(state, wanted, target, centered)
    }

    fn placement_on(
        &mut self,
        state: &State,
        wanted: Option<Size<i32, Logical>>,
        target: Option<Rectangle<i32, Logical>>,
        centered: bool,
    ) -> Rectangle<i32, Logical> {
        let work = Self::placement_work_area(state, target);
        if work.size.w <= 0 || work.size.h <= 0 {
            let mut rect = self.cascade_geometry();
            if let Some(size) = wanted {
                rect.size = size;
            }
            return rect;
        }
        let (w, h) = wanted
            .map(|s| (s.w, s.h))
            .unwrap_or((DEFAULT_WIDTH, DEFAULT_HEIGHT));
        let size: Size<i32, Logical> = (w.min(work.size.w), h.min(work.size.h)).into();
        let active = self.model.active_workspace();
        // Mutter skips dialogs when looking for free space; their
        // transient parents stand for them.
        let others: Vec<Rectangle<i32, Logical>> = self
            .stacking
            .iter()
            .filter(|id| {
                self.model
                    .window(**id)
                    .is_some_and(|m| m.workspace == active)
                    && (centered || self.transient_parent(**id).is_none())
            })
            // A strip window takes no room off the strip's output.
            .filter(|id| {
                self.strip_clip(**id)
                    .is_none_or(|clip| clip.contains(work.loc))
            })
            .filter_map(|id| self.windows.get(id))
            .filter(|w| !w.unplaced && !w.minimized && work.contains(w.geometry.loc))
            .map(|w| w.geometry)
            .collect();
        let mut loc = if !centered {
            first_fit(size, &others, work, self.right_to_left)
                .unwrap_or_else(|| origin_cascade(size, &others, work, self.right_to_left))
        } else {
            let center: Point<i32, Logical> = (
                work.loc.x + (work.size.w - size.w) / 2,
                work.loc.y + (work.size.h - size.h) / 2,
            )
                .into();
            if others.is_empty() {
                center
            } else {
                next_cascade(center, others.iter().map(|r| r.loc).collect(), size, work)
            }
        };
        loc.x = loc.x.max(work.loc.x);
        loc.y = loc.y.max(work.loc.y);
        Rectangle::new(loc, size)
    }

    /// An explicit move, resize or layout change places a window: from
    /// then on its geometry is the compositor's, not the client's pick.
    fn settle(&mut self, id: u64) {
        if let Some(window) = self.windows.get_mut(&id) {
            window.unplaced = false;
            window.awaits_own_size = false;
            window.float_drop = None;
        }
    }

    /// A placed floating window whose client resizes itself takes the
    /// size it committed, as Mutter's `meta_window_wayland_finish_move_
    /// resize` adopts a new client geometry: the window is what the
    /// client drew, for hit testing, placement and the state document
    /// alike (run 46166901130: Papers sized its window to the document it
    /// opened, drawing 1280x1280 while its rect stayed the 600x600 it was
    /// configured). Only a change of the committed size counts, once the
    /// client has acked the size it was last told; an interactive resize
    /// owns its window's size until it ends. "Last told" is the configure
    /// sent, not the adopted geometry: comparing against the geometry
    /// froze a window at the first size it adopted, and Papers' window
    /// stayed a 1280x1280 rect after its client drew 600x600 again (run
    /// 46196257385).
    fn adopt_client_sizes(&mut self) {
        let resizing = match self.grab {
            Some(PointerGrab::Resize { id, .. }) => Some(id),
            _ => None,
        };
        for (id, window) in &mut self.windows {
            let WindowSurface::Wayland(toplevel) = window.surface.underlying_surface() else {
                continue;
            };
            let Some(committed) = committed_size(toplevel.wl_surface()) else {
                continue;
            };
            let previous = window.client_size.replace(committed);
            if previous.is_none_or(|size| size == committed)
                || window.unplaced
                || window.layout != WindowLayout::Floating
                || resizing == Some(*id)
                || committed == window.geometry.size
                || toplevel.current_state().size
                    != toplevel.with_pending_state(|pending| pending.size)
            {
                continue;
            }
            window.geometry.size = committed;
            self.pointer_scene_dirty.set(true);
        }
    }

    /// Tell a strip client its size once more when it has acknowledged
    /// it and drawn another. Ghostty applies its `window-width` and
    /// `window-height` after the first configure; configured only on
    /// change (#1494), the column kept that size, stretched to the
    /// column's width. Once per size, so a client that cannot draw the
    /// size (a minimum, a cell grid) is not told it forever.
    fn reassert_strip_sizes(&mut self) {
        // A resize drag configures on its own, ahead of the client.
        if matches!(self.grab, Some(PointerGrab::StripResize { .. })) {
            return;
        }
        for window in self.windows.values_mut() {
            let WindowSurface::Wayland(toplevel) = window.surface.underlying_surface() else {
                continue;
            };
            if window.layout != WindowLayout::Strip
                || toplevel.current_state().size
                    != toplevel.with_pending_state(|pending| pending.size)
            {
                continue;
            }
            let Some(committed) = committed_size(toplevel.wl_surface()) else {
                continue;
            };
            let size = window.geometry.size;
            if committed == size || window.strip_reasserted == Some(size) {
                continue;
            }
            window.strip_reasserted = Some(size);
            toplevel.send_configure();
        }
    }

    /// Place windows whose first commit has arrived at the size the
    /// client chose: GNOME's automatic placement (centred, or cascaded
    /// from the last window), dialogs centred over their parent. A
    /// window that left floating before committing keeps its layout.
    fn place_committed(&mut self, state: &mut State) {
        let ready: Vec<(u64, Size<i32, Logical>)> = self
            .windows
            .iter()
            .filter(|(_, w)| w.unplaced)
            // Back from a managed layout, the buffer keeps that layout's
            // size until the client commits an answer to the empty
            // configure.
            .filter(|(_, w)| !w.awaits_own_size || answered_own_size(w))
            .filter_map(|(id, w)| {
                let size = committed_size(w.surface.wl_surface()?.as_ref())?;
                (size.w > 0 && size.h > 0).then_some((*id, size))
            })
            .collect();
        for (id, size) in ready {
            let floating = self
                .windows
                .get(&id)
                .is_some_and(|w| w.layout == WindowLayout::Floating);
            if floating {
                let launcher = self.is_launcher(id);
                // Preserve the target selected before the first buffer, even
                // if the pointer moved while the client was rendering it.
                let target = if launcher {
                    self.pointer_output(state)
                } else {
                    self.windows.get(&id).and_then(|window| {
                        state
                            .outputs
                            .iter()
                            .find(|entry| {
                                Rectangle::new(entry.loc.into(), entry.size)
                                    .contains(window.geometry.loc)
                            })
                            .map(|entry| Rectangle::new(entry.loc.into(), entry.size))
                    })
                };
                let centered = self.center_new_windows;
                let mut automatic = true;
                // A window shown during its toplevel drag goes under the
                // pointer (calc_origin_for_dragged_window).
                let geometry = if launcher {
                    let work = Self::placement_work_area(state, target);
                    if work.size.w > 0 && work.size.h > 0 {
                        Self::center_on_work_area(size, work)
                    } else {
                        let loc = self
                            .windows
                            .get(&id)
                            .map_or((0, 0).into(), |window| window.geometry.loc);
                        Rectangle::new(loc, size)
                    }
                } else {
                    match self.place_toplevel_dragged(state, id) {
                        Some(loc) => {
                            automatic = false;
                            Rectangle::new(loc, size)
                        }
                        None => self.placement_on(state, Some(size), target, centered),
                    }
                };
                // Dropped by the user before it had this size.
                let dropped = self
                    .windows
                    .get_mut(&id)
                    .and_then(|window| window.float_drop.take())
                    .map(|drop| drop.at(size));
                automatic &= dropped.is_none();
                let geometry = dropped.unwrap_or(geometry);
                let work = Self::placement_work_area(state, target);
                let maximize = dropped.is_none() && self.auto_maximizes(id, size, work);
                if let Some(window) = self.windows.get_mut(&id) {
                    window.geometry = geometry;
                    window.unplaced = false;
                    window.awaits_own_size = false;
                }
                self.note_preferred_output(state, id);
                let parent = self.transient_parent(id);
                if let Some(parent) = parent {
                    self.place_above(parent, id);
                }
                if maximize {
                    self.auto_maximize_now(state, id, size, work);
                }
                if self.denied_focus.remove(&id) {
                    self.settle_denied_focus(state, id, automatic);
                }
                let focused = self.model.focused() == Some(id);
                self.configure(id, focused);
                self.start_placed_toplevel_drag(state, id);
            } else if let Some(window) = self.windows.get_mut(&id) {
                window.unplaced = false;
                window.awaits_own_size = false;
                self.start_placed_toplevel_drag(state, id);
            }
        }
        // Placed by something else since they mapped: a session restore, or
        // a layout they got before their first size.
        let placed: Vec<u64> = self
            .denied_focus
            .iter()
            .copied()
            .filter(|id| self.windows.get(id).is_none_or(|w| !w.unplaced))
            .collect();
        for id in placed {
            self.denied_focus.remove(&id);
            self.settle_denied_focus(state, id, false);
        }
    }

    /// The work area automatic placement uses on `target` (the output's
    /// below the top bar), else the primary's.
    fn placement_work_area(
        state: &State,
        target: Option<Rectangle<i32, Logical>>,
    ) -> Rectangle<i32, Logical> {
        let primary = state
            .outputs
            .iter()
            .find(|entry| entry.primary)
            .map(|entry| Rectangle::new(entry.loc.into(), entry.size));
        // The primary output's work area also keeps clear of a fixed
        // dock; the others keep only the bar's strip.
        if let (Some(output), Some(primary)) = (target, primary) {
            if output == primary {
                let mut work = Self::work_area(state);
                work.loc += output.loc;
                return work;
            }
        }
        target
            .map(|output| {
                Rectangle::new(
                    (output.loc.x, output.loc.y + WORK_AREA_TOP).into(),
                    (output.size.w, (output.size.h - WORK_AREA_TOP).max(0)).into(),
                )
            })
            .unwrap_or_else(|| Self::work_area(state))
    }

    /// Mutter's `maybe_automaximize` (place.c:1088-1100, mutter 51): with
    /// `auto-maximize` on, a window placed for the first time whose size
    /// covers more than [`MAX_UNMAXIMIZED_WINDOW_AREA`] of the work area
    /// it is placed in opens maximized, unless it cannot maximize (a fixed
    /// size, mutter's `has_maximize_func`). Scroll mode has columns, not
    /// maximized windows.
    fn auto_maximizes(
        &self,
        id: u64,
        size: Size<i32, Logical>,
        work: Rectangle<i32, Logical>,
    ) -> bool {
        if !self.auto_maximize
            || self.is_launcher(id)
            || self.mode == SessionMode::Scroll
            || work.size.w <= 0
            || work.size.h <= 0
        {
            return false;
        }
        let (min, max) = self.size_hints(id);
        let fixed = max.w > 0 && max.h > 0 && min.w >= max.w && min.h >= max.h;
        let window_area = f64::from(size.w.max(0)) * f64::from(size.h.max(0));
        let work_area = f64::from(work.size.w) * f64::from(work.size.h);
        !fixed && window_area > work_area * MAX_UNMAXIMIZED_WINDOW_AREA
    }

    /// `idle_auto_maximize_cb`: maximize a window before it is first
    /// shown, keeping its placed rectangle to restore to. Not animated:
    /// mutter maximizes before the first frame. The caller configures.
    /// It fills the work area of the output it was placed on, as an
    /// explicit maximize does. `asked` and `work` are what
    /// [`Self::auto_maximizes`] decided with, for the log.
    fn auto_maximize_now(
        &mut self,
        state: &State,
        id: u64,
        asked: Size<i32, Logical>,
        work: Rectangle<i32, Logical>,
    ) {
        let area = self
            .window_work_area(state, id)
            .unwrap_or_else(|| Self::work_area(state));
        if let Some(window) = self.windows.get_mut(&id) {
            window.restore = Some(window.geometry);
            window.set_layout(WindowLayout::Maximized);
            window.geometry = area;
            let rect = |r: Rectangle<i32, Logical>| [r.loc.x, r.loc.y, r.size.w, r.size.h];
            eprintln!(
                "tuna-compositor: window {id} auto-maximized: asked {}x{}, work area {:?}, now {:?}",
                asked.w,
                asked.h,
                rect(work),
                rect(area)
            );
        }
    }

    /// Start keeping windows across logins, if switched on.
    pub fn start_window_memory(&mut self) {
        self.memory = crate::window_memory::Memory::start(std::time::Instant::now());
    }

    /// Start remembering the column width each app was last given.
    pub fn start_width_memory(&mut self) {
        self.width_memory = crate::width_memory::WidthMemory::load_default();
    }

    /// [`Self::start_width_memory`] with the store at `path`.
    pub fn start_width_memory_at(&mut self, path: std::path::PathBuf) {
        self.width_memory = crate::width_memory::WidthMemory::load(path);
    }

    /// Remember the width of `id`'s column for its app, when the user set
    /// it and it is not the full width.
    fn remember_column_width(&mut self, state: &State, id: u64) {
        if !self.takes_column(id) {
            return;
        }
        let Some(entry) = self.model.window(id) else {
            return;
        };
        let Some(app) = entry.app_id.clone().filter(|app| !app.is_empty()) else {
            return;
        };
        let Some(column) = self.windows.get(&id).map(|w| w.strip_column) else {
            return;
        };
        let Some(width) = self.strip_widths.get(&column).copied() else {
            return;
        };
        if width.full
            || width.awaits_client
            || (width.own_sets == 0 && width.preset.is_none())
            || self.transient_parent(id).is_some()
        {
            return;
        }
        let work_w = self.strip_work_area_of(state, id).size.w;
        let gap = self.strip_layout_gap();
        let proportion = match width.fixed {
            Some(px) if work_w > gap => f64::from(px + gap) / f64::from(work_w - gap),
            Some(_) => return,
            None => self.strip_proportion(width),
        };
        self.width_memory.set(&app, proportion);
    }

    /// When [`Self::keep_windows`] next has something to do.
    pub fn window_memory_deadline(&self) -> Option<std::time::Instant> {
        self.memory.as_ref().map(|memory| memory.deadline())
    }

    /// Bring the saved list of windows up to date, when it is time to.
    pub(crate) fn keep_windows(&mut self, outputs: &[crate::OutputEntry]) {
        let now = std::time::Instant::now();
        if self.memory.as_mut().is_some_and(|memory| memory.due(now)) {
            self.write_windows(outputs);
        }
    }

    /// The session ends with these windows open.
    pub(crate) fn keep_last_windows(&mut self, outputs: &[crate::OutputEntry]) {
        let now = std::time::Instant::now();
        if self
            .memory
            .as_mut()
            .is_some_and(|memory| memory.finish(now))
        {
            self.write_windows(outputs);
        }
    }

    fn write_windows(&mut self, outputs: &[crate::OutputEntry]) {
        let windows: Vec<_> = self
            .stacking
            .iter()
            .enumerate()
            .filter(|(_, id)| !self.is_launcher(**id) && self.transient_parent(**id).is_none())
            .filter_map(|(order, id)| {
                let entry = self.model.window(*id)?;
                let state = self.session_snapshot(outputs, *id)?;
                Some(crate::window_memory::Remembered {
                    app_id: entry.app_id.clone().filter(|app| !app.is_empty())?,
                    title: entry.title.clone(),
                    state: state.restorable().then_some(state)?,
                    order,
                })
            })
            .collect();
        if let Some(memory) = self.memory.as_mut() {
            memory.write(&windows);
        }
    }

    /// An app that restores its own windows is left to do it.
    fn leave_to_its_app(&mut self, id: u64) {
        let app = self.model.window(id).and_then(|entry| entry.app_id.clone());
        if let (Some(memory), Some(app)) = (self.memory.as_mut(), app) {
            memory.forget(&app);
        }
    }

    /// Put a window of the last session back where it was. Returns its
    /// place in that session's order.
    fn place_remembered(&mut self, state: &mut State, id: u64) -> Option<usize> {
        if self.transient_parent(id).is_some() {
            return None;
        }
        let entry = self.model.window(id)?;
        let app = entry.app_id.clone()?;
        let title = entry.title.clone();
        let saved = self
            .memory
            .as_mut()?
            .take(&app, &title, std::time::Instant::now())?;
        self.apply_session_restore(state, id, &saved.state);
        Some(saved.order)
    }

    /// Apps start in any order: stack the restored windows as they were,
    /// which in the scrolling layout is the order of the columns.
    fn order_remembered(&mut self, state: &mut State, id: u64, order: usize) {
        self.remembered.insert(id, order);
        let slots: Vec<usize> = self
            .stacking
            .iter()
            .enumerate()
            .filter(|(_, id)| self.remembered.contains_key(id))
            .map(|(slot, _)| slot)
            .collect();
        let mut ids: Vec<u64> = slots.iter().map(|&slot| self.stacking[slot]).collect();
        ids.sort_by_key(|id| self.remembered[id]);
        for (slot, id) in slots.into_iter().zip(ids) {
            self.stacking[slot] = id;
        }
        self.keep_above_on_top();
        if self.mode == SessionMode::Scroll {
            self.relayout_strip(state);
        }
    }

    /// What a window session remembers of `id` (Mutter's
    /// `meta_wayland_xdg_session_state_save_window`): its state with the
    /// rectangle, the floating one to return to, minimized, workspace
    /// and output. A window never placed records nothing to restore.
    fn session_snapshot(&self, outputs: &[crate::OutputEntry], id: u64) -> Option<ToplevelState> {
        let window = self.windows.get(&id)?;
        let entry = self.model.window(id)?;
        let geometry = window.geometry;
        let (state, floating_rect, tiled_rect) = match window.layout {
            WindowLayout::Floating if window.unplaced => (WindowState::None, None, None),
            WindowLayout::Floating => (WindowState::Floating, Some(geometry), None),
            // A scroll-mode column has no GNOME counterpart: it is the
            // floating window it was, and its place in the strip besides.
            WindowLayout::Strip | WindowLayout::StripFullscreen => (
                WindowState::Floating,
                Some(window.restore.unwrap_or(geometry)),
                None,
            ),
            WindowLayout::Maximized => (WindowState::Maximized, window.restore, Some(geometry)),
            WindowLayout::Tiled(TileSide::Left) => {
                (WindowState::TiledLeft, window.restore, Some(geometry))
            }
            WindowLayout::Tiled(TileSide::Right) => {
                (WindowState::TiledRight, window.restore, Some(geometry))
            }
            WindowLayout::Tiled(TileSide::TopLeft) => {
                (WindowState::TiledTopLeft, window.restore, Some(geometry))
            }
            WindowLayout::Tiled(TileSide::TopRight) => {
                (WindowState::TiledTopRight, window.restore, Some(geometry))
            }
            WindowLayout::Tiled(TileSide::BottomLeft) => {
                (WindowState::TiledBottomLeft, window.restore, Some(geometry))
            }
            WindowLayout::Tiled(TileSide::BottomRight) => (
                WindowState::TiledBottomRight,
                window.restore,
                Some(geometry),
            ),
            WindowLayout::Fullscreen => (WindowState::Fullscreen, window.restore, Some(geometry)),
        };
        let strip = self.strip_snapshot(id);
        // A column scrolled out of view is still its output's.
        let output = match strip {
            Some(StripState::Column(_)) => Some(window.strip_output.clone()),
            _ => None,
        }
        .filter(|name| !name.is_empty())
        .or_else(|| crate::xdg_session::output_at(outputs, geometry).map(|o| o.name.clone()));
        let output_loc = output
            .as_ref()
            .and_then(|name| outputs.iter().find(|entry| entry.name == *name))
            .map(|entry| (entry.loc.0, entry.loc.1));
        Some(ToplevelState {
            strip,
            state,
            floating_rect,
            tiled_rect,
            minimized: window.minimized,
            workspace: if window.sticky {
                -1
            } else {
                i32::try_from(entry.workspace).unwrap_or(-1)
            },
            output,
            output_loc,
        })
    }

    /// What the strip's session-restore test drives and reads.
    #[cfg(test)]
    pub(crate) fn test_session_snapshot(&self, state: &State, id: u64) -> Option<ToplevelState> {
        self.session_snapshot(&state.outputs, id)
    }

    /// As a restore asked for a window already mapped.
    #[cfg(test)]
    pub(crate) fn test_session_restore(
        &mut self,
        state: &mut State,
        id: u64,
        saved: &ToplevelState,
    ) {
        self.apply_session_restore(state, id, saved);
        self.order_strip_restored(state, id);
    }

    /// The focused window joins the column left of it, which becomes
    /// tabbed and a preset wider.
    #[cfg(test)]
    pub(crate) fn test_build_column(&mut self, state: &mut State) {
        self.consume_or_expel(state, false);
        self.toggle_column_tabbed(state);
        self.cycle_preset(state, 1);
    }

    /// The active strip, column by column.
    #[cfg(test)]
    pub(crate) fn test_strip(&self) -> Vec<Vec<u64>> {
        let columns = self.strip_active_columns();
        columns.into_iter().map(|(_, members)| members).collect()
    }

    /// Where `id` stands in scroll mode.
    fn strip_snapshot(&self, id: u64) -> Option<StripState> {
        if self.strip_floated(id)? {
            return Some(StripState::Floating);
        }
        let window = self.windows.get(&id)?;
        let columns = self.strip_columns_on(&self.strip_key_of(id));
        let (column, tile) = Self::strip_locate(&columns, id)?;
        let (column_id, members) = &columns[column];
        let width = self.strip_column_width(id);
        let small = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        Some(StripState::Column(StripPlace {
            column: small(column),
            tile: small(tile),
            tiles: small(members.len()),
            tabbed: self.strip_tabbed.contains(column_id),
            fullscreen: window.layout == WindowLayout::StripFullscreen,
            proportion: (width.proportion * 1e6).round().clamp(1.0, 1e6) as u32,
            preset: width.preset.map(small),
            fixed: width.fixed,
            full: width.full,
            height: match window.strip_height {
                TileHeight::Auto { weight } => {
                    StripHeight::Auto((weight * 1e3).round().clamp(1.0, 1e6) as u32)
                }
                TileHeight::Fixed(height) => StripHeight::Fixed(height),
            },
        }))
    }

    /// Put `id` back where it stood in scroll mode: into the column of the
    /// windows restored before it that shared one with it, or into a column
    /// of its own with the width that had.
    fn restore_strip_place(&mut self, id: u64, output: Option<&str>, strip: StripState) {
        if self.mode != SessionMode::Scroll {
            return;
        }
        let floated = strip == StripState::Floating;
        if self.strip_floated(id).is_some_and(|is| is != floated) {
            self.set_strip_floating(id, floated);
        }
        let StripState::Column(place) = strip else {
            return;
        };
        if !self.takes_column(id) {
            return;
        }
        let output = self.strip_output_for(output);
        let workspace = |id| self.model.window(id).map(|entry| entry.workspace);
        let joined = self.strip_restored.iter().find_map(|(other, theirs)| {
            let mate = self.windows.get(other)?;
            (*other != id
                && theirs.column == place.column
                && theirs.tile != place.tile
                && theirs.tiles > 1
                && place.tiles > 1
                && !mate.strip_floating
                && mate.strip_output == output
                && workspace(*other) == workspace(id))
            .then_some(mate.strip_column)
        });
        let column = match joined {
            Some(column) => column,
            None => {
                // Not one it already shares with a window of this session.
                let column = self.alloc_strip_column();
                let width = ColumnWidth {
                    proportion: f64::from(place.proportion) / 1e6,
                    awaits_client: false,
                    preset: place.preset.map(|preset| preset as usize),
                    fixed: place.fixed,
                    full: place.full,
                    own_sets: 0,
                };
                self.strip_widths.insert(column, width);
                if place.tabbed {
                    self.strip_tabbed.insert(column);
                }
                column
            }
        };
        let Some(window) = self.windows.get_mut(&id) else {
            return;
        };
        window.strip_column = column;
        window.strip_output = output;
        window.strip_height = match place.height {
            StripHeight::Auto(weight) => TileHeight::Auto {
                weight: f64::from(weight) / 1e3,
            },
            StripHeight::Fixed(height) => TileHeight::Fixed(height),
        };
        self.strip_restored.insert(id, place);
    }

    /// Apps start in any order: put a restored window left of or above the
    /// restored windows that were right of or below it. Other windows stay
    /// where they are.
    fn order_strip_restored(&mut self, state: &mut State, id: u64) {
        let Some(place) = self.strip_restored.get(&id).copied() else {
            return;
        };
        if !self.takes_column(id) {
            return;
        }
        let key = self.strip_key_of(id);
        let rank = |place: &StripPlace| (place.column, place.tile);
        self.stacking.retain(|other| *other != id);
        let peers = || {
            self.stacking
                .iter()
                .enumerate()
                .filter_map(|(slot, other)| {
                    let theirs = self.strip_restored.get(other)?;
                    (self.strip_key_of(*other) == key).then_some((slot, rank(theirs)))
                })
        };
        let slot = peers()
            .find(|(_, theirs)| *theirs > rank(&place))
            .map(|(slot, _)| slot)
            .or_else(|| peers().last().map(|(slot, _)| slot + 1))
            .unwrap_or(self.stacking.len());
        self.stacking.insert(slot, id);
        self.keep_above_on_top();
        self.relayout_strip(state);
        if place.fullscreen {
            self.set_fullscreen(state, id, true);
        }
    }

    /// The end of the session closes windows one by one, and each that goes
    /// moves the columns after it: record every window session while they
    /// all still stand, and nothing after that.
    fn freeze_window_sessions(&mut self, state: &mut State, ending: bool) {
        if ending && !self.sessions_frozen {
            self.save_window_sessions(state);
        }
        self.sessions_frozen = ending;
    }

    /// Put a window back as its session remembers it (Mutter's
    /// `meta_wayland_xdg_session_state_restore_window`): its workspace
    /// first, then its floating rectangle (on its saved output while that
    /// is connected, else moved wholly onto one:
    /// [`crate::xdg_session::constrain_restored`]), then its state.
    /// Minimized is not restored: Mutter 51's parser never reads it back.
    fn apply_session_restore(&mut self, state: &mut State, id: u64, saved: &ToplevelState) {
        if self.is_launcher(id) {
            return;
        }
        self.set_open_rule(id, OpenRule::Done);
        if let Ok(workspace) = u32::try_from(saved.workspace) {
            self.model.update(
                id,
                WindowUpdate {
                    workspace: Some(workspace),
                    ..Default::default()
                },
            );
            self.note_sent_move(id);
        }
        let floating = saved.floating_rect.map(|rect| {
            crate::xdg_session::constrain_restored(
                &state.outputs,
                crate::xdg_session::follow_output(&state.outputs, rect, saved),
                saved.output.as_deref(),
                WORK_AREA_TOP,
            )
        });
        if let (Some(rect), Some(window)) = (floating, self.windows.get_mut(&id)) {
            window.geometry = rect;
            window.unplaced = false;
            if let Some(opening) = self.opening.get_mut(&id) {
                opening.restored = true;
            }
        }
        if let Some(strip) = saved.strip {
            self.restore_strip_place(id, saved.output.as_deref(), strip);
        }
        match saved.state {
            WindowState::None | WindowState::Floating => {}
            WindowState::Maximized => {
                self.set_maximized(state, id, true);
            }
            WindowState::TiledLeft => {
                self.set_tiled(state, id, TileSide::Left);
            }
            WindowState::TiledRight => {
                self.set_tiled(state, id, TileSide::Right);
            }
            WindowState::TiledTopLeft => {
                self.set_tiled(state, id, TileSide::TopLeft);
            }
            WindowState::TiledTopRight => {
                self.set_tiled(state, id, TileSide::TopRight);
            }
            WindowState::TiledBottomLeft => {
                self.set_tiled(state, id, TileSide::BottomLeft);
            }
            WindowState::TiledBottomRight => {
                self.set_tiled(state, id, TileSide::BottomRight);
            }
            WindowState::Fullscreen => {
                self.set_fullscreen(state, id, true);
            }
        }
        eprintln!(
            "tuna-compositor: window {id} restored from its session ({:?})",
            saved.state
        );
    }

    /// Restores asked for windows already mapped (the client created the
    /// toplevel, then asked before its first commit).
    fn apply_mapped_session_restores(&mut self, state: &mut State) {
        let index = &self.surface_index;
        let ready = state
            .window_sessions
            .take_mapped_restores(|surface| index.contains_key(surface));
        for restore in ready {
            let Some(id) = self.surface_index.get(&restore.surface).copied() else {
                continue;
            };
            restore.announce();
            self.return_from_rule_output(state, id);
            self.apply_session_restore(state, id, &restore.state);
            self.order_strip_restored(state, id);
            let focused = self.model.focused() == Some(id);
            self.configure(id, focused);
        }
    }

    /// Record every window in a session and write the store now: the
    /// compositor is exiting. Mutter's display unmanages (and so
    /// records) every window before its context saves synchronously.
    /// Returns how many windows were still open in a session.
    pub fn save_window_sessions(&self, state: &mut State) -> usize {
        if self.sessions_frozen {
            state.window_sessions.save_now();
            return 0;
        }
        let outputs = &state.outputs;
        let recorded = state.window_sessions.record_all(|surface| {
            self.surface_index
                .get(surface)
                .and_then(|id| self.session_snapshot(outputs, *id))
        });
        state.window_sessions.save_now();
        recorded
    }

    /// Next cascaded floating geometry.
    fn cascade_geometry(&mut self) -> Rectangle<i32, Logical> {
        let offset = self.cascade % 320;
        self.cascade = self.cascade.wrapping_add(CASCADE_STEP);
        Rectangle {
            loc: (offset, offset).into(),
            size: (DEFAULT_WIDTH, DEFAULT_HEIGHT).into(),
        }
    }

    /// Model insert on the active workspace. Returns the model id.
    fn insert_managed(&mut self, title: &str, app_id: Option<&str>) -> u64 {
        self.insert_managed_skipped(title, app_id, false)
    }

    fn insert_managed_skipped(
        &mut self,
        title: &str,
        app_id: Option<&str>,
        skip_taskbar: bool,
    ) -> u64 {
        self.model
            .insert_skipped(title, app_id, self.model.active_workspace(), skip_taskbar)
    }

    /// Register one X11 window: same model insert, cascade, configure,
    /// and focus as a native map, with identity from the X11 title and
    /// WM_CLASS. (xwayland feature only.)
    #[cfg(feature = "xwayland")]
    fn map_x11(&mut self, state: &mut State, surface: &X11Surface) -> u64 {
        let (title, app_id) =
            map_x11_identity(&surface.title(), &surface.class(), &surface.instance());
        // mutter's find_startup_sequence_by_wmclass: class or instance.
        let (class, instance) = (surface.class(), surface.instance());
        state
            .startup
            .window_mapped([class.as_str(), instance.as_str()]);
        let window = Window::new_x11_window(surface.clone());
        let id = self.insert_managed(&title, app_id.as_deref());
        self.x11.insert(surface.window_id(), id);
        self.x11.identify(id, surface);
        eprintln!("tuna-compositor: X11 window {id} mapped ({title})");
        // GNOME placement at the size the client asked for: the frame
        // rectangle is that size plus the title bar of its frame, or
        // minus the shadow a client-decorated window draws itself
        // (meta_window_client_rect_to_frame_rect). The X11 window that
        // carries the surface already has both: a frame adopted while
        // the map waited grew around the client.
        let frame = X11Frame::of(surface);
        self.x11.record_frame(id, frame);
        let asked = surface.geometry().size;
        let wanted = (asked.w > 0 && asked.h > 0).then(|| frame.frame_size_in_buffer(asked));
        let always_centered = matches!(
            surface.window_type(),
            Some(WmWindowType::Dialog | WmWindowType::Splash)
        );
        let geometry = self.placement_sized(state, wanted, always_centered);
        let strip_column = self.alloc_strip_column();
        let strip_output =
            self.strip_output_for(state.new_window_output().map(|entry| entry.name.as_str()));
        self.windows.insert(
            id,
            ManagedWindow {
                surface: window,
                geometry,
                layout: WindowLayout::Floating,
                restore: None,
                strip_column,
                strip_output,
                strip_height: TileHeight::AUTO,
                strip_shared: false,
                resize_click: None,
                unplaced: false,
                client_size: None,
                strip_reasserted: None,
                restore_unplaced: false,
                awaits_own_size: false,
                float_drop: None,
                minimized: false,
                windowed_fullscreen: false,
                strip_floating: false,
                float_hidden: false,
                above: false,
                sticky: false,
                scratch_overlay: false,
                x11_parent: None,
                preferred_output: None,
                unconstrained: None,
                security_app_id: None,
                open_rule: OpenRule::Pending,
                sent_moves: 0,
            },
        );
        // Named before it is mapped, so there is no commit to wait for.
        self.opening.insert(
            id,
            Opening {
                committed: true,
                ..Opening::default()
            },
        );
        if let Some(parent) = surface
            .is_transient_for()
            .and_then(|parent| self.x11.id_of(parent))
        {
            self.place_above(parent, id);
        }
        self.float_by_rule(id);
        self.open_on_rule_output(state, id, true);
        self.note_preferred_output(state, id);
        // maybe_automaximize at the size the client asked for.
        if let Some(size) = wanted {
            let target = state
                .new_window_output()
                .map(|entry| Rectangle::new(entry.loc.into(), entry.size));
            let work = Self::placement_work_area(state, target);
            if self.auto_maximizes(id, size, work) {
                self.auto_maximize_now(state, id, size, work);
            }
        }
        self.finish_map(state, id);
        self.sync_x11_urgency(id);
        id
    }

    /// Remove compatibility windows after the server connection is lost.
    /// Native windows keep their model IDs and surfaces across a restart.
    #[cfg(feature = "xwayland")]
    pub fn clear_x11_windows(&mut self, state: &mut State) {
        let ids: Vec<_> = self.x11.ids().collect();
        for id in ids {
            self.unmap(state, id);
        }
        self.x11.clear_waiting_and_frames();
        self.x11.set_server_pid(None);
        self.x11_unmanaged_clear();
        state.x11_events.clear();
    }

    /// Whether a frames client runs (see [`crate::x11_frames`]). While
    /// one does, a window that wants a frame maps once the frame arrived.
    #[cfg(feature = "xwayland")]
    pub fn set_x11_frames_client(&mut self, running: bool) {
        self.x11.set_frames_client(running);
    }

    /// When the longest-waiting X11 window stops waiting for its frame.
    #[cfg(feature = "xwayland")]
    pub fn x11_frame_deadline(&self) -> Option<std::time::Instant> {
        self.x11.earliest_deadline()
    }

    /// Grant a map request and register the window. Outcomes are logged
    /// (id plus granted/refused) so a silent window has a trail.
    #[cfg(feature = "xwayland")]
    fn grant_x11_map(&mut self, state: &mut State, surface: &X11Surface) {
        let id = surface.window_id();
        if !surface.alive() {
            return;
        }
        if surface.set_mapped(true).is_err() {
            eprintln!("tuna-compositor: xwayland: map refused (grant failed) id={id}");
            return;
        }
        eprintln!("tuna-compositor: xwayland: map granted id={id}");
        self.map_x11(state, surface);
    }

    /// Map the windows whose frame arrived, and those that waited long
    /// enough or whose frames client is gone (they map bare).
    #[cfg(feature = "xwayland")]
    fn release_awaited_x11(&mut self, state: &mut State) {
        for surface in self.x11.take_ready(std::time::Instant::now()) {
            self.grant_x11_map(state, &surface);
        }
    }

    /// An X11 window's frame was adopted or lost, or its borders changed
    /// (meta-x11-frame.c `meta_frame_handle_xevent`: the frame rectangle
    /// stays and the window is laid out again). A floating window whose
    /// frame came or went after it mapped keeps its client size instead:
    /// it grows or shrinks by the title bar.
    #[cfg(feature = "xwayland")]
    fn x11_frame_changed(&mut self, xid: u32) {
        let Some(id) = self.x11.id_of(xid) else {
            return;
        };
        let Some(frame) = self
            .windows
            .get(&id)
            .and_then(|window| window.surface.x11_surface())
            .map(X11Frame::of)
        else {
            return;
        };
        let old = self.x11.record_frame(id, frame);
        if old.framed != frame.framed {
            if let Some(window) = self.windows.get_mut(&id) {
                if window.layout == WindowLayout::Floating {
                    window.geometry = frame.reframed(&old, window.geometry);
                } else if let Some(restore) = window.restore.as_mut() {
                    *restore = frame.reframed(&old, *restore);
                }
            }
            // The Wayland surface went with the X11 window that carried
            // it (the bare wrapper or the frame): the seat follows to the
            // new one once Xwayland associates it.
            if self.model.focused() == Some(id) {
                self.focus_awaits_surface = Some(id);
            }
            eprintln!(
                "tuna-compositor: X11 window {id} {}",
                if frame.framed { "framed" } else { "unframed" }
            );
        }
        self.configure(id, self.model.focused() == Some(id));
    }

    /// window-props.c `reload_mwm_hints` and window.c
    /// `meta_window_type_changed`: a mapped window's decoration follows
    /// its Motif hints and type (`meta_window_ensure_frame` or
    /// `meta_window_destroy_frame`).
    #[cfg(feature = "xwayland")]
    fn sync_x11_decoration(&mut self, xid: u32) {
        let Some(surface) = self
            .x11
            .id_of(xid)
            .and_then(|id| self.windows.get(&id))
            .and_then(|window| window.surface.x11_surface())
            .cloned()
        else {
            return;
        };
        let wants = x11_decorated(&surface);
        if wants == surface.needs_frame() {
            return;
        }
        let was_framed = surface.is_framed();
        if surface.set_needs_frame(wants).is_err() {
            eprintln!("tuna-compositor: xwayland: frame request refused id={xid}");
        }
        if surface.is_framed() != was_framed {
            self.x11_frame_changed(xid);
        }
    }

    /// `_NET_WM_MOVERESIZE` from an X11 window or its frame: the drag of
    /// a frame's title bar or edge. As for `xdg_toplevel.move`, only
    /// while the press that started it on this window is still held
    /// (window-x11.c checks the button is pressed before
    /// `meta_window_begin_grab_op`), and from where that press landed:
    /// GTK asks only after its drag threshold, naming the press position
    /// (the message's `x_root`, `y_root`, Mutter's grab anchor), so the
    /// window catches up with the pointer instead of trailing it by the
    /// threshold.
    #[cfg(feature = "xwayland")]
    fn begin_x11_drag(&mut self, state: &mut State, id: u64, edges: Option<u32>) {
        if self.grab.is_some() {
            return;
        }
        let Some(origin) = state
            .seat
            .get_pointer()
            .filter(|pointer| pointer.is_grabbed())
            .and_then(|pointer| pointer.grab_start_data())
            .filter(|start| {
                start.focus.as_ref().map(|(surface, _)| surface)
                    == self
                        .windows
                        .get(&id)
                        .and_then(|window| window.surface.wl_surface())
                        .as_deref()
            })
            .map(|start| start.location)
        else {
            return;
        };
        match edges {
            Some(edges) => self.begin_resize_from(state, id, edges, origin),
            None => self.begin_move_from(state, id, origin),
        }
        self.grab_motion(state, self.pointer_pos);
    }

    /// Keep each X11 window where its window is. Mutter moves the X11
    /// window with every move of a window
    /// (`meta_window_x11_move_resize_internal`); here a move changes only
    /// the model rectangle (an interactive drag, a keyboard move, a
    /// placement), which is all a native window needs. An X11 client
    /// works in root coordinates: it places its menus by them, and the
    /// frame's header bar names them in `_NET_WM_MOVERESIZE` and
    /// `_GTK_SHOW_WINDOW_MENU`. A change of size is configured where it
    /// is decided.
    #[cfg(feature = "xwayland")]
    fn sync_x11_positions(&self) {
        for (id, window) in &self.windows {
            let WindowSurface::X11(surface) = window.surface.underlying_surface() else {
                continue;
            };
            if surface.is_override_redirect() {
                continue;
            }
            let buffer = X11Frame::of(surface).buffer_rect(window.geometry);
            let current = surface.geometry();
            if current.size == buffer.size
                && current.loc != buffer.loc
                && surface.configure(Some(buffer)).is_err()
            {
                eprintln!("tuna-compositor: window {id} X11 move refused");
            }
        }
    }

    /// Give each X11 window's surface the window geometry an xdg client
    /// sets itself: the frame rectangle inside the buffer, which is
    /// larger by the shadow of the frame window (or of a client-decorated
    /// window). Rendering, hit-testing and popups place every window's
    /// surface by that geometry ([`crate::popup::surface_origin`],
    /// [`committed_size`]), so X11 windows need no path of their own.
    /// Nothing else writes this state on Xwayland's surfaces; a commit
    /// copies the pending value over the current one, so both are set.
    #[cfg(feature = "xwayland")]
    fn sync_x11_window_geometry(&self) {
        for window in self.windows.values() {
            let WindowSurface::X11(surface) = window.surface.underlying_surface() else {
                continue;
            };
            let Some(wl) = surface.wl_surface() else {
                continue;
            };
            let Some(buffer) =
                smithay::backend::renderer::utils::with_renderer_surface_state(&wl, |s| {
                    s.surface_size()
                })
                .flatten()
            else {
                continue;
            };
            let geometry = X11Frame::of(surface).window_geometry(buffer);
            with_states(&wl, |states| {
                let mut cached = states
                    .cached_state
                    .get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
                if cached.current().geometry != geometry {
                    cached.current().geometry = geometry;
                    cached.pending().geometry = geometry;
                }
            });
        }
    }

    /// Drain queued X11 manager events: map/unmap/size and identity
    /// updates, frame changes, and the maximize/fullscreen/minimize/
    /// move/resize/close/menu requests of a window or its frame, all on
    /// the one manager call path. (xwayland feature only.)
    #[cfg(feature = "xwayland")]
    fn drain_x11_events(&mut self, state: &mut State) {
        for event in state.take_x11_events() {
            match event {
                X11ManagerEvent::MapRequest(surface) => {
                    let xid = surface.window_id();
                    if self.x11.contains(xid) || self.x11.is_waiting(xid) {
                        continue;
                    }
                    // meta_window_x11_new: a decorated window asks for its
                    // frame (meta_window_ensure_frame) and shows once the
                    // frames client answered. Without a frames client
                    // nobody answers and the window maps bare at once.
                    let wants = x11_decorated(&surface);
                    if surface.set_needs_frame(wants).is_err() {
                        eprintln!("tuna-compositor: xwayland: frame request refused id={xid}");
                    }
                    if self.x11.map_must_wait(wants, surface.is_framed()) {
                        self.x11
                            .queue_map(*surface, std::time::Instant::now() + X11_FRAME_WAIT);
                        continue;
                    }
                    self.grant_x11_map(state, &surface);
                }
                X11ManagerEvent::Unmapped(id) | X11ManagerEvent::Destroyed(id) => {
                    self.x11.drop_waiting(id);
                    self.x11_unmanaged_gone(id);
                    if let Some(model) = self.x11.id_of(id) {
                        self.unmap(state, model);
                    }
                }
                X11ManagerEvent::ConfigureRequest {
                    id,
                    surface,
                    width,
                    height,
                } => {
                    let Some(model) = self.x11.id_of(id) else {
                        // A toolkit can request its real size before MapRequest.
                        // Dropping it leaves the initial X geometry unchanged;
                        // map_x11 would then advertise that placeholder back.
                        // It asks for its own window's size: a frame adopted
                        // already keeps its borders around it.
                        let frame = X11Frame::of(&surface);
                        let mut geometry = surface.geometry();
                        geometry.size = frame.buffer_size_for_client(requested_x11_size(
                            frame.client_size_in_buffer(geometry.size),
                            width,
                            height,
                        ));
                        if surface.configure(Some(geometry)).is_err() {
                            eprintln!("tuna-compositor: pre-map X11 configure refused id={id}");
                        }
                        continue;
                    };
                    if let Some(window) = self.windows.get_mut(&model) {
                        // The client asks for its own window's size: the
                        // frame rectangle is that plus the title bar.
                        let frame = X11Frame::of(&surface);
                        let client = requested_x11_size(
                            frame.client_size(window.geometry.size),
                            width,
                            height,
                        );
                        window.geometry.size = frame.frame_size_for_client(client);
                    }
                    self.configure(model, self.model.focused() == Some(model));
                }
                X11ManagerEvent::Property(id) => {
                    self.sync_x11_decoration(id);
                    let pair = self.x11.id_of(id).and_then(|model| {
                        self.windows.get(&model).and_then(|window| {
                            window.surface.x11_surface().map(|surface| {
                                (
                                    model,
                                    map_x11_identity(
                                        &surface.title(),
                                        &surface.class(),
                                        &surface.instance(),
                                    ),
                                )
                            })
                        })
                    });
                    if let Some((model, (title, app_id))) = pair {
                        self.model.update(
                            model,
                            WindowUpdate {
                                title: Some(title),
                                app_id: Some(app_id),
                                ..Default::default()
                            },
                        );
                        self.move_to_named_workspace(state, model);
                        self.sync_scratch_overlay(state, model);
                    }
                    // reload_wm_hints → meta_window_set_urgent.
                    if let Some(model) = self.x11.id_of(id) {
                        self.sync_x11_urgency(model);
                    }
                }
                X11ManagerEvent::Activate(id, source, _time) => {
                    self.x11_activate_request(state, id, source);
                }
                X11ManagerEvent::DemandsAttention(id, demands) => {
                    self.x11_demands_attention_request(id, demands);
                }
                X11ManagerEvent::Maximize(id, on) => {
                    if let Some(model) = self.x11.id_of(id) {
                        self.set_maximized(state, model, on);
                    }
                }
                X11ManagerEvent::Fullscreen(id, on) => {
                    if let Some(model) = self.x11.id_of(id) {
                        self.set_fullscreen(state, model, on);
                    }
                }
                X11ManagerEvent::Move(id) => {
                    if let Some(model) = self.x11.id_of(id) {
                        self.begin_x11_drag(state, model, None);
                    }
                }
                X11ManagerEvent::Resize(id, edge) => {
                    if let Some(model) = self.x11.id_of(id) {
                        self.begin_x11_drag(state, model, Some(x11_resize_edges(edge)));
                    }
                }
                X11ManagerEvent::Minimize(id) => {
                    if let Some(model) = self.x11.id_of(id) {
                        self.minimize(state, model);
                    }
                }
                X11ManagerEvent::Pong(id) => {
                    if let Some(model) = self.x11.id_of(id) {
                        self.x11_pong(model);
                    }
                }
                X11ManagerEvent::Close(id) => {
                    if let Some(model) = self.x11.id_of(id) {
                        self.close_window(model);
                    }
                }
                X11ManagerEvent::Menu(id, x, y) => {
                    // window-x11.c _GTK_SHOW_WINDOW_MENU: the shell's
                    // window menu at the pointer, as for a native window.
                    if let Some(model) = self.x11.id_of(id) {
                        self.menu_requests.push((model, x, y));
                    }
                }
                X11ManagerEvent::FrameChanged(id) => self.x11_frame_changed(id),
                X11ManagerEvent::UnmanagedMapped(surface) => self.x11_unmanaged_mapped(*surface),
                X11ManagerEvent::UnmanagedConfigured(id, above) => {
                    self.x11_unmanaged_configured(id, above);
                }
                // Mutter 51 `notify_bell` (src/x11/events.c): the window
                // the bell names, else the focused X11 window when Mutter
                // frames it (no client-side decorations through Motif
                // hints); `meta_bell_notify` then applies the one policy.
                X11ManagerEvent::Bell { window, time } => {
                    if !state.protocols.bell.admit_x11(time) {
                        continue;
                    }
                    let target = window.and_then(|xid| self.x11.id_of(xid)).or_else(|| {
                        self.model.focused().filter(|id| {
                            self.windows
                                .get(id)
                                .and_then(|w| w.surface.x11_surface())
                                .is_some_and(|s| !s.is_decorated() && !s.is_override_redirect())
                        })
                    });
                    let surface = target.and_then(|id| self.surface_of(id));
                    state.protocols.bell.ring(surface);
                }
            }
        }
        self.release_awaited_x11(state);
    }

    /// Give the seat to a window that was focused before it had a
    /// surface (an X11 window mapped before association), once the
    /// surface exists. Only that case: re-asserting the model focus on
    /// every tick would take keyboard focus back from popup grabs and
    /// panel menus. (xwayland feature only.)
    #[cfg(feature = "xwayland")]
    fn sync_seat_focus(&mut self, state: &mut State) {
        let Some(id) = self.focus_awaits_surface else {
            return;
        };
        if self.model.focused() != Some(id) || !self.windows.contains_key(&id) {
            self.focus_awaits_surface = None;
            return;
        }
        if self.overview_open || self.overview_held.is_some() {
            return;
        }
        let ready = self
            .windows
            .get(&id)
            .and_then(|window| window.surface.wl_surface())
            .is_some();
        if ready {
            self.apply_focus(state, Some(id));
        }
    }

    /// Stack a transient directly above its parent and center it
    /// there, so dialogs open over (and with focus over) the window
    /// that spawned them. Parentless windows and orphans keep their
    /// cascaded geometry and stacking slot.
    fn place_transient(&mut self, surface: &ToplevelSurface, id: u64) {
        let _ = surface;
        let Some(parent_id) = self.transient_parent(id) else {
            return;
        };
        self.place_above(parent_id, id);
    }

    /// Stack `id` directly above its parent and center it there, so
    /// dialogs open over (and with focus over) the window that
    /// spawned them. Self-parents, parentless windows, and orphans
    /// keep their cascaded geometry and stacking slot.
    fn place_above(&mut self, parent_id: u64, id: u64) {
        if parent_id == id {
            return;
        }
        self.stacking.retain(|other| *other != id);
        let pos = self
            .stacking
            .iter()
            .position(|other| *other == parent_id)
            .map(|i| i + 1)
            .unwrap_or(self.stacking.len());
        self.stacking.insert(pos.min(self.stacking.len()), id);
        if let Some(parent_geo) = self.geometry(parent_id) {
            if let Some(window) = self.windows.get_mut(&id) {
                let size = window.geometry.size;
                let x = parent_geo.loc.x + (parent_geo.size.w - size.w) / 2;
                let y = parent_geo.loc.y + (parent_geo.size.h - size.h) / 2;
                window.geometry.loc = (x, y).into();
            }
        }
    }

    /// Remove one window from the model and the index. Focus falls back
    /// to the topmost remaining window, if any. In scroll mode the
    /// remaining columns close ranks behind it.
    fn unmap(&mut self, state: &mut State, id: u64) {
        self.opening.remove(&id);
        if crate::window_memory::ending() {
            self.keep_last_windows(&state.outputs);
        }
        // Its window session keeps the window's last state (Mutter
        // records it when the window is unmanaged).
        if let Some(surface) = self
            .windows
            .get(&id)
            .filter(|window| {
                matches!(
                    window.surface.underlying_surface(),
                    WindowSurface::Wayland(_)
                )
            })
            .and_then(|window| window.surface.wl_surface())
            .map(|surface| surface.into_owned())
        {
            if state.window_sessions.is_bound(&surface) {
                self.freeze_window_sessions(state, crate::window_memory::ending());
                let snapshot = (!self.sessions_frozen)
                    .then(|| self.session_snapshot(&state.outputs, id))
                    .flatten();
                state.window_sessions.record_unmapped(&surface, snapshot);
            }
        }
        if let Some(entry) = self.model.window(id) {
            let dialog_or_splash = self.windows.get(&id).is_some_and(|window| {
                match window.surface.underlying_surface() {
                    WindowSurface::Wayland(top) => {
                        read_modal(top)
                            || self.transient_parent(id).is_some()
                            || state.closed_toplevel_parents.contains_key(top.wl_surface())
                    }
                    #[cfg(feature = "xwayland")]
                    WindowSurface::X11(surface) => matches!(
                        surface.window_type(),
                        Some(WmWindowType::Dialog | WmWindowType::Splash)
                    ),
                }
            });
            self.workspace_tracker.window_removed(
                entry.workspace,
                dialog_or_splash,
                std::time::Instant::now(),
            );
        }
        let was_launcher = self.is_launcher(id);
        let return_parent = self
            .windows
            .get(&id)
            .and_then(|w| {
                w.x11_parent.or_else(|| {
                    let surface = w.surface.wl_surface()?;
                    let parent = state.closed_toplevel_parents.get(surface.as_ref())?;
                    self.surface_index.get(parent).copied()
                })
            })
            .filter(|parent| {
                self.model.focused() == Some(id)
                    && self
                        .windows
                        .get(parent)
                        .is_some_and(|window| window.surface.alive())
            });
        self.partial_maximized.remove(&id);
        self.maximize_requested.remove(&id);
        for hidden in self.showing_desktop.values_mut() {
            hidden.retain(|w| *w != id);
        }
        self.strip_restored.remove(&id);
        self.remember_column_width(state, id);
        if let Some(window) = self.windows.remove(&id) {
            if *WINDOW_TRACE {
                eprintln!("tuna-compositor: window {id} unmapped");
            }
            match window.surface.underlying_surface() {
                WindowSurface::Wayland(toplevel) => {
                    self.surface_index.remove(toplevel.wl_surface());
                }
                #[cfg(feature = "xwayland")]
                WindowSurface::X11(surface) => {
                    self.x11.forget(surface.window_id(), id);
                    state.window_icons.remove_cache(&format!("x11:{id}"));
                }
            }
        }
        self.stacking.retain(|other| *other != id);
        self.scroll_dialogs.remove(&id);
        self.mosaic_land(id);
        self.settle_strip_columns();
        self.focus_history.retain(|other| *other != id);
        let was_selected = self.strip_preview.first() == Some(&id);
        self.strip_preview.retain(|other| *other != id);
        self.denied_focus.remove(&id);
        self.icon_geometries.remove(&id);
        // An unmanaged window drops its auto-raise and pointer-rest check,
        // and stops being the pointer window: the next repick crosses into
        // whatever lies beneath.
        if self.auto_raise.is_some_and(|(pending, _)| pending == id) {
            self.auto_raise = None;
        }
        if self
            .pointer_rest
            .is_some_and(|rest| rest.window == Some(id))
        {
            self.pointer_rest = None;
        }
        if self.pointer_window == Some(Some(id)) {
            self.pointer_window = None;
        }
        self.model.remove(id);
        self.forget_attention(id);
        if self
            .grab
            .and_then(Self::strip_grab_owner)
            .or(self.strip_touch.map(|touch| touch.owner))
            .is_some_and(|owner| owner.id == id)
        {
            self.cancel_strip_pointer(state);
        }
        for window in self.windows.values_mut() {
            if window.x11_parent == Some(id) {
                window.x11_parent = None;
            }
        }
        let visible: HashSet<_> = self
            .visible_entries()
            .into_iter()
            .map(|(id, _, _)| id)
            .collect();
        let fallback = return_parent
            .filter(|id| visible.contains(id))
            .or_else(|| self.model.focused().filter(|id| visible.contains(id)))
            .or_else(|| {
                self.strip_recent()
                    .find(|id| visible.contains(id) && !self.is_launcher(*id))
            })
            .or_else(|| {
                self.stacking
                    .iter()
                    .rev()
                    .copied()
                    .find(|id| visible.contains(id) && !self.is_launcher(*id))
            })
            .or_else(|| {
                self.stacking
                    .iter()
                    .rev()
                    .copied()
                    .find(|id| visible.contains(id))
            });
        let focus_fallback = |manager: &mut Self, state: &mut State| {
            if state.shell_menu_open() {
                manager.focus_raise_keeping_grab(state, fallback, true);
            } else {
                manager.apply_focus(state, fallback);
            }
        };
        if was_launcher {
            self.keeping_focused_output(state, focus_fallback);
        } else {
            focus_fallback(self, state);
        }
        if self.mode == SessionMode::Scroll {
            if was_selected {
                self.follow_focus(state);
            }
            self.relayout_strip(state);
        }
    }

    /// Apply queued client window-state requests (maximize, unmaximize,
    /// fullscreen, unfullscreen). Unknown or already-gone surfaces are
    /// dropped: a client that asked and vanished needs nothing.
    fn drain_window_requests(&mut self, state: &mut State) {
        for (wl, request) in state.take_window_requests() {
            let Some(id) = self.surface_index.get(&wl).copied() else {
                continue;
            };
            match request {
                WindowRequest::Maximize => {
                    self.set_maximized(state, id, true);
                }
                WindowRequest::Unmaximize => {
                    self.set_maximized(state, id, false);
                }
                WindowRequest::Fullscreen(output) => {
                    self.set_fullscreen_on(state, id, output.as_deref());
                }
                WindowRequest::Unfullscreen => {
                    self.set_fullscreen(state, id, false);
                }
                WindowRequest::Move(serial, origin) if self.grab.is_none() => {
                    if let Some(slot) = state.touch_press(serial).map(|press| press.slot) {
                        self.begin_touch_grab(state, slot, |manager, state| {
                            // A strip move is owned by a button: a finger
                            // counts as the left one.
                            let button = Some(crate::focus_policy::BUTTON_LEFT);
                            manager.begin_move_owned(state, id, origin, button);
                        });
                    } else if state.seat.get_pointer().is_some_and(|p| p.has_grab(serial)) {
                        self.begin_move_from(state, id, origin);
                        self.grab_motion(state, self.pointer_pos);
                    }
                }
                WindowRequest::Resize(edges, serial, origin) if self.grab.is_none() => {
                    if let Some(slot) = state.touch_press(serial).map(|press| press.slot) {
                        self.begin_touch_grab(state, slot, |manager, state| {
                            manager.begin_resize_owned(state, id, edges, origin, None);
                        });
                    } else if state.seat.get_pointer().is_some_and(|p| p.has_grab(serial)) {
                        self.begin_resize_from(state, id, edges, origin);
                        self.grab_motion(state, self.pointer_pos);
                    }
                }
                WindowRequest::Move(..) | WindowRequest::Resize(..) => {}
                WindowRequest::Activate(asked) => {
                    if self.is_launcher(id) {
                        let active = self.model.active_workspace();
                        if self.model.window(id).is_some_and(|w| w.workspace != active) {
                            self.model.update(
                                id,
                                WindowUpdate {
                                    workspace: Some(active),
                                    ..Default::default()
                                },
                            );
                        }
                        if !self.windows.get(&id).is_some_and(|w| w.unplaced) {
                            self.center_launcher(state, id);
                        }
                        self.activate(state, Some(id), true);
                    } else if self.is_sent_launch_activation(id, asked) {
                        self.set_demands_attention(id);
                    } else {
                        // xdg-activation is META_CLIENT_TYPE_APPLICATION:
                        // Mutter raises it only with raise-on-click.
                        self.activate_for_client(state, id);
                    }
                }
                WindowRequest::DemandAttention => {
                    self.set_demands_attention(id);
                }
                WindowRequest::Minimize => {
                    self.minimize(state, id);
                }
                WindowRequest::Menu(x, y) => {
                    // Relative to the surface (Mutter adds it to the
                    // buffer origin), not the window geometry: GTK's
                    // shadow margin is part of it.
                    let local = Point::from((f64::from(x), f64::from(y)));
                    if let Some(at) = self.surface_point(id, &wl, local) {
                        let at = at.to_i32_round();
                        self.menu_requests.push((id, at.x, at.y));
                    }
                }
            }
        }
    }

    /// Copy the client's current title into the model entry. An app id
    /// first set after the window mapped ends that app's launch (#1193)
    /// and may still choose its workspace (`open-on-workspace`).
    fn sync_title(&mut self, state: &mut State, id: u64, surface: &ToplevelSurface) {
        let title = read_title(surface);
        let app_id = Some(read_app_id(surface));
        let mut named = false;
        if let Some(Some(new)) = &app_id {
            if self
                .model
                .window(id)
                .is_some_and(|entry| entry.app_id.is_none())
            {
                state.startup.window_mapped([new.as_str()]);
                named = true;
            }
        }
        if title.is_some() || app_id != Some(None) {
            self.model.update(
                id,
                WindowUpdate {
                    title,
                    app_id,
                    ..Default::default()
                },
            );
            self.sync_scratch_overlay(state, id);
        }
        // A window that has made its first commit settles after the session
        // restores, which win ([`Self::reconcile`]).
        let settles_later = self
            .opening
            .get(&id)
            .is_some_and(|opening| opening.committed);
        if named && !settles_later {
            self.move_to_named_workspace(state, id);
        }
    }

    /// Focus a window: model focus, keyboard focus, pointer-adjacent
    /// activation flags, and configure round-trips. `None` unfocuses.
    /// The window rises to the top of the stacking order: this is the
    /// shell's activation, which Mutter's `meta_window_activate` raises
    /// as a pager whatever `raise-on-click` says.
    pub fn focus(&mut self, state: &mut State, id: Option<u64>) -> bool {
        self.activate(state, id, true)
    }

    /// Activation (`meta_window_activate_full`): raised when `raise`, and
    /// in sloppy or mouse mode the new focus turns sticky.
    fn activate(&mut self, state: &mut State, id: Option<u64>, raise: bool) -> bool {
        if let Some(id) = id {
            if !self.windows.contains_key(&id) {
                return false;
            }
        }
        // Also when it has focus already, or the overview parks it.
        if let Some(id) = id {
            self.focus_output_of(id);
        }
        // While the overview holds keyboard focus, an explicit choice
        // (a preview pick, a dash or search activation) becomes the
        // window restored when it closes, instead of losing to the
        // window that was focused before it opened.
        if self.overview_held.is_some() {
            self.focus_parked(id);
        } else {
            self.apply_focus_raise(state, id, raise);
            // Activating the window a strip navigation began on moves no
            // focus, but chooses it over the selected one.
            self.cancel_strip_preview(state);
        }
        // The activated window survives the restack under a stationary
        // pointer (an overview pick, Alt+Tab).
        self.stick_focus(id);
        // meta_window_activate_full ends with meta_window_check_alive.
        if let Some(id) = id {
            self.check_alive(id);
        }
        true
    }

    /// meta_display_maybe_update_sticky_mouse_focus: in sloppy or mouse
    /// mode the focus on `id` holds against what comes under a stationary
    /// pointer, until the pointer moves.
    fn stick_focus(&mut self, id: Option<u64>) {
        self.sticky_focus = (self.focus_policy.mode.follows_pointer() && id.is_some())
            .then_some(StickyFocus { distance: 0.0 });
    }

    /// Whether `id` is a modal dialog of another window, as focus treats
    /// one ([`Self::modal_target`]): Mutter's attached dialogs.
    fn is_modal_dialog(&self, id: u64) -> bool {
        let Some(w) = self.windows.get(&id) else {
            return false;
        };
        let modal = w.x11_parent.is_some()
            || match w.surface.underlying_surface() {
                WindowSurface::Wayland(toplevel) => read_modal(toplevel),
                #[cfg(feature = "xwayland")]
                WindowSurface::X11(_) => false,
            };
        modal && self.transient_parent(id).is_some()
    }

    /// The window a modal dialog `id` attaches to, through any modal
    /// dialogs between (workspace.js gives an attached dialog to the
    /// preview of its root parent); `None` when `id` is no modal dialog.
    pub fn attached_dialog_root(&self, id: u64) -> Option<u64> {
        let mut current = id;
        // Bounded: a parent cycle a client builds cannot spin here.
        for _ in 0..8 {
            if !self.is_modal_dialog(current) {
                return (current != id).then_some(current);
            }
            current = self.transient_parent(current)?;
        }
        None
    }

    /// The window focus lands on when `id` is asked for: its mapped
    /// modal dialog (that dialog's own, in turn), else `id` itself.
    fn modal_target(&self, mut id: u64) -> u64 {
        // Bounded: a parent cycle a client builds cannot spin here.
        for _ in 0..8 {
            if !self.windows.contains_key(&id) {
                break;
            }
            let dialog = self.stacking.iter().rev().copied().find(|child| {
                if *child == id {
                    return false;
                }
                let Some(w) = self.windows.get(child) else {
                    return false;
                };
                let modal = w.x11_parent.is_some()
                    || match w.surface.underlying_surface() {
                        WindowSurface::Wayland(toplevel) => read_modal(toplevel),
                        #[cfg(feature = "xwayland")]
                        WindowSurface::X11(_) => false,
                    };
                !w.minimized && modal && self.transient_parent(*child) == Some(id)
            });
            match dialog {
                Some(child) => id = child,
                None => break,
            }
        }
        id
    }

    /// Focus while the overview holds the keyboard: the window is the
    /// one restored on close, rises, and takes the activated look.
    fn focus_parked(&mut self, id: Option<u64>) {
        let id = id.map(|id| self.activation_target(id));
        self.pre_overview_focus = id;
        if let Some(id) = id {
            self.remember_focus(id);
            if self.mode == SessionMode::Gnome {
                self.raise_family(id);
            }
        }
        if self.overview_activated != id {
            if let Some(old) = self.overview_activated {
                self.deactivate(old);
            }
            if let Some(id) = id {
                self.configure(id, true);
            }
            self.overview_activated = id;
            self.activated = id;
        }
    }

    fn remember_focus(&mut self, id: u64) {
        if self.is_launcher(id) {
            return;
        }
        if self.focus_history.first() == Some(&id) {
            return;
        }
        self.focus_history.retain(|other| *other != id);
        self.focus_history.insert(0, id);
    }

    fn apply_focus(&mut self, state: &mut State, id: Option<u64>) {
        self.apply_focus_raise(state, id, true);
    }

    /// Focus, raising the floating stack only when `raise` (GNOME's
    /// `raise-on-click` and pointer focus focus without raising).
    fn apply_focus_raise(&mut self, state: &mut State, id: Option<u64>, raise: bool) {
        // When a launcher loses focus without another target window taking
        // over, focus returns to the previous window without raising (#1686).
        if id.is_none()
            && !self.session_locked
            && !self.overview_open
            && self
                .model
                .focused()
                .is_some_and(|prev| self.is_launcher(prev))
        {
            if let Some(previous) = self.previous_visible_window() {
                self.keeping_focused_output(state, |manager, state| {
                    manager.apply_focus_raise(state, Some(previous), false);
                });
                return;
            }
        }
        // Focus moving to another window (Alt+Tab, a strip key, a click
        // through to another window, an activation) ends a popup grab
        // with its popups, as the popover's own window losing focus
        // closes it in GNOME: else the grab outlives the popover it was
        // for and swallows the next click (#1677). Focus staying on the
        // popups' own window (a reassertion) keeps them.
        let target = id.map(|id| self.activation_target(id));
        if target != self.model.focused() && state.popup_grab_active() {
            let surface = target
                .and_then(|id| self.windows.get(&id))
                .and_then(|window| window.surface.wl_surface())
                .map(|surface| surface.into_owned());
            if surface.is_none() || state.popup_grab_root() != surface {
                state.dismiss_popup_grab();
            }
        }
        self.focus_raise_keeping_grab(state, id, raise);
    }

    /// `apply_focus_raise` without ending a live popup grab: a window
    /// mapping under an open menu, which Mutter's focus-stealing
    /// prevention would mostly leave unfocused, must not close it.
    fn focus_raise_keeping_grab(&mut self, state: &mut State, id: Option<u64>, raise: bool) {
        // GNOME attaches modal dialogs to their parent: the parent
        // cannot take focus from its dialog (xdg-dialog, #89).
        let id = id.map(|id| self.activation_target(id));
        let previous = self.model.focused();
        // Focus moving by any other route ends a strip navigation; the
        // focused window being reasserted does not.
        if previous != id || self.activated != id {
            self.strip_preview.clear();
        }
        self.model.set_focused(id);
        // Gaining focus moves the focused output; a reassertion does not.
        if let Some(id) = id.filter(|id| self.activated != Some(*id)) {
            self.focus_output_of(id);
        }
        self.sync_focused_output(state);
        // meta_display_set_input_focus drops another window's auto-raise.
        if self
            .auto_raise
            .is_some_and(|(pending, _)| Some(pending) != id)
        {
            self.auto_raise = None;
        }
        if let Some(id) = id {
            self.remember_focus(id);
            // meta_window_focus: a window that takes focus no longer
            // demands attention.
            self.unset_demands_attention(id);
        }
        // Shell activation may set model focus before this manager runs.
        // Compare the last applied activation too, so Alt+Tab follows the
        // selected column while ordinary reassertion preserves wheel panning.
        if self.mode == SessionMode::Scroll
            && id.is_some_and(|id| !self.is_launcher(id))
            && (previous != id || self.activated != id)
        {
            self.follow_focus(state);
            self.relayout_strip(state);
        }
        if let Some(id) = id {
            // Activation ends show-desktop on its workspace (mutter), except
            // for a launcher opening over the desktop (#1686).
            if !self.is_launcher(id) {
                self.end_show_desktop_for(id);
            }
            // Activating a hidden window brings it back (GNOME).
            if let Some(window) = self.windows.get_mut(&id) {
                window.minimized = false;
                window.float_hidden = false;
            }
            // Floating stacks raise focus to the top; the strip keeps
            // column order independent of focus (niri shape), so focus
            // never reorders in scroll mode.
            if raise && self.mode == SessionMode::Scroll {
                self.raise_over_strip(id);
            } else if raise {
                self.raise_family(id);
            }
        }
        let serial = SERIAL_COUNTER.next_serial();
        for old in [previous, self.activated.take()].into_iter().flatten() {
            if Some(old) != id {
                self.deactivate(old);
            }
        }
        // The lock owns the seat: keep the choice in the model and let
        // `unlock_input` hand the keyboard over. So does an open shell
        // menu, as gnome-shell's modal grab does: its surface losing the
        // keyboard would close it. The grab's end hands it over.
        // A layer surface holding the keyboard exclusively (the welcome
        // dialog a login opens) keeps it as well: a window mapping behind
        // it, such as Initial Setup, takes the model focus and gets the
        // keyboard when the surface goes (#3584).
        let locked = self.session_locked
            || state.shell_menu_open()
            || self.exclusive_held.is_some()
            || self.overview_held.is_some();
        // A locking Xwayland grab keeps the keyboard (and the clipboard
        // that follows it) while the focus window changes under it, as
        // Mutter's grab event handler does.
        #[cfg(feature = "xwayland")]
        let grabbed = self.x11_grab_lock_holds(state);
        #[cfg(not(feature = "xwayland"))]
        let grabbed = false;
        let keeps_keyboard = locked || grabbed;
        if let Some(id) = id {
            self.configure(id, true);
            self.activated = Some(id);
            if let (Some(keyboard), Some(window)) = (
                self.keyboard.clone().filter(|_| !keeps_keyboard),
                self.windows.get(&id),
            ) {
                // Unassociated X11 windows contribute no surface yet;
                // the model focus stands and the seat follows on
                // association via the reconcile re-sync.
                // A hung window's close dialog has the keyboard for it.
                let focus = window
                    .surface
                    .wl_surface()
                    .and_then(|_| self.keyboard_surface(state, id));
                self.focus_awaits_surface = focus.is_none().then_some(id);
                keyboard.set_focus(state, focus, serial);
            }
        } else if let Some(keyboard) = self.keyboard.clone().filter(|_| !keeps_keyboard) {
            clear_keyboard_focus(state, &keyboard, serial);
        }
        if locked {
            return;
        }
        self.sync_x11_input_focus(id);
        if grabbed {
            return;
        }
        // Clipboard offers follow keyboard focus, with or without a
        // keyboard capability attached.
        let surface = id.and_then(|id| self.keyboard_surface(state, id));
        state.sync_selection_focus(surface.as_ref());
    }

    /// Mutter's meta_x11_display_set_input_focus: the X server's input
    /// focus follows the focused X11 window (SetInputFocus/WM_TAKE_FOCUS
    /// by its ICCCM input mode), and focusing anything else moves it off
    /// X11 windows. Seat focus on Xwayland's wl_surface does not change X
    /// focus by itself, so without this keys went to the X11 window under
    /// the X pointer (PointerRoot), e.g. not to a parent whose dialog
    /// closed while the pointer rested elsewhere.
    fn sync_x11_input_focus(&mut self, id: Option<u64>) {
        #[cfg(feature = "xwayland")]
        {
            let x11 = |windows: &HashMap<u64, ManagedWindow>, id: u64| {
                windows
                    .get(&id)
                    .and_then(|window| match window.surface.underlying_surface() {
                        WindowSurface::X11(surface) => Some(surface.clone()),
                        WindowSurface::Wayland(_) => None,
                    })
            };
            if let Some(surface) = id.and_then(|id| x11(&self.windows, id)) {
                if let Err(error) = surface.set_input_focus(true) {
                    eprintln!("tuna-compositor: X11 input focus refused: {error}");
                }
                self.x11_input_focus = id;
            } else if let Some(old) = self.x11_input_focus.take() {
                if let Some(surface) = x11(&self.windows, old) {
                    let _ = surface.set_input_focus(false);
                }
            }
        }
        #[cfg(not(feature = "xwayland"))]
        let _ = id;
    }

    /// Mutter's meta_window_x11_set_wm_state and set_net_wm_state: an X11
    /// window hidden by minimize (its own or a transient ancestor's, as
    /// meta_window_showing_on_its_workspace has it) is `WM_STATE`
    /// IconicState with `_NET_WM_STATE_HIDDEN`, and restoring it makes it
    /// NormalState without, so the client can pause rendering and playback
    /// while hidden. So is a window on a workspace that is not active
    /// (window-x11.c: iconic whenever the window is not showing), unless
    /// it is on all workspaces. Only changes reach the X server.
    fn sync_x11_iconic(&mut self) {
        #[cfg(feature = "xwayland")]
        {
            if self.x11.is_empty() {
                return;
            }
            let hidden = self.hidden_by_minimize();
            let active = self.model.active_workspace();
            for (id, window) in &self.windows {
                let WindowSurface::X11(surface) = window.surface.underlying_surface() else {
                    continue;
                };
                let elsewhere = !self.on_all_workspaces(*id)
                    && self
                        .model
                        .window(*id)
                        .is_some_and(|entry| entry.workspace != active);
                let iconic = hidden.contains(id) || elsewhere;
                if !self.x11.iconic_changed(*id, iconic) {
                    continue;
                }
                if let Err(error) = surface.set_iconic(iconic) {
                    eprintln!("tuna-compositor: window {id} X11 WM_STATE refused: {error}");
                }
                self.x11.record_iconic(*id, iconic);
            }
        }
    }

    /// Send a configure advertising this window's geometry, activation
    /// flag, and presentation state. X11 windows take the toolkit's
    /// X11 configure path with the same geometry and activation.
    fn configure(&self, id: u64, activated: bool) {
        self.configure_with(id, activated, false);
    }

    /// Tell `id` it is no longer activated. Like Mutter, which configures
    /// on a change of the window's state, a native window already told
    /// gets no second, identical configure: one focus change deactivates
    /// the previously focused and the previously activated window, often
    /// the same one (#503).
    fn deactivate(&self, id: u64) {
        self.configure_with(id, false, true);
    }

    fn configure_with(&self, id: u64, activated: bool, only_changes: bool) {
        self.pointer_scene_dirty.set(true);
        let Some(window) = self.windows.get(&id) else {
            return;
        };
        let layout = window.layout;
        let maximized = layout == WindowLayout::Maximized || self.maximize_requested_column(id);
        let fullscreen = window.windowed_fullscreen
            || matches!(
                layout,
                WindowLayout::Fullscreen | WindowLayout::StripFullscreen
            );
        match window.surface.underlying_surface() {
            WindowSurface::Wayland(toplevel) => {
                // An unplaced floating window gets no size: the client
                // picks its own. One opening a column whose width it
                // chooses is told the height alone.
                let mut size = (!(window.unplaced && layout == WindowLayout::Floating))
                    .then_some(window.geometry.size);
                if layout == WindowLayout::Strip {
                    let width = self.strip_column_width(id);
                    if width.awaits_client && !width.full {
                        size = Some((0, window.geometry.size.h).into());
                    }
                }
                Self::configure_wayland(
                    toplevel,
                    &layout,
                    size,
                    activated,
                    maximized,
                    fullscreen,
                    only_changes,
                );
            }
            #[cfg(feature = "xwayland")]
            WindowSurface::X11(surface) => {
                // The model rectangle is the frame rectangle; the X11
                // window carrying the surface is larger by the invisible
                // borders, and the window manager places the client
                // inside it (meta_window_x11_move_resize_internal).
                // _NET_WM_STATE follows the state told, on the client and its
                // frame (meta_window_x11_set_net_wm_state): GTK draws a
                // maximized frame without shadow and a fullscreen one
                // without title bar, and the frame's extents follow. So
                // do the edge constraints: a half tile is drawn square
                // and without shadow on its tiled edges.
                let buffer = X11Frame::of(surface).buffer_rect(window.geometry);
                let edges = x11_edge_constraints(&layout);
                if only_changes
                    && surface.is_activated() == activated
                    && surface.is_maximized() == maximized
                    && surface.is_fullscreen() == fullscreen
                    && surface.edge_constraints() == Some(edges)
                    && surface.geometry() == buffer
                {
                    return;
                }
                if surface.set_activated(activated).is_err()
                    || surface.set_maximized(maximized).is_err()
                    || surface.set_fullscreen(fullscreen).is_err()
                    || surface.set_edge_constraints(edges).is_err()
                    || surface.configure(Some(buffer)).is_err()
                {
                    eprintln!("tuna-compositor: window {id} X11 configure refused");
                }
            }
        }
    }

    /// Advertise geometry, activation, and presentation state to one
    /// native client; with `only_changes`, only if they differ from what
    /// it was last told.
    fn configure_wayland(
        surface: &ToplevelSurface,
        layout: &WindowLayout,
        size: Option<Size<i32, Logical>>,
        activated: bool,
        maximized: bool,
        fullscreen: bool,
        only_changes: bool,
    ) {
        surface.with_pending_state(|pending| {
            pending.size = size;
            if activated {
                pending.states.set(xdg_toplevel::State::Activated);
            } else {
                pending.states.unset(xdg_toplevel::State::Activated);
            }
            // Managed layouts advertise their presentation state (a strip
            // column may be told both), floating advertises none. Edge
            // states follow after it (see `edge_states`).
            for state in [
                xdg_toplevel::State::Maximized,
                xdg_toplevel::State::Fullscreen,
            ]
            .into_iter()
            .chain(TILED_STATES)
            .chain(CONSTRAINED_STATES)
            {
                pending.states.unset(state);
            }
            if fullscreen {
                pending.states.set(xdg_toplevel::State::Fullscreen);
            }
            if maximized {
                pending.states.set(xdg_toplevel::State::Maximized);
            }
            for state in edge_states(layout) {
                pending.states.set(state);
            }
        });
        if only_changes {
            surface.send_pending_configure();
        } else {
            surface.send_configure();
        }
    }

    fn strip_grab_owner(grab: PointerGrab) -> Option<StripPointer> {
        match grab {
            PointerGrab::StripMove { owner, .. } | PointerGrab::StripResize { owner, .. } => {
                Some(owner)
            }
            _ => None,
        }
    }

    fn strip_pointer_owner(
        &self,
        state: &State,
        id: u64,
        button: Option<u32>,
    ) -> Option<StripPointer> {
        let window = self.windows.get(&id)?;
        let workspace = self.model.window(id)?.workspace;
        if self.grab.is_some()
            || self.mode != SessionMode::Scroll
            || window.layout != WindowLayout::Strip
            || window.minimized
            || !window.surface.alive()
            || self.overview_open
            || self.workspace_slide.running()
            || state.protocols.shortcut_locked
            || !self.pointer_pos.x.is_finite()
            || !self.pointer_pos.y.is_finite()
            || workspace != self.model.active_workspace()
            || self.transient_parent(id).is_some()
        {
            return None;
        }
        Some(StripPointer {
            id,
            button: button?,
            workspace,
            work: self.strip_owner_work_area(state, id),
            offset: self.strip_offset_of(&self.strip_key_of(id)),
        })
    }

    fn strip_pointer_valid(&self, state: &State, owner: StripPointer) -> bool {
        self.pointer_pos.x.is_finite()
            && self.pointer_pos.y.is_finite()
            && self.mode == SessionMode::Scroll
            && !self.overview_open
            && !self.workspace_slide.running()
            && !state.protocols.shortcut_locked
            && self.model.active_workspace() == owner.workspace
            && self.strip_owner_work_area(state, owner.id) == owner.work
            && self
                .model
                .window(owner.id)
                .is_some_and(|w| w.workspace == owner.workspace)
            && self.strip_owner_present(owner.id)
    }

    /// Whether `id` can still be held by a strip move or resize: a column,
    /// or a floating window that a move may drop into the strip.
    fn strip_owner_present(&self, id: u64) -> bool {
        self.windows.get(&id).is_some_and(|w| {
            let held = if w.strip_floating {
                WindowLayout::Floating
            } else {
                WindowLayout::Strip
            };
            w.layout == held && !w.minimized && w.surface.alive()
        })
    }

    fn presentation_order(&self) -> Vec<u64> {
        let mut order = self.stacking.clone();
        let parents = self.transient_parents();
        if self.mode == SessionMode::Scroll {
            // Floating dialogs stay above every column, and launchers sit
            // above normal windows and dialogs alike. A dragged column
            // rises with its dialogs, preserving their relative order.
            // The windows the user floated share the dialogs' layer; a
            // fullscreen column covers it unless one of them is focused.
            let dragged = self
                .grab
                .and_then(Self::strip_grab_owner)
                .map(|owner| owner.id)
                .or_else(|| self.toplevel_strip_dragged());
            let floating_focused = self
                .strip_selected()
                .is_some_and(|id| self.floats_over_strip(id));
            order.sort_by_key(|id| {
                let launcher = self.is_launcher_family(*id, &parents);
                let fullscreen = !launcher && self.is_fullscreen(*id);
                let over = self.scroll_dialogs.contains(id) || self.floats_over_strip(*id);
                (
                    launcher,
                    fullscreen && !floating_focused,
                    !launcher && over,
                    fullscreen && !over,
                    !launcher && dragged == Some(self.strip_anchor(*id)),
                )
            });
        } else {
            order.sort_by_key(|id| self.is_launcher_family(*id, &parents));
            self.mosaic_stack_covered(&mut order);
        }
        order
    }

    /// Columns left when `root` is lifted out of the active
    /// strip, and where a pointer or finger at `at` would drop it (niri
    /// `insert_position`, aiming at the middle of a gap): the closest
    /// column boundary — a column's left edge, or the gap past its
    /// right edge — unless the pointer is over a column and nearer one
    /// of its window boundaries, which inserts into that column. A slot
    /// that stays reserved has two sides, which both name it; once the
    /// window has `left` it, the columns count where they close up to.
    fn strip_insert_target(
        &self,
        root: u64,
        key: &StripKey,
        at: Point<f64, Logical>,
        left: bool,
    ) -> (Vec<(u64, Vec<u64>)>, StripInsert) {
        let gap = f64::from(self.strip_layout_gap());
        let strip = self.strip_columns_on(key);
        let remaining = Self::strip_columns_without(strip, root);
        let drawn = |id: u64| self.strip_drop_rect(id, left);
        let x = at.x + gap / 2.0;
        let y = at.y + gap / 2.0;
        let closest = |best: &mut Option<(f64, usize)>, edge: f64, at: f64, slot: usize| {
            let distance = (edge - at).abs();
            if best.is_none_or(|(nearest, _)| distance < nearest) {
                *best = Some((distance, slot));
            }
        };
        let mut gap_best = None;
        let mut over = None;
        for (index, (_, members)) in remaining.iter().enumerate() {
            let Some(first) = members.first().and_then(|id| drawn(*id)) else {
                continue;
            };
            let left = f64::from(first.loc.x);
            let right = left + f64::from(first.size.w) + gap;
            closest(&mut gap_best, left, x, index);
            closest(&mut gap_best, right, x, index + 1);
            if left <= x && x < right {
                over = Some(index);
            }
        }
        let Some((vertical, slot)) = gap_best else {
            return (remaining, StripInsert::Column(0));
        };
        let into = over.and_then(|column| {
            let mut tile_best = None;
            for (index, id) in remaining[column].1.iter().enumerate() {
                let Some(g) = drawn(*id) else {
                    continue;
                };
                let top = f64::from(g.loc.y);
                closest(&mut tile_best, top, y, index);
                closest(
                    &mut tile_best,
                    top + f64::from(g.size.h) + gap,
                    y,
                    index + 1,
                );
            }
            tile_best
                .filter(|(horizontal, _)| vertical > *horizontal)
                .map(|(_, tile)| StripInsert::Tile { column, tile })
        });
        (remaining, into.unwrap_or(StripInsert::Column(slot)))
    }

    /// The strip a move of `owner` drops into with the pointer at `at`
    /// (ADR 0019): that of the output there, else the window's own.
    fn strip_move_key(&self, owner: StripPointer, at: Point<f64, Logical>) -> StripKey {
        match self.strip_output_at(at) {
            Some(output) => self.key_for(output, owner.workspace),
            None => self.strip_key_of(owner.id),
        }
    }

    /// Where a drop finds strip window `id`: where it is drawn, or, in a
    /// strip that closes up behind the dragged window, where it will be
    /// once its spring settles.
    fn strip_drop_rect(&self, id: u64, closing_up: bool) -> Option<Rectangle<i32, Logical>> {
        let geometry = self.geometry(id)?;
        if closing_up {
            Some(self.strip_view_shifted(id, geometry))
        } else {
            Some(self.strip_shifted(id, geometry))
        }
    }

    /// Where a strip move would drop, as niri draws it
    /// (`insert_hint_area`): 300px across the gap a new column would
    /// take, or beside the first or last column, at least half of it on
    /// screen; or the column's width at the boundary between two of its
    /// windows, 150px to each side.
    fn strip_insert_hint(
        &self,
        state: &State,
        owner: StripPointer,
        at: Point<f64, Logical>,
    ) -> Option<Rectangle<i32, Logical>> {
        const SIZE: i32 = 300;
        let gap = self.strip_layout_gap();
        let key = self.strip_move_key(owner, at);
        let area = self.strip_area(Self::output_work_area(state, &key.output));
        let left = self.strip_left_window().is_some();
        let (columns, insert) = self.strip_insert_target(owner.id, &key, at, left);
        let drawn = |id: &u64| self.strip_drop_rect(*id, left);
        match insert {
            StripInsert::Tile { column, tile } => {
                let (column, members) = columns.get(column)?;
                let first = drawn(members.first()?)?;
                let last = drawn(members.last()?)?;
                let bottom = last.loc.y.saturating_add(last.size.h);
                let (y, h) = if tile == 0 {
                    (first.loc.y, SIZE / 2)
                } else if tile >= members.len() || self.strip_tabbed.contains(column) {
                    // Tabs share one slot: only its top and bottom exist.
                    (bottom.saturating_sub(SIZE / 2), SIZE / 2)
                } else {
                    let top = drawn(&members[tile])?.loc.y;
                    (top.saturating_sub(gap / 2 + SIZE / 2), SIZE)
                };
                Some(Rectangle::new(
                    (first.loc.x, y).into(),
                    (first.size.w, h).into(),
                ))
            }
            StripInsert::Column(slot) => {
                let edge = |index: usize| {
                    let (_, members) = columns.get(index)?;
                    drawn(members.first()?)
                };
                let x = if columns.is_empty() {
                    // The only column is centered, or in the `edge` mode
                    // starts at the strip's start.
                    if self.center_focused_column == CenterFocusedColumn::Edge {
                        area.loc.x.saturating_add(gap)
                    } else {
                        area.loc.x + (area.size.w - SIZE) / 2
                    }
                } else if slot == 0 {
                    edge(0)?.loc.x.saturating_sub(gap + SIZE)
                } else if let Some(next) = edge(slot) {
                    next.loc.x.saturating_sub(gap / 2 + SIZE / 2)
                } else {
                    let last = edge(columns.len() - 1)?;
                    last.loc.x.saturating_add(last.size.w).saturating_add(gap)
                };
                let view = self
                    .strip_output_rects
                    .iter()
                    .find_map(|(name, rect)| (*name == key.output).then_some(*rect))
                    .unwrap_or_default();
                Some(Rectangle::new(
                    (
                        x.min(view.loc.x + view.size.w - SIZE / 2)
                            .max(view.loc.x - SIZE / 2),
                        area.loc.y.saturating_add(gap),
                    )
                        .into(),
                    (SIZE, (area.size.h - 2 * gap).max(1)).into(),
                ))
            }
        }
    }

    /// Drop the dragged window where [`strip_insert_target`] points: as
    /// a new column, keeping its column (and width) unless it shared
    /// one, whose width it then takes along; or as a window of an
    /// existing column, which keeps that column's width. Its floating
    /// dialogs follow it. A window that `left` the layout and comes back
    /// to its own place gets its height and the view back too. A floating
    /// window joins the strip there. On another output it takes that
    /// output's strip, and its home (ADR 0019).
    fn commit_strip_move(
        &mut self,
        state: &mut State,
        owner: StripPointer,
        at: Point<f64, Logical>,
        left: bool,
    ) {
        let to = self.strip_move_key(owner, at);
        let (mut columns, insert) = self.strip_insert_target(owner.id, &to, at, left);
        let floated = self.strip_floated(owner.id) == Some(true);
        self.set_strip_floating(owner.id, false);
        let from = self.strip_key_of(owner.id);
        let moved = from.output != to.output;
        let before = self.strip_columns_on(&from);
        let new_column = matches!(insert, StripInsert::Column(_));
        match insert {
            StripInsert::Tile { column, tile } => {
                let members = &mut columns[column].1;
                members.insert(tile.min(members.len()), owner.id);
                if !left || moved || columns != before {
                    self.set_strip_height(owner.id, TileHeight::AUTO);
                }
            }
            StripInsert::Column(slot) => {
                if let Some(own) = self.windows.get(&owner.id).map(|w| w.strip_column) {
                    let alone = before
                        .iter()
                        .any(|(column, members)| *column == own && members.len() == 1);
                    let column = if alone {
                        own
                    } else {
                        self.split_strip_column(own)
                    };
                    let slot = slot.min(columns.len());
                    columns.insert(slot, (column, vec![owner.id]));
                }
            }
        }
        if left && !floated && !moved && columns == before {
            self.strip_view_mut(to.clone()).offset = owner.offset;
        }
        // A column dragged to a new place, or in from the floating layer,
        // takes this output as its home. (A window that joins a column
        // takes that column's, in `write_strip_columns`.)
        let rehomed = new_column && (floated || moved || columns != before);
        if moved {
            // The floating rectangle goes along, and the home with it; a
            // column it joins overrides that. Into the destination strip
            // before the rewrite, for it to find the window there.
            self.move_to_output(state, owner.id, &to.output);
            self.append_to_strip(&[owner.id], &to);
        }
        let written = self.write_strip_columns(&to, columns);
        if let Some(window) = self.windows.get_mut(&owner.id).filter(|_| rehomed) {
            window.preferred_output = Some(to.output.clone());
        }
        if moved {
            self.follow_sticky_strips();
            self.refresh_workspace_affinity(state);
            self.focus_output_of(owner.id);
            self.sync_focused_output(state);
            self.refit_strip_view(state, &from);
        }
        if floated {
            self.apply_layout(state, owner.id, WindowLayout::Strip);
            self.finish_layer_change(state, owner.id);
        } else if written {
            self.follow_focus(state);
            self.relayout_strip(state);
        }
        if moved {
            // No spring from the old output's place, where it is clipped.
            let family: Vec<u64> = self
                .column_animations
                .keys()
                .copied()
                .filter(|id| self.strip_anchor(*id) == owner.id)
                .collect();
            for id in family {
                self.column_animations.remove(&id);
            }
        }
    }

    fn snap_strip_columns(&mut self) {
        self.snap_strip_view();
        // Direct pointer manipulation must not retain a spring target
        // behind the actual configure/input geometry.
        self.column_animations.clear();
        self.selection = None;
    }

    /// The button that holds a direct strip move or resize, if one does
    /// (a finger's move is held by none).
    pub fn strip_grab_button(&self) -> Option<u32> {
        self.grab
            .filter(|_| self.touch_grab.is_none())
            .and_then(Self::strip_grab_owner)
            .map(|owner| owner.button)
    }

    /// Cancel only strip pointer ownership, a finger's included. Existing
    /// floating grabs keep their previous behavior; dead actors are never
    /// reinserted.
    pub fn cancel_strip_pointer(&mut self, state: &mut State) -> bool {
        // Whatever takes the strip over also ends a held drift, and lets go
        // of a column a client drag holds.
        self.strip_drift = None;
        self.end_strip_toplevel_drag(state, false);
        let touched = self.drop_strip_touch(state);
        let Some(grab) = self.grab else {
            return touched;
        };
        let Some(owner) = Self::strip_grab_owner(grab) else {
            return touched;
        };
        self.grab = None;
        // The finger still down drives nothing more: its slot stays in
        // `touch_swallowed`.
        self.touch_grab = None;
        self.reset_strip_edge();
        if let PointerGrab::StripResize { width_before, .. } = grab {
            if let Some(column) = self.windows.get(&owner.id).map(|w| w.strip_column) {
                self.strip_widths.insert(column, width_before);
            }
            for (id, height) in std::mem::take(&mut self.strip_resize_heights) {
                self.set_strip_height(id, height);
            }
        }
        if let PointerGrab::StripMove { layout_start, .. } = grab {
            self.grab_raise = None;
            // The drag took a maximized or tiled floating window out of
            // its layout.
            if self.floats_over_strip(owner.id)
                && layout_start != WindowLayout::Floating
                && self.window_layout(owner.id) == Some(WindowLayout::Floating)
            {
                self.apply_layout(state, owner.id, layout_start);
            }
        }
        self.strip_view_mut(self.strip_key_of(owner.id)).offset = owner.offset;
        self.relayout_strip(state);
        self.snap_strip_columns();
        self.strip_view_mut(self.strip_key_of(owner.id)).snap();
        true
    }

    /// Forget the finger that waits to scroll the strip or move a window,
    /// or scrolls it now; the view then goes back to showing the focused
    /// column. Returns whether there was one.
    fn drop_strip_touch(&mut self, state: &mut State) -> bool {
        let Some(touch) = self.strip_touch.take() else {
            return false;
        };
        if touch.scroll_x.is_some() {
            self.strip_gesture = None;
            self.follow_focus(state);
            // The focus may be on another output's strip by now.
            let key = self.strip_key_of(touch.owner.id);
            if key.output != self.active_strip_output() {
                if let Some(home) = self.last_strip_window(&key) {
                    self.follow_strip_column(state, home);
                }
            }
            self.relayout_strip(state);
        }
        true
    }

    /// The finger of [`StripTouch`] moved to `pos`. As in niri's touch
    /// move grab, going sideways first scrolls the view with the finger
    /// and anything else moves the window.
    fn strip_touch_motion(
        &mut self,
        state: &mut State,
        mut touch: StripTouch,
        pos: Point<f64, Logical>,
        time: u32,
    ) {
        if self.grab.is_some() || !self.strip_pointer_valid(state, touch.owner) {
            self.drop_strip_touch(state);
            return;
        }
        let last_x = match touch.scroll_x {
            Some(x) => x,
            None => {
                let (dx, dy) = (pos.x - touch.start.x, pos.y - touch.start.y);
                if dx.hypot(dy) < STRIP_TOUCH_THRESHOLD {
                    return;
                }
                self.strip_touch = None;
                if dx.abs() <= dy.abs() {
                    self.begin_touch_grab(state, touch.slot, |manager, state| {
                        manager.begin_move_owned(
                            state,
                            touch.owner.id,
                            touch.start,
                            Some(touch.owner.button),
                        );
                    });
                    return;
                }
                // A touchpad swipe that already holds the view keeps it.
                // The touchpad's tuning would move the view off the finger.
                let tuning = crate::strip_swipe::SwipeTuning::default();
                if self.strip_swiping() {
                    return;
                }
                // Held, the finger's window picks the active strip.
                self.strip_touch = Some(touch);
                if !self.begin_strip_swipe(state, touch.start_time, tuning) {
                    self.strip_touch = None;
                    return;
                }
                touch.start.x
            }
        };
        touch.scroll_x = Some(pos.x);
        self.strip_touch = Some(touch);
        let units = self.strip_touch_units(state);
        self.strip_swipe_update(state, (last_x - pos.x) * units, time);
    }

    /// The touchpad units a strip swipe counts per logical pixel of a
    /// finger's travel, so that the view stays under the finger.
    pub fn strip_touch_units(&self, state: &State) -> f64 {
        let work_w = f64::from(self.strip_view_size(state).w.max(1));
        crate::strip_swipe::VIEW_GESTURE_WORKING_AREA_MOVEMENT / work_w
    }

    /// Start moving `id` with the pointer (header-bar drag or Super+drag).
    /// A maximized or tiled window drags off into floating first, keeping
    /// the pointer at the same fraction across its width (GNOME shape).
    fn begin_move(&mut self, state: &mut State, id: u64) {
        self.begin_move_from(state, id, self.pointer_pos);
    }

    fn begin_move_from(&mut self, state: &mut State, id: u64, pointer: Point<f64, Logical>) {
        let button = state
            .seat
            .get_pointer()
            .and_then(|p| p.grab_start_data())
            .map(|g| g.button);
        self.begin_move_owned(state, id, pointer, button);
    }

    fn begin_move_owned(
        &mut self,
        state: &mut State,
        id: u64,
        pointer: Point<f64, Logical>,
        button: Option<u32>,
    ) {
        // A miniature only comes forward (the press focused it): its frame
        // is not under the pointer, and a grab would hold the swap back.
        if self.mosaic_stash(id).is_some() {
            return;
        }
        self.settle(id);
        self.let_go_osk_slide(id);
        self.mosaic_land_family(id);
        if self.strip_rules(id) {
            if let Some(owner) = self.strip_pointer_owner(state, id, button) {
                let geometry_start = self.shifted(id, self.windows[&id].geometry);
                self.grab = Some(PointerGrab::StripMove {
                    owner,
                    pointer_start: pointer,
                    geometry_start,
                    slot: if self.move_leaves_layout {
                        StripSlot::Leaving
                    } else {
                        StripSlot::Reserved
                    },
                    to_floating: false,
                    layout_start: WindowLayout::Strip,
                });
            }
            return;
        }
        let Some(window) = self.windows.get(&id) else {
            return;
        };
        let layout_start = window.layout;
        let managed = layout_start != WindowLayout::Floating;
        let before = window.geometry;
        let floating_start = floating_rect(window);
        if managed {
            self.restore_layout(id);
            if let Some(window) = self.windows.get_mut(&id) {
                let frac = if before.size.w > 0 {
                    (pointer.x - f64::from(before.loc.x)) / f64::from(before.size.w)
                } else {
                    0.5
                };
                let w = window.geometry.size.w;
                window.geometry.loc = (
                    (pointer.x - frac * f64::from(w)).round() as i32,
                    (pointer.y - 16.0).round() as i32,
                )
                    .into();
            }
            let focused = self.model.focused() == Some(id);
            self.configure(id, focused);
        }
        if let Some(window) = self.windows.get(&id) {
            self.grab = Some(PointerGrab::Move {
                id,
                button,
                layout_start,
                floating_start,
                pointer_start: pointer,
                loc_start: window.geometry.loc,
                origin: window.geometry.loc,
                keyboard: false,
            });
            self.move_edges = Some((id, self.move_edge_data(state, id)));
            self.move_snapping = false;
            self.note_grab_start(id);
        }
    }

    /// The edges a move of `id` resists and snaps to (mutter's
    /// `compute_resistance_and_snapping_edges`): every output, the top bar
    /// of each as a strut, and the other visible windows bottom to top.
    fn move_edge_data(&self, state: &State, id: u64) -> crate::edge_resistance::EdgeData {
        let outputs: Vec<Rectangle<i32, Logical>> = state
            .outputs
            .iter()
            .map(|entry| Rectangle::new(entry.loc.into(), entry.size))
            .collect();
        let struts: Vec<Rectangle<i32, Logical>> = outputs
            .iter()
            .map(|output| {
                Rectangle::new(
                    output.loc,
                    (output.size.w, WORK_AREA_TOP.min(output.size.h)).into(),
                )
            })
            .collect();
        let windows: Vec<Rectangle<i32, Logical>> = self
            .presented_entries()
            .into_iter()
            .filter(|(other, _, _)| *other != id)
            .filter_map(|(other, _, geometry)| self.shown_in(other, self.shifted(other, geometry)))
            .collect();
        crate::edge_resistance::EdgeData::new(&outputs, &struts, &windows)
    }

    /// Mutter's `process_keyboard_move_grab` (meta-window-drag.c:618-751)
    /// for a keyboard move: an arrow (or keypad direction) moves the
    /// window 10 px, 1 px with Ctrl, and with Shift snaps to the next
    /// edge; edges resist as for every keyboard move (other windows' edges
    /// included). Escape puts the window back where the move began and
    /// ends it; any other key ends it there. Modifiers pass through.
    /// Whether the key was the move's.
    fn keyboard_move_key(&mut self, state: &mut State, keycode: u32) -> bool {
        let Some(PointerGrab::Move {
            id,
            origin,
            keyboard: true,
            ..
        }) = self.grab
        else {
            return false;
        };
        if matches!(
            keycode,
            SHIFT_LEFT_KEYCODE
                | SHIFT_RIGHT_KEYCODE
                | CTRL_LEFT_KEYCODE
                | CTRL_RIGHT_KEYCODE
                | ALT_LEFT_KEYCODE
                | ALT_RIGHT_KEYCODE
                | SUPER_LEFT_KEYCODE
                | SUPER_RIGHT_KEYCODE
                | 58 // KEY_CAPSLOCK
        ) {
            return false;
        }
        let mods = self.held_mods();
        let snap = mods & tuna_shell_control::MOD_SHIFT != 0;
        let step = if snap || mods & tuna_shell_control::MOD_CTRL != 0 {
            1
        } else {
            10
        };
        // evdev KEY_KP7/8/9/4/6/1/2/3 are KP_Home/Up/Prior/Left/Right/End/Down/Next.
        let (dx, dy) = match keycode {
            ARROW_UP_KEYCODE | 72 => (0, -step),
            ARROW_DOWN_KEYCODE | 80 => (0, step),
            ARROW_LEFT_KEYCODE | 75 => (-step, 0),
            ARROW_RIGHT_KEYCODE | 77 => (step, 0),
            71 => (-step, -step),
            73 => (step, -step),
            79 => (-step, step),
            81 => (step, step),
            _ => {
                self.grab = None;
                self.grab_raise = None;
                self.move_edges = None;
                self.move_snapping = false;
                if keycode == ESCAPE_KEYCODE {
                    if let Some(window) = self.windows.get_mut(&id) {
                        window.geometry.loc = origin;
                    }
                } else {
                    self.note_preferred_output(state, id);
                }
                return true;
            }
        };
        let flags = crate::edge_resistance::Flags {
            snap,
            windows: true,
            keyboard: true,
        };
        let edges = self.move_edges.as_ref().filter(|(owner, _)| *owner == id);
        let Some(window) = self.windows.get_mut(&id) else {
            return true;
        };
        let old = window.geometry;
        let proposed = old.loc + Point::from((dx, dy));
        window.geometry.loc = match edges {
            Some((_, edges)) => edges.resist_move(old, proposed, flags),
            None => proposed,
        };
        let loc = window.geometry.loc;
        // The pointer goes on from here (mutter warps it with the window).
        let pointer = self.pointer_pos;
        if let Some(PointerGrab::Move {
            pointer_start,
            loc_start,
            ..
        }) = self.grab.as_mut()
        {
            *pointer_start = pointer;
            *loc_start = loc;
        }
        true
    }

    /// meta-window-drag.c: a grab raises its window as it starts with
    /// `raise-on-click`; without, a grab that never travels the threshold
    /// from where the pointer was when it began raises when it ends.
    fn note_grab_start(&mut self, id: u64) {
        self.grab_raise = None;
        if self.focus_policy.grab_raises_at_start() {
            self.raise_family(id);
        } else {
            self.grab_raise = Some(GrabRaise {
                id,
                start: self.grab_point(),
                distance: 0.0,
            });
        }
    }

    /// Where the point driving the grab is: the touch point of a grab
    /// begun by touch, else the pointer.
    fn grab_point(&self) -> Point<f64, Logical> {
        if self.touch_grab.is_some() {
            self.grab_pos
        } else {
            self.pointer_pos
        }
    }

    /// The full-width strip column whose resize edges `pos` is just outside
    /// of, and those edges. Windows maximized by request are told so, and a
    /// maximized client draws no resize border and ignores its edges, so the
    /// compositor resizes from the gap itself.
    fn full_column_edge_at(&self, state: &State, pos: Point<f64, Logical>) -> Option<(u64, u32)> {
        let reach = self.strip_layout_gap().min(FULL_COLUMN_EDGE_REACH);
        if self.mode != SessionMode::Scroll
            || state.popup_grab_active()
            || !self.on_bare_wallpaper(state, pos)
        {
            return None;
        }
        let hidden = self.tab_hidden_ids();
        let active = self.model.active_workspace();
        self.presentation_order().into_iter().rev().find_map(|id| {
            let window = self.windows.get(&id)?;
            if window.layout != WindowLayout::Strip
                || window.minimized
                || window.windowed_fullscreen
                || !self.strip_column_width(id).full
                || self.model.window(id)?.workspace != active
                || hidden.contains(&id)
                || !self.inside_strip_clip(id, pos)
            {
                return None;
            }
            let frame = self.drawn(id, window.geometry);
            let around = Rectangle::new(
                (frame.loc.x - reach, frame.loc.y - reach).into(),
                (frame.size.w + 2 * reach, frame.size.h + 2 * reach).into(),
            );
            if !contains(around, pos) {
                return None;
            }
            let mut edges = 0;
            if pos.x < f64::from(frame.loc.x) {
                edges |= EDGE_LEFT;
            } else if pos.x >= f64::from(frame.loc.x + frame.size.w) {
                edges |= EDGE_RIGHT;
            }
            if pos.y < f64::from(frame.loc.y) {
                edges |= EDGE_TOP;
            } else if pos.y >= f64::from(frame.loc.y + frame.size.h) {
                edges |= EDGE_BOTTOM;
            }
            // A client that takes one size only has no border there.
            let (min, max) = self.size_hints(id);
            if max.w > 0 && min.w == max.w {
                edges &= !(EDGE_LEFT | EDGE_RIGHT);
            }
            if max.h > 0 && min.h == max.h {
                edges &= !(EDGE_TOP | EDGE_BOTTOM);
            }
            (edges != 0).then_some((id, edges))
        })
    }

    /// Start resizing `id` from `edges` with the pointer, for the window
    /// menu: no press on a resize edge, so never half a double click.
    fn begin_resize(&mut self, state: &mut State, id: u64, edges: u32) {
        self.resize_press = None;
        self.begin_resize_from(state, id, edges, self.pointer_pos);
    }

    fn begin_resize_from(
        &mut self,
        state: &mut State,
        id: u64,
        edges: u32,
        pointer: Point<f64, Logical>,
    ) {
        let button = state
            .seat
            .get_pointer()
            .and_then(|p| p.grab_start_data())
            .map(|g| g.button);
        self.begin_resize_owned(state, id, edges, pointer, button);
    }

    fn begin_resize_owned(
        &mut self,
        state: &mut State,
        id: u64,
        edges: u32,
        pointer: Point<f64, Logical>,
        button: Option<u32>,
    ) {
        // A miniature only comes forward (the press focused it): its frame
        // is not under the pointer, and a grab would hold the swap back.
        if self.mosaic_stash(id).is_some() {
            return;
        }
        self.settle(id);
        self.let_go_osk_slide(id);
        self.mosaic_land_family(id);
        if self.strip_rules(id) {
            if self.strip_resize_double_click(state, id, edges, button) {
                return;
            }
            let Some(edges) = self.strip_resize_edges(id, edges) else {
                return;
            };
            if let Some(owner) = self.strip_pointer_owner(state, id, button) {
                let columns = self.strip_columns_on(&self.strip_key_of(owner.id));
                let members = Self::strip_locate(&columns, id)
                    .map(|(column, _)| columns[column].1.clone())
                    .unwrap_or_else(|| vec![id]);
                self.strip_resize_heights = members
                    .iter()
                    .filter_map(|member| {
                        self.windows
                            .get(member)
                            .map(|window| (*member, window.strip_height))
                    })
                    .collect();
                self.grab = Some(PointerGrab::StripResize {
                    owner,
                    edges,
                    pointer_start: pointer,
                    width_start: self
                        .strip_column_pixels(&members, self.strip_area(owner.work).size.w),
                    width_before: self.strip_column_width(id),
                    height_start: self.windows[&id].geometry.size.h,
                });
                self.snap_strip_columns();
            }
            return;
        }
        if !self.restore_layout(id) {
            return;
        }
        if let Some(window) = self.windows.get(&id) {
            self.grab = Some(PointerGrab::Resize {
                id,
                edges,
                pointer_start: pointer,
                geometry_start: window.geometry,
            });
            self.note_grab_start(id);
        }
    }

    /// niri's double click on a resize edge: the second press within
    /// [`RESIZE_DOUBLE_CLICK_MS`] that asks to resize `id` toggles its
    /// column's full width (left or right edge) and resets its height (top
    /// or bottom edge) instead, by the edges both presses share. Edges that
    /// cannot be dragged count too. Whether the press was that second one,
    /// which starts no resize.
    fn strip_resize_double_click(
        &mut self,
        state: &mut State,
        id: u64,
        edges: u32,
        button: Option<u32>,
    ) -> bool {
        if self.strip_pointer_owner(state, id, button).is_none() {
            return false;
        }
        let Some(press) = self
            .resize_press
            .as_mut()
            .filter(|press| Some(press.button) == button)
        else {
            return false;
        };
        if let Some(double_click) = press.double_click {
            return double_click;
        }
        let Some(window) = self.windows.get_mut(&id) else {
            return false;
        };
        let shared = window
            .resize_click
            .filter(|(time, _)| press.time.wrapping_sub(*time) <= RESIZE_DOUBLE_CLICK_MS)
            .map_or(0, |(_, last)| last & edges);
        press.double_click = Some(shared != 0);
        if shared == 0 {
            window.resize_click = Some((press.time, edges));
            return false;
        }
        // A quick third press resizes again.
        window.resize_click = None;
        if shared & (EDGE_LEFT | EDGE_RIGHT) != 0 {
            let full = !self.strip_column_width(id).full;
            self.set_strip_column_full_width(state, id, full);
        }
        if shared & (EDGE_TOP | EDGE_BOTTOM) != 0 {
            self.reset_window_height(state, id);
        }
        true
    }

    /// The edges a strip resize of `id` may move (niri
    /// `interactive_resize_update`): one horizontal side changes the
    /// column width; the top or bottom side changes the window's height
    /// inside its column, except the top of the topmost (or only) window.
    /// `None` when nothing would move.
    fn strip_resize_edges(&self, id: u64, edges: u32) -> Option<u32> {
        let mut effective = 0;
        let horizontal = edges & (EDGE_LEFT | EDGE_RIGHT);
        if horizontal != 0 && horizontal != EDGE_LEFT | EDGE_RIGHT {
            effective |= horizontal;
        }
        let vertical = edges & (EDGE_TOP | EDGE_BOTTOM);
        if vertical != 0 && vertical != EDGE_TOP | EDGE_BOTTOM {
            let workspace = self.model.window(id)?.workspace;
            let columns = self.strip_columns_on(&self.strip_key_on(id, workspace));
            let (_, tile) = Self::strip_locate(&columns, id)?;
            if !(vertical == EDGE_TOP && tile == 0) {
                effective |= vertical;
            }
        }
        (effective != 0).then_some(effective)
    }

    /// The height a window alone in its column takes when asked for
    /// `height`, in a column `full` high. At full height it is automatic
    /// again, so it follows the work area.
    fn lone_tile_height(height: i32, full: i32) -> TileHeight {
        if height >= full {
            TileHeight::AUTO
        } else {
            TileHeight::Fixed(height)
        }
    }

    /// niri `set_window_height(SetFixed)`: give `id` a fixed height in its
    /// column. The first fixed height turns the others' current
    /// heights into automatic weights (relative to their median) so they
    /// keep their proportions; the height is clamped to what the other
    /// windows' minimums leave, to the client's limits and to the
    /// interactive minimum. Whether anything changed.
    fn set_strip_window_height(
        &mut self,
        workspace: u32,
        work: Rectangle<i32, Logical>,
        id: u64,
        height: i32,
    ) -> bool {
        let columns = self.strip_columns_on(&self.strip_key_on(id, workspace));
        let Some((column, _)) = Self::strip_locate(&columns, id) else {
            return false;
        };
        let members = &columns[column].1;
        let mut changed = false;
        if matches!(
            self.windows.get(&id).map(|w| w.strip_height),
            Some(TileHeight::Auto { .. })
        ) {
            let heights: Vec<i32> = members
                .iter()
                .map(|m| self.windows.get(m).map_or(1, |w| w.geometry.size.h.max(1)))
                .collect();
            let mut sorted = heights.clone();
            sorted.sort_unstable();
            let median = f64::from(sorted[sorted.len() / 2]);
            for (member, h) in members.iter().zip(heights) {
                self.set_strip_height(
                    *member,
                    TileHeight::Auto {
                        weight: f64::from(h) / median,
                    },
                );
            }
            changed = true;
        }
        let taken: i32 = members
            .iter()
            .filter(|m| **m != id)
            .map(|m| self.size_hints(*m).0.h.max(1) + self.strip_layout_gap())
            .sum();
        let left = (work.size.h - 2 * self.strip_layout_gap() - taken).max(1);
        let (min, max) = self.size_hints(id);
        let mut h = height.min(left).max(MIN_WINDOW_SIZE.1.min(left));
        if max.h > 0 {
            h = h.min(max.h);
        }
        if min.h > 0 {
            h = h.max(min.h);
        }
        let h = h.clamp(1, 100_000);
        let next = if members.len() == 1 {
            Self::lone_tile_height(h, left)
        } else {
            TileHeight::Fixed(h)
        };
        if self.windows.get(&id).map(|w| w.strip_height) != Some(next) {
            self.set_strip_height(id, next);
            changed = true;
        }
        changed
    }

    /// Whether an interactive move/resize is in progress.
    pub fn grab_active(&self) -> bool {
        self.grab.is_some()
    }

    /// The window an interactive move or resize holds.
    fn grab_window(&self) -> Option<u64> {
        match self.grab? {
            PointerGrab::Move { id, .. } | PointerGrab::Resize { id, .. } => Some(id),
            PointerGrab::StripMove { owner, .. } | PointerGrab::StripResize { owner, .. } => {
                Some(owner.id)
            }
        }
    }

    /// The window owning a native move, not a pending client request or resize.
    pub(crate) fn interactive_move_window(&self) -> Option<u64> {
        match self.grab? {
            PointerGrab::Move { id, .. } => Some(id),
            PointerGrab::StripMove { owner, .. } => Some(owner.id),
            _ => None,
        }
    }

    /// The pointer cursor of an interactive grab (#342): move, or
    /// resize from these xdg edges.
    pub fn grab_cursor(&self) -> Option<smithay::input::pointer::CursorIcon> {
        match self.grab? {
            PointerGrab::Move { .. } | PointerGrab::StripMove { .. } => {
                Some(crate::cursor::grab_icon(None))
            }
            PointerGrab::Resize { edges, .. } | PointerGrab::StripResize { edges, .. } => {
                Some(crate::cursor::grab_icon(Some(edges)))
            }
        }
    }

    /// The cursor the compositor puts up: a grab's, or that of the resize
    /// border it stands in for around a full-width column, where a drag
    /// from there would resize it.
    pub fn hover_cursor(&self, state: &State) -> Option<smithay::input::pointer::CursorIcon> {
        self.grab_cursor().or_else(|| {
            let (id, edges) = self.full_column_edge_at(state, self.pointer_pos)?;
            if self.modal_blocks(state, id, self.pointer_pos) {
                return None;
            }
            self.strip_pointer_owner(state, id, Some(crate::focus_policy::BUTTON_LEFT))?;
            let edges = self.strip_resize_edges(id, edges)?;
            Some(crate::cursor::grab_icon(Some(edges)))
        })
    }

    /// Follow the pointer during a grab. Returns whether a grab ate it.
    fn grab_motion(&mut self, state: &mut State, pos: Point<f64, Logical>) -> bool {
        let Some(grab) = self.grab else {
            return false;
        };
        if let Some(raise) = self.grab_raise.as_mut() {
            raise.distance = raise
                .distance
                .max((pos.x - raise.start.x).abs())
                .max((pos.y - raise.start.y).abs());
        }
        if let Some(owner) = Self::strip_grab_owner(grab) {
            if !self.strip_pointer_valid(state, owner) {
                self.cancel_strip_pointer(state);
                return false;
            }
        }
        match grab {
            PointerGrab::StripMove { pointer_start, .. } => {
                let travel = (pos.x - pointer_start.x).hypot(pos.y - pointer_start.y);
                if travel >= STRIP_TOUCH_THRESHOLD {
                    self.leave_strip_slot(state);
                }
                // Edge scrolling has no `State` to ask for this.
                self.strip_move_work = self
                    .strip_output_at(pos)
                    .map(|name| (name.to_owned(), Self::output_work_area(state, name)));
                self.observe_strip_edge();
            }
            PointerGrab::StripResize {
                owner,
                edges,
                pointer_start,
                width_start,
                width_before,
                height_start,
            } => {
                let mut changed = false;
                if edges & (EDGE_LEFT | EDGE_RIGHT) != 0 {
                    let delta = (pos.x - pointer_start.x).round() as i32;
                    let delta = if edges & EDGE_LEFT != 0 {
                        delta.saturating_neg()
                    } else {
                        delta
                    };
                    let key = self.strip_key_of(owner.id);
                    let lone = self.center_focused_column != CenterFocusedColumn::Edge
                        && self.strip_laid_out_columns(&key).len() == 1;
                    let fit = self.strip_area(owner.work).size.w - 2 * self.strip_layout_gap();
                    // Where the view was: only a column wider than it scrolls.
                    let scrolled = (owner.offset as i32).clamp(0, (width_start - fit).max(0));
                    let delta = if lone {
                        let right = edges & EDGE_RIGHT != 0;
                        lone_column_growth(delta, width_start, fit, scrolled, right)
                    } else {
                        delta
                    };
                    let width = width_start.saturating_add(delta).clamp(
                        MIN_WINDOW_SIZE.0,
                        self.strip_view_area(owner.work)
                            .size
                            .w
                            .saturating_mul(4)
                            .max(MIN_WINDOW_SIZE.0),
                    );
                    let column = self.windows[&owner.id].strip_column;
                    let current = self.strip_column_width(owner.id);
                    // A press that has not moved leaves a full or preset
                    // width as it is, for a double click to toggle.
                    let unmoved = delta == 0 && current == width_before;
                    // Full width covers the width underneath, which the drag
                    // may land on exactly.
                    if !unmoved && (current.full || current.fixed != Some(width)) {
                        self.strip_widths.insert(
                            column,
                            ColumnWidth {
                                fixed: Some(width),
                                full: false,
                                awaits_client: false,
                                own_sets: current.own_sets.wrapping_add(1),
                                ..current
                            },
                        );
                        self.set_strip_offset(if edges & EDGE_LEFT == 0 {
                            owner.offset
                        } else if lone {
                            // Only the part wider than the view scrolls.
                            f64::from((scrolled + width - width_start.max(fit)).max(0))
                        } else {
                            owner.offset + f64::from(width - width_start)
                        });
                        changed = true;
                    }
                }
                if edges & (EDGE_TOP | EDGE_BOTTOM) != 0 {
                    let delta = (pos.y - pointer_start.y).round() as i32;
                    let delta = if edges & EDGE_TOP != 0 {
                        delta.saturating_neg()
                    } else {
                        delta
                    };
                    changed |= self.set_strip_window_height(
                        owner.workspace,
                        self.strip_area(owner.work),
                        owner.id,
                        height_start.saturating_add(delta),
                    );
                }
                if changed {
                    self.relayout_strip(state);
                    self.snap_strip_columns();
                }
            }
            PointerGrab::Move {
                id,
                pointer_start,
                loc_start,
                ..
            } => {
                // meta-window-drag.c:1909-1922: Shift snaps, Ctrl adds the
                // other windows' edges; then calculate_window_position's
                // edge resistance (:1299-1303).
                let mods = self.held_mods();
                let flags = crate::edge_resistance::Flags {
                    snap: mods & tuna_shell_control::MOD_SHIFT != 0,
                    windows: mods & tuna_shell_control::MOD_CTRL != 0,
                    keyboard: false,
                };
                self.move_snapping = flags.snap;
                let proposed: Point<i32, Logical> = (
                    loc_start.x + (pos.x - pointer_start.x).round() as i32,
                    loc_start.y + (pos.y - pointer_start.y).round() as i32,
                )
                    .into();
                let edges = self.move_edges.as_ref().filter(|(owner, _)| *owner == id);
                if let Some(window) = self.windows.get_mut(&id) {
                    window.geometry.loc = match edges {
                        Some((_, edges)) => edges.resist_move(window.geometry, proposed, flags),
                        None => proposed,
                    };
                }
            }
            PointerGrab::Resize {
                id,
                edges,
                pointer_start,
                geometry_start,
            } => {
                let dx = (pos.x - pointer_start.x).round() as i32;
                let dy = (pos.y - pointer_start.y).round() as i32;
                let next = resized(geometry_start, edges, dx, dy);
                let changed = self.windows.get(&id).is_some_and(|w| w.geometry != next);
                if changed {
                    if let Some(window) = self.windows.get_mut(&id) {
                        window.geometry = next;
                    }
                    let focused = self.model.focused() == Some(id);
                    self.configure(id, focused);
                }
            }
        }
        true
    }

    /// Close the strip up behind the dragged window, if its move takes it
    /// out of the layout and has not yet.
    fn leave_strip_slot(&mut self, state: &mut State) {
        if let Some(PointerGrab::StripMove { slot, .. }) = self.grab.as_mut() {
            if *slot == StripSlot::Leaving {
                *slot = StripSlot::Left;
                self.relayout_strip(state);
            }
        }
    }

    /// End the grab on button release. A move dropped at the top edge
    /// maximizes; at a side edge it tiles that half (GNOME snapping); on a
    /// Mosaic slot or miniature it takes that slot or swaps with that window,
    /// unless the grab was `cancelled` rather than let go.
    fn end_grab(&mut self, state: &mut State, cancelled: bool) {
        let point = self.grab_point();
        let Some(grab) = self.grab.take() else {
            return;
        };
        self.touch_grab = None;
        if let Some(raise) = self.grab_raise.take() {
            if self.focus_policy.grab_raises_at_end(raise.distance)
                && self.windows.contains_key(&raise.id)
            {
                self.raise_family(raise.id);
            }
        }
        if let Some(owner) = Self::strip_grab_owner(grab) {
            self.reset_strip_edge();
            if !self.strip_pointer_valid(state, owner)
                || matches!(grab, PointerGrab::StripMove { to_floating: true, .. }
                    if self.strip_floated(owner.id) != Some(true)
                        && self.strip_drag_left_output(owner.id, point))
            {
                // Reinstall only to use the common rollback, never commit
                // an actor after ownership, workspace or output changed,
                // or a column into another output's floating layer.
                self.grab = Some(grab);
                self.cancel_strip_pointer(state);
                return;
            }
            if let PointerGrab::StripMove {
                pointer_start,
                geometry_start,
                slot,
                to_floating,
                ..
            } = grab
            {
                if to_floating {
                    let drop = self.float_drop(owner.id, pointer_start, geometry_start, point);
                    self.commit_float_move(state, owner.id, drop);
                } else {
                    self.commit_strip_move(state, owner, point, slot == StripSlot::Left);
                }
            } else {
                // Direct resize no longer owns the viewport. Re-enter the
                // usual minimal focus-follow and configure path on release.
                self.strip_resize_heights.clear();
                self.follow_focus(state);
                self.relayout_strip(state);
            }
            return;
        }
        if let PointerGrab::Move {
            id,
            pointer_start,
            keyboard,
            ..
        } = grab
        {
            self.move_edges = None;
            // A click, even one that wobbles, or a keyboard move is no drag,
            // and a touch the device cancelled did not end in a drop.
            let travel = point - pointer_start;
            let dragged = travel.x.hypot(travel.y) > crate::overview::DRAG_THRESHOLD;
            if !keyboard && !cancelled && dragged {
                self.note_mosaic_drop(id);
            }
            // A user move picks the output the window returns to.
            self.note_preferred_output(state, id);
            // A snapping move never tiles, and its release is ignored: on
            // a Mosaic slot too, as is a launcher's.
            let snapped = std::mem::take(&mut self.move_snapping);
            if snapped || self.is_launcher(id) {
                return;
            }
            match self.move_snap_target(state, point) {
                Some(Snap::Maximize) => {
                    self.set_maximized(state, id, true);
                }
                Some(Snap::Tile(side)) => {
                    self.set_tiled(state, id, side);
                }
                // Not a drop: a click that ends a keyboard move, wherever
                // the pointer is, or a touch the device cancelled.
                None if keyboard || cancelled => {}
                None => self.mosaic_drop(state, id, pointer_start, point),
            }
        }
    }

    /// How a strip move of `id` holds its window with the pointer at `point`.
    fn float_drop(
        &self,
        id: u64,
        pointer_start: Point<f64, Logical>,
        geometry_start: Rectangle<i32, Logical>,
        point: Point<f64, Logical>,
    ) -> FloatDrop {
        let size = self
            .windows
            .get(&id)
            .map_or(geometry_start.size, |window| window.geometry.size);
        let delta = (point - pointer_start).to_i32_round::<i32>();
        let loc = Point::from((
            geometry_start.loc.x.saturating_add(delta.x),
            geometry_start.loc.y.saturating_add(delta.y),
        ));
        FloatDrop {
            held: Rectangle::new(loc, size),
            point,
        }
    }

    /// The screen edge or corner a move let go at `point` snaps to.
    /// `edge-tiling` governs these only, not Mosaic.
    fn move_snap_target(&self, state: &State, point: Point<f64, Logical>) -> Option<Snap> {
        if !self.workspace_policy.edge_tiling {
            return None;
        }
        snap_target_for_outputs_with_corners(
            point,
            &state.output_slices(),
            state.primary_size().w,
            self.workspace_policy.corner_tiling,
        )
    }

    /// GNOME's tile preview while a moved window is over a snap edge:
    /// the dragged window and the area it would fill on release (the
    /// work area, or one half of it). Over a Mosaic slot, a miniature or free
    /// space, it is where the window lands in the new order. A strip move shows niri's insert
    /// hint instead ([`strip_insert_hint`](Self::strip_insert_hint)),
    /// unless `org.tuna.shell.strip insert-hint` is off.
    pub fn tile_preview(&self, state: &State) -> Option<(u64, Rectangle<i32, Logical>)> {
        if let Some(PointerGrab::StripMove {
            owner,
            pointer_start,
            geometry_start,
            to_floating,
            ..
        }) = self.grab
        {
            if !self.strip_pointer_valid(state, owner) {
                return None;
            }
            if to_floating {
                let point = self.grab_point();
                let snap = self.move_snap_target(state, point)?;
                let size = floating_rect(self.windows.get(&owner.id)?).size;
                let dropped = self
                    .float_drop(owner.id, pointer_start, geometry_start, point)
                    .at(size);
                let outputs = state.output_slices();
                let output = Self::output_of(dropped, &outputs).map(|(_, rect)| *rect);
                let work = Self::placement_work_area(state, output);
                return Some((owner.id, snap.area(work)));
            }
            if !self.insert_hint {
                return None;
            }
            return self
                .strip_insert_hint(state, owner, self.grab_point())
                .map(|hint| (owner.id, hint));
        }
        // A strip window a client's toplevel drag holds shows it too.
        if let Some((owner, _, at)) = self.toplevel_strip_move(state) {
            return self
                .insert_hint
                .then(|| self.strip_insert_hint(state, owner, at))
                .flatten()
                .map(|hint| (owner.id, hint));
        }
        // update_move: no tile preview while snapping.
        if self.move_snapping {
            return None;
        }
        let Some(PointerGrab::Move {
            id,
            pointer_start,
            keyboard,
            ..
        }) = self.grab
        else {
            return None;
        };
        if self.is_launcher(id) {
            return None;
        }
        // The same precedence as `end_grab`: a screen edge, then Mosaic.
        let point = self.grab_point();
        let Some(snap) = self.move_snap_target(state, point) else {
            if keyboard {
                return None;
            }
            return self
                .mosaic_drop_preview(state, id, pointer_start, point)
                .map(|rect| (id, rect));
        };
        let work = self
            .window_work_area(state, id)
            .unwrap_or_else(|| Self::work_area(state));
        Some((id, snap.area(work)))
    }

    /// Every visible popup placed in the global space, bottom to top:
    /// window popups in stacking order, then layer-surface popups (the
    /// layers they hang off paint above windows).
    pub fn placed_popups(&self, state: &State) -> Vec<crate::popup::PlacedPopup> {
        self.placed_popups_where(state, |_| true)
    }

    /// [`Self::placed_popups`] with only the popups of the windows `keep`
    /// accepts.
    fn placed_popups_where(
        &self,
        state: &State,
        keep: impl Fn(u64) -> bool,
    ) -> Vec<crate::popup::PlacedPopup> {
        let mut out = Vec::new();
        for (id, window, geometry) in self.presented_entries() {
            // A miniature is drawn without its popups.
            if self.mosaic_stash(id).is_some() || !keep(id) {
                continue;
            }
            let geometry = self.drawn(id, geometry);
            if let Some(surface) = window.wl_surface() {
                out.extend(self.window_popups(id, &surface, geometry));
            }
        }
        for (surface, (x, y), _) in crate::layer::layer_layout(state) {
            out.extend(crate::popup::placed_popups(&surface, (x, y).into(), false));
        }
        out
    }

    /// Topmost popup containing `pos`, if any (#88).
    pub fn popup_at(
        &self,
        state: &State,
        pos: Point<f64, Logical>,
    ) -> Option<crate::popup::PlacedPopup> {
        let placed = self.placed_popups_where(state, |id| self.inside_strip_clip(id, pos));
        crate::popup::popup_at(&placed, pos).cloned()
    }

    /// Where a screen cast of window `id` has the pointer: the placement
    /// and window-geometry offset that map the global position into the
    /// window's frames. `None` when the pointer is not in the stream
    /// ([`crate::screencast::PointerHit`]), hit-tested in the order
    /// [`pointer_pick`](Self::pointer_pick) picks in.
    pub fn window_stream_pointer(
        &self,
        state: &State,
        id: u64,
        excluded: &HashSet<u64>,
    ) -> Option<(crate::popup::SurfacePlacement, Point<i32, Logical>)> {
        use crate::popup::{placed_popups, window_geometry_loc, SurfacePlacement};
        let pos = self.pointer_pos;
        let surface = self.surface_of(id)?;
        let popup = self.popup_at(state, pos);
        // This window's popup under the pointer, on screen.
        let own = popup.as_ref().filter(|popup| {
            self.presented_entries()
                .into_iter()
                .any(|(entry, _, geometry)| {
                    entry == id
                        && self
                            .window_popups(id, &surface, self.drawn(id, geometry))
                            .iter()
                            .any(|placed| placed.surface == popup.surface)
                })
        });
        let window = self.window_at(pos);
        let hit = crate::screencast::PointerHit {
            popup: popup.as_ref().map(|_| own.map(|_| id)),
            covered: self.overview_open
                || self.chrome_at(state, pos).is_some()
                || self.edge_preview_takes_press(state, pos)
                || self.tab_at(state, pos).is_some()
                || window.is_some_and(|under| self.close_dialog_hit(state, under, pos).is_some()),
            window,
        };
        if !hit.in_window_stream(id, excluded) {
            return None;
        }
        let Some(popup) = own else {
            let placement = self.drawn_placement(id, &surface)?;
            return Some((placement, window_geometry_loc(&surface)));
        };
        // A popup is drawn unscaled into the frames, from where it hangs
        // off the window geometry at their corner.
        let geo = window_geometry_loc(&surface);
        let in_frame = placed_popups(&surface, (-geo.x, -geo.y).into(), true)
            .into_iter()
            .find(|placed| placed.surface == popup.surface)?;
        let origin = (popup.origin - in_frame.origin).to_f64();
        Some((SurfacePlacement::at(origin), (0, 0).into()))
    }

    /// The surface a press at `pos` would land on (layer, unmanaged X11
    /// window or window).
    fn surface_for_click(&self, state: &State, pos: Point<f64, Logical>) -> Option<WlSurface> {
        if let Some((surface, _, _)) = self.chrome_at(state, pos) {
            return Some(surface);
        }
        let id = self.window_at(pos)?;
        if let Some((dialog, _)) = self.close_dialog_hit(state, id, pos) {
            return Some(dialog);
        }
        self.windows
            .get(&id)
            .and_then(|w| w.surface.wl_surface())
            .map(|s| s.into_owned())
    }

    /// Topmost window taking the pointer at `pos`, if any: the first
    /// one from the top whose rectangle contains it, or whose surface
    /// takes input there outside its rectangle
    /// ([`Self::border_takes_input`]). Only the active workspace is
    /// hit-testable; hidden workspaces never take focus. A window moved
    /// with a client drag is not hit (Mutter makes its actor
    /// non-reactive so the drag finds the target beneath).
    pub fn window_at(&self, pos: Point<f64, Logical>) -> Option<u64> {
        let active = self.model.active_workspace();
        let order = self.presentation_order();
        let hidden = self.mosaic_hidden_dialogs();
        let lifted = self.toplevel_strip_dragged();
        let unseen = self.hidden_windows();
        let eligible = |id: &u64| {
            !self.toplevel_dragged(*id)
                && lifted != Some(self.strip_anchor(*id))
                && !hidden.contains(id)
                && self.inside_strip_clip(*id, pos)
                && !unseen.contains(id)
                && self
                    .model
                    .window(*id)
                    .is_some_and(|entry| entry.workspace == active || self.on_all_workspaces(*id))
        };
        order
            .iter()
            .rev()
            .find(|id| {
                eligible(id)
                    && !self.mosaic_stash_covered(**id)
                    && self
                        .mosaic_stash(**id)
                        .is_some_and(|(rect, _)| contains(self.shifted(**id, rect), pos))
            })
            .copied()
            .or_else(|| {
                order.into_iter().rev().find(|id| {
                    eligible(id)
                        && self.windows.get(id).is_some_and(|w| {
                            // A stashed window is not drawn at its geometry.
                            if let Some((slot, _)) = self.mosaic_stash(*id) {
                                return contains(self.shifted(*id, slot), pos);
                            }
                            let frame = self.drawn(*id, w.geometry);
                            contains(frame, pos) || self.border_takes_input(*id, frame, pos)
                        })
                })
            })
    }

    /// The origin to report for window `id`'s `surface` with an input
    /// event at `pos`, so that `pos` minus it is the point of the surface
    /// under the pointer, touch point or tablet tool. That is where the
    /// surface is drawn: up-left of the window's rectangle by the
    /// client-side shadow. A window drawn scaled, in a Mosaic stash slot or
    /// springing to its place, undoes the scale instead.
    pub fn input_origin(
        &self,
        id: u64,
        surface: &WlSurface,
        pos: Point<f64, Logical>,
    ) -> Point<f64, Logical> {
        self.drawn_placement(id, surface)
            .map(|placement| placement.focus(pos))
            .unwrap_or_default()
    }

    /// Whether `pos`, outside the rectangle `frame` of window `id`, is on
    /// the part of its surface that takes pointer input: the resize
    /// handles a client-decorated window (every GTK4 and libadwaita
    /// application, an X11 window's frame) keeps in the invisible border
    /// around its window geometry, inside the shadow. Mutter picks a
    /// surface by its input region (`meta-surface-actor.c`
    /// `meta_surface_actor_pick`), so the pointer there is the window's
    /// and the client shows its resize cursor and starts the resize.
    /// Shadow outside the input region takes nothing: the pointer falls
    /// through to what is beneath. A surface without an input region
    /// takes input all over, as the protocol says; one with an empty
    /// region takes none outside its rectangle.
    fn border_takes_input(
        &self,
        id: u64,
        frame: Rectangle<i32, Logical>,
        pos: Point<f64, Logical>,
    ) -> bool {
        let Some(surface) = self.surface_of(id) else {
            return false;
        };
        let local = self.surface_placement(id, &surface, frame).to_local(pos);
        let local = Point::<i32, Logical>::from((local.x.floor() as i32, local.y.floor() as i32));
        buffer_size(&surface).is_some_and(|size| Rectangle::from_size(size).contains(local))
            && crate::layer::accepts_input(&surface, (local.x, local.y))
    }

    /// What lies above every managed window at `pos` and takes the
    /// pointer there: a layer surface of the shell or an unmanaged X11
    /// window, with its origin. Unmanaged X11 windows sit above the
    /// shell's `Top` layer (the top bar) and below its `Overlay` layer
    /// (its menus and dialogs), as GNOME Shell places Mutter's top window
    /// group.
    fn chrome_at(
        &self,
        state: &State,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<i32, Logical>, Chrome)> {
        let layer =
            crate::layer::topmost_layer_entry_at(state, pos.x.floor() as i32, pos.y.floor() as i32);
        #[cfg(feature = "xwayland")]
        if !matches!(layer, Some((_, _, Layer::Overlay))) {
            if let Some((surface, origin)) = self.x11_unmanaged_at(state, pos) {
                return Some((surface, origin, Chrome::Unmanaged));
            }
        }
        layer.map(|(surface, origin, _)| (surface, origin.into(), Chrome::Layer))
    }

    /// Without Xwayland every client is told where the pointer is.
    #[cfg(not(feature = "xwayland"))]
    fn surface_location(
        &self,
        _: &State,
        _: Option<&WlSurface>,
        pos: Point<f64, Logical>,
    ) -> Point<f64, Logical> {
        pos
    }

    #[cfg(not(feature = "xwayland"))]
    fn x11_unreachable(&self, _: &State, _: Point<f64, Logical>) -> bool {
        false
    }

    #[cfg(not(feature = "xwayland"))]
    fn resync_x11_pointer(&mut self, _: &mut State, _: u32) {}

    /// [`Self::surface_location`] for a pointer motion towards `target`: a
    /// held button keeps the motion with the surface it began on. The
    /// compositor keeps the real position (`State::pointer_location`).
    fn pointer_location(
        &self,
        state: &mut State,
        target: Option<&WlSurface>,
        pos: Point<f64, Logical>,
    ) -> Point<f64, Logical> {
        let held = self
            .pointer
            .as_ref()
            .filter(|_| !state.client_dnd_pointer())
            .and_then(|pointer| pointer.grab_start_data())
            .and_then(|start| start.focus);
        let location = self.surface_location(state, held.as_ref().map(|(s, _)| s).or(target), pos);
        state.pointer_reported_away = (location != pos).then_some((location, pos));
        location
    }

    /// Pointer motion: track the position, focus the window under the
    /// cursor, and deliver the motion event to it. Focusing on motion
    /// (not only on click) keeps pointer focus off the shell round-trip.
    /// Layer-shell surfaces (panel, banners) paint over windows, so they
    /// win the hit test first; without this the panel never sees motion.
    pub fn pointer_motion(&mut self, state: &mut State, pos: Point<f64, Logical>, time: u32) {
        if !pos.x.is_finite() || !pos.y.is_finite() {
            self.cancel_strip_pointer(state);
            return;
        }
        // A locked pointer stays where it is (relative motion still
        // flows); a confined one stays inside its window.
        let Some(pos) = self.constrain(state, pos) else {
            return;
        };
        let travelled = (pos.x - self.pointer_pos.x).hypot(pos.y - self.pointer_pos.y);
        self.pointer_pos = pos;
        self.background.motion(pos);
        // A window attached to the drag follows before the drag finds its
        // target (the toplevel drag's handler sees motion first).
        self.toplevel_drag_motion(state);
        // An interactive move/resize owns the pointer until release
        // (unless a touch point drives it).
        if self.touch_grab.is_none() && self.grab_motion(state, pos) {
            return;
        }
        self.sticky_motion(state, travelled);
        self.track_edge_hover(state, travelled > 0.0);
        let (target, crossing) = self.pointer_pick(state, pos);
        // A held button keeps its surface, wherever that is by now.
        let held = self
            .pointer
            .as_ref()
            .and_then(crate::pointer_grab::HeldGrab::surface);
        state.held_focus = held
            .as_ref()
            .and_then(|surface| self.held_focus(state, surface, pos));
        let heard = if held.is_some() {
            &state.held_focus
        } else {
            &target
        };
        self.pointer_local = heard.as_ref().map(|(_, origin)| pos - *origin);
        if let Some(pointer) = self.pointer.clone() {
            let before = pointer.current_focus();
            let location =
                self.pointer_location(state, target.as_ref().map(|(surface, _)| surface), pos);
            pointer.motion(
                state,
                target,
                &MotionEvent {
                    location,
                    serial: SERIAL_COUNTER.next_serial(),
                    time,
                },
            );
            // A hidden cursor belongs to the surface that hid it (#1895).
            let changed = pointer.current_focus() != before;
            state.cursor_image = crate::cursor::Pointer::status_after_focus(
                std::mem::replace(
                    &mut state.cursor_image,
                    smithay::input::pointer::CursorImageStatus::Hidden,
                ),
                changed,
            );
            // wl_seat v5+: clients act on pointer events only at a frame
            // boundary (GTK4 drops unframed clicks).
            pointer.frame(state);
        }
        if let Some(under) = crossing {
            // events.c: motion over a window checks it is alive.
            if let Some(id) = under {
                self.check_alive(id);
            }
            // A press or a closed popup re-delivers motion where the pointer
            // already is; in the strip only real motion crosses
            // ([`Self::repick_pointer_window`]).
            if self.mode != SessionMode::Scroll || travelled > 0.0 {
                self.pointer_crossing(state, under);
            }
        }
    }

    /// The surface under the pointer as `PointerLocator` reports it, with
    /// the surface-local point truncated to whole pixels
    /// (`meta_compositor_query_pointer_a11y`). That is Mutter's current
    /// surface, which a held button or a drag does not pin, so it is
    /// picked here rather than read from the seat's focus. While `locked`,
    /// only the lock surface holding the focus is described.
    pub fn pointer_under(&self, state: &State, locked: bool) -> Under {
        let pos = self.pointer_pos;
        let under = if locked {
            self.pointer
                .as_ref()
                .and_then(|pointer| pointer.current_focus())
                .filter(|surface| {
                    state
                        .output_entries()
                        .iter()
                        .any(|(name, ..)| state.lock_surface_for(name).as_ref() == Some(surface))
                })
                .map(|surface| {
                    let origin = state.lock_surface_origin(&surface);
                    (surface, origin)
                })
        } else {
            self.pointer_pick(state, pos).0
        };
        let Some((surface, origin)) = under.filter(|(surface, _)| surface.alive()) else {
            return Under::Desktop;
        };
        let local = pos - origin;
        Under::Client {
            pid: self.surface_pid(state, &surface),
            x: local.x.trunc(),
            y: local.y.trunc(),
        }
    }

    /// The process behind `surface`: an X11 window's client as the X server
    /// named it at map (see [`x11_identity`]), else the Wayland client's
    /// pinned peer. Xwayland's own connection has no pinned peer, so an X11
    /// surface is never reported as Xwayland.
    fn surface_pid(&self, state: &State, surface: &WlSurface) -> Option<u32> {
        #[cfg(feature = "xwayland")]
        {
            let carries = |x11: &X11Surface| x11.wl_surface().as_ref() == Some(surface);
            if let Some((id, _)) = self
                .windows
                .iter()
                .find(|(_, window)| window.surface.x11_surface().is_some_and(carries))
            {
                return self.x11.pinned_pid(*id);
            }
            if let Some(x11) = self.x11_unmanaged.iter().find(|x11| carries(x11)) {
                return self.x11.unmanaged_pid(x11.window_id());
            }
        }
        state.authenticated_client_pid(surface)
    }

    /// The surface the pointer at `pos` belongs to, with its origin, and
    /// the window crossing it means (`None`: no crossing to report).
    /// Popups paint over everything they hang off, so they win first;
    /// layer-shell surfaces (panel, banners) paint over windows, so they
    /// come next. Shell chrome is no window: GNOME's stage actors leave
    /// Mutter's pointer window NULL. In the overview, windows are
    /// previews the compositor draws: they never take pointer focus.
    #[allow(clippy::type_complexity)]
    fn pointer_pick(
        &self,
        state: &State,
        pos: Point<f64, Logical>,
    ) -> (
        Option<(WlSurface, Point<f64, Logical>)>,
        Option<Option<u64>>,
    ) {
        if let Some(popup) = self.popup_at(state, pos) {
            return (Some((popup.surface, popup.origin.to_f64())), None);
        }
        if let Some((surface, origin, chrome)) = self.chrome_at(state, pos) {
            // Shell chrome is no window: the pointer window becomes none.
            // An unmanaged X11 window is none either, but on a client's
            // menu or tooltip the pointer has not left the client's
            // window as far as focus goes: no crossing.
            let crossing = match chrome {
                Chrome::Layer => Some(None),
                #[cfg(feature = "xwayland")]
                Chrome::Unmanaged => None,
            };
            // Focus point is the surface origin: smithay reports
            // surface-local coordinates as event minus focus.
            return (Some((surface, origin.to_f64())), crossing);
        }
        if self.overview_open {
            return (None, None);
        }
        // An edge preview is the compositor's, over the window beneath,
        // unless it takes no clicks.
        if self.edge_preview_takes_press(state, pos) {
            return (None, None);
        }
        // Pointer focus is the window under the pointer, or nothing over
        // the bare desktop. Keyboard focus follows it only in GNOME's
        // sloppy and mouse modes (pointer_crossing).
        let under = self.window_at(pos);
        // A hung window's close dialog is part of the window (a child of
        // its actor in GNOME) and takes the pointer over it.
        if let Some(dialog) = under.and_then(|id| self.close_dialog_hit(state, id, pos)) {
            return (Some(dialog), Some(under));
        }
        let target = under
            // Nor an X11 window where Xwayland can be told nothing.
            .filter(|id| !(self.is_x11(*id) && self.x11_unreachable(state, pos)))
            // A tab segment is the compositor's, not the resize border of
            // the window around it.
            .filter(|_| self.tab_at(state, pos).is_none())
            // An attached modal dialog blocks pointer input to its parent,
            // even where the parent's content is exposed beside the dialog.
            .filter(|id| self.modal_target(*id) == *id)
            .and_then(|id| self.windows.get(&id).map(|window| (id, window)))
            .and_then(|(id, window)| {
                let surface = window.surface.wl_surface()?.into_owned();
                let origin = self.input_origin(id, &surface, pos);
                // A mapped subsurface whose input region holds the point
                // takes it, as Mutter picks the topmost surface of the
                // tree: GTK 4 draws Connections' address popover in a
                // subsurface, and a press delivered to the toplevel
                // instead lands outside the popover, which then closes.
                // Subsurfaces with an empty input region (GTK's graphics
                // offload) leave the point to the window as before.
                if let Some((sub, at)) = smithay::desktop::utils::under_from_surface_tree(
                    &surface,
                    // The point of the surface, any scale undone.
                    pos - origin,
                    (0, 0),
                    smithay::desktop::WindowSurfaceType::SUBSURFACE,
                )
                .filter(|(under, _)| *under != surface)
                {
                    return Some((sub, origin + at.to_f64()));
                }
                Some((surface, origin))
            });
        (target, Some(under))
    }

    /// Clutter's repick of the pointer actor after the scene changed
    /// under a stationary pointer (a window mapped, closed or restacked):
    /// the surface now beneath it gets `wl_pointer.enter` without any
    /// motion, as Mutter's meta_wayland_pointer_update does on the
    /// repick, so a first click on a freshly mapped window lands there
    /// (#425). An interactive move/resize, pointer constraint or a seat
    /// grab (an implicit button press) keeps its focus; a drag-and-drop's
    /// target follows the scene, as it follows the pointer.
    fn repick_pointer_surface(&mut self, state: &mut State) {
        // A close dialog moves with its window's effects, which change
        // nothing else a pick sees.
        let dialogs = self.close_dialog_places(state);
        if dialogs != self.close_dialogs_picked {
            self.close_dialogs_picked = dialogs;
            self.pointer_scene_dirty.set(true);
            self.pointer_scene_moved.set(true);
        }
        // Picking builds the popup/layer presentation. Do not rebuild an
        // unchanged scene on every idle tick, especially in click-focus
        // mode. Buffer commits conservatively invalidate the pick too.
        if !self.pointer_scene_dirty.get()
            && !state.pointer_scene_dirty
            && self.pointer_scene_revision == self.model.revision()
            && !self.strip_animating()
        {
            return;
        }
        if self.grab.is_some() {
            return;
        }
        let pointer_repick = !self.pointer_constraint_owns_motion(state)
            && self
                .pointer
                .as_ref()
                .is_some_and(|pointer| !pointer.is_grabbed() || state.client_dnd_pointer());
        let touch_drag = state.client_dnd_touch();
        if !pointer_repick && touch_drag.is_none() {
            self.resync_x11_pointer(state, state.input_time_ms());
            return;
        }
        self.pointer_scene_dirty.set(false);
        state.pointer_scene_dirty = false;
        self.pointer_scene_revision = self.model.revision();
        let time = state.input_time_ms();
        if let Some((slot, start)) = touch_drag {
            if let Some(touch) = self.touch.clone() {
                let pos = self.touch_point_for(slot).unwrap_or(start);
                let target = self.touch_target(state, pos);
                let location =
                    self.surface_location(state, target.as_ref().map(|(surface, _)| surface), pos);
                touch.motion(
                    state,
                    target,
                    &smithay::input::touch::MotionEvent {
                        slot,
                        location,
                        time,
                    },
                );
            }
        }
        if pointer_repick {
            if let Some(pointer) = self.pointer.clone() {
                let pos = self.pointer_pos;
                let (target, _) = self.pointer_pick(state, pos);
                let local = target.as_ref().map(|(_, origin)| pos - *origin);
                // The client's window springs along under the pointer: it
                // hears where the pointer is on it now.
                let moved = self.pointer_scene_moved.take() && local != self.pointer_local;
                if moved
                    || pointer.current_focus().as_ref()
                        != target.as_ref().map(|(surface, _)| surface)
                {
                    self.pointer_local = local;
                    let location = self.pointer_location(
                        state,
                        target.as_ref().map(|(surface, _)| surface),
                        pos,
                    );
                    pointer.motion(
                        state,
                        target,
                        &MotionEvent {
                            location,
                            serial: SERIAL_COUNTER.next_serial(),
                            time,
                        },
                    );
                    pointer.frame(state);
                }
            }
        }
        // A menu that opened or closed changes what Xwayland is to hear,
        // with a button held too.
        self.resync_x11_pointer(state, time);
    }

    /// GNOME's focus policy, as last read from its settings.
    pub fn focus_policy(&self) -> crate::focus_policy::FocusPolicy {
        self.focus_policy
    }

    /// Install a fresh focus policy (live `org.gnome.desktop.wm.preferences`).
    pub fn set_focus_policy(&mut self, policy: crate::focus_policy::FocusPolicy) {
        if policy == self.focus_policy {
            return;
        }
        eprintln!(
            "tuna-compositor: focus policy mode={} new_windows={} auto_raise={} delay_ms={} raise_on_click={} modifier={} resize_with_right_button={} pointer_rest={}",
            policy.mode.as_str(),
            policy.focus_new_windows.as_str(),
            policy.auto_raise,
            policy.auto_raise_delay.as_millis(),
            policy.raise_on_click,
            policy.modifier,
            policy.resize_with_right_button,
            policy.focus_change_on_pointer_rest,
        );
        // display.c prefs_changed_callback: click focus clears sticky focus.
        if !policy.mode.follows_pointer() {
            self.sticky_focus = None;
            self.pointer_rest = None;
        }
        if !policy.mode.follows_pointer() || !policy.auto_raise {
            self.auto_raise = None;
        }
        self.focus_policy = policy;
    }

    /// Model ids bottom-to-top.
    pub fn stacking_order(&self) -> &[u64] {
        &self.stacking
    }

    /// Whether pointer crossings may move keyboard focus now: sloppy or
    /// mouse mode, with no grab, strip swipe, overview, modal shell surface
    /// or popup holding input. In the scrollable strip, focus scrolls the
    /// view, so [`Self::hover_scroll_allowed`] limits it further.
    fn pointer_focus_active(&self, state: &State) -> bool {
        self.focus_policy.mode.follows_pointer() && self.pointer_input_free(state)
    }

    /// Whether resting the pointer somewhere may act: no grab, strip swipe,
    /// overview, modal shell surface or popup holds input.
    fn pointer_input_free(&self, state: &State) -> bool {
        self.grab.is_none()
            && !self.strip_swiping()
            && !self.overview_open
            && self.overview_held.is_none()
            && self.exclusive_held.is_none()
            && !self.lock_input_active
            && !state.popup_grab_active()
    }

    /// Whether pointer focus may go to `id` in the strip: showing its
    /// column scrolls the view by at most `focus-follows-mouse-max-scroll`.
    /// A window with no column to show needs no scroll.
    fn hover_scroll_allowed(&self, state: &State, id: u64) -> bool {
        if self.mode != SessionMode::Scroll {
            return true;
        }
        let view = self.strip_view_size_on(state, self.strip_owner(id));
        let limit = self.strip_hover_max_scroll * f64::from(view.w);
        self.strip_follow_offset(state, self.modal_target(id))
            .is_none_or(|target| {
                (target - self.strip_offset_of(&self.strip_key_of(id))).abs() <= limit
            })
    }

    /// Whether a crossing into `window` still holds when its delayed focus
    /// is due. The strip can scroll under a still pointer without a
    /// crossing, so there the scene is picked again; the floating desktop
    /// repicks as it changes.
    fn still_under_pointer(&self, state: &State, window: Option<u64>) -> bool {
        if self.mode != SessionMode::Scroll {
            return true;
        }
        let pos = self.pointer_pos;
        let (_, crossing) = self.pointer_pick(state, pos);
        // On a popup the pointer has not left the window beneath.
        crossing.unwrap_or_else(|| self.window_at(pos)) == window
    }

    /// Integer pointer position, as Mutter's pointer-rest poll compares it.
    fn rest_pos(&self) -> (i32, i32) {
        (self.pointer_pos.x as i32, self.pointer_pos.y as i32)
    }

    /// A crossing into `under` (`None`: no window), as Mutter's Wayland
    /// pointer reports it to meta_display_handle_window_enter.
    fn pointer_crossing(&mut self, state: &mut State, under: Option<u64>) {
        if self.pointer_window == Some(under) {
            return;
        }
        // Clutter's implicit grab holds crossings until the buttons rise;
        // the next motion or repick then crosses.
        if self
            .pointer
            .as_ref()
            .is_some_and(|pointer| pointer.is_grabbed())
        {
            return;
        }
        self.pointer_window = Some(under);
        if !self.pointer_focus_active(state) {
            return;
        }
        // An activation's sticky focus ignores crossings until the pointer
        // has moved at all.
        if self
            .sticky_focus
            .is_some_and(|sticky| sticky.distance <= 0.0)
        {
            return;
        }
        let now = std::time::Instant::now();
        if self.focus_policy.focus_change_on_pointer_rest {
            self.pointer_rest = Some(PointerRest {
                window: under,
                pos: self.rest_pos(),
                due: now + crate::focus_policy::POINTER_REST_INTERVAL,
            });
        } else {
            self.focus_mouse_mode(state, under, now);
        }
    }

    /// display.c focus_mouse_mode: focus without raising, queue auto-raise,
    /// or in mouse mode unfocus over no window. The strip keeps focus over
    /// its gaps, and refuses a window too far to scroll to.
    fn focus_mouse_mode(
        &mut self,
        state: &mut State,
        target: Option<u64>,
        now: std::time::Instant,
    ) {
        // Focus brings a miniature forward and puts another in the slot
        // under the pointer, which would be focused next, without end. It
        // takes a press.
        if target.is_some_and(|id| self.mosaic_stash(id).is_some()) {
            return;
        }
        let focused = self.model.focused();
        match self.focus_policy.focus_mouse_mode(target, focused) {
            crate::focus_policy::Enter::Focus { id, auto_raise } => {
                if !self.hover_scroll_allowed(state, id) {
                    return;
                }
                if focused != Some(self.modal_target(id)) {
                    self.apply_focus_raise(state, Some(id), false);
                } else {
                    // Hovering the focused window brings the focused
                    // output back to it. A strip navigation begun on it
                    // ends there, over the selected window.
                    if let Some(focused) = focused {
                        self.focus_output_of(focused);
                        self.sync_focused_output(state);
                    }
                    self.cancel_strip_preview(state);
                }
                if let Some(delay) = auto_raise {
                    self.auto_raise = Some((id, now + delay));
                }
            }
            crate::focus_policy::Enter::Unfocus if self.mode != SessionMode::Scroll => {
                self.apply_focus_raise(state, None, false);
            }
            crate::focus_policy::Enter::Unfocus | crate::focus_policy::Enter::Nothing => {}
        }
    }

    /// Accumulate pointer travel against sticky focus; past 50 px it lets
    /// go and the window under the pointer takes focus
    /// (invalidate_sticky_mouse_focus).
    fn sticky_motion(&mut self, state: &mut State, travelled: f64) {
        let Some(sticky) = self.sticky_focus.as_mut() else {
            return;
        };
        sticky.distance += travelled;
        if sticky.distance <= crate::focus_policy::STICKY_UNSTICK_DISTANCE {
            return;
        }
        self.sticky_focus = None;
        if let Some(under) = self.pointer_window {
            if self.pointer_focus_active(state) && self.still_under_pointer(state, under) {
                self.focus_mouse_mode(state, under, std::time::Instant::now());
            }
        }
    }

    /// Clutter's repick after the scene changed under a stationary
    /// pointer (a window mapped, closed, restacked or the workspace
    /// switched): the surface beneath gets pointer enter, and in sloppy
    /// or mouse focus mode the window crossing moves keyboard focus. Not in
    /// the strip: focus scrolls the view, which would bring the next column
    /// under the pointer and focus that too. The crossing is left
    /// unrecorded, so the next real motion makes it. Nor do windows that
    /// spring past the pointer in the mosaic take focus: it crosses into the
    /// one there once they land.
    pub fn repick_pointer_window(&mut self, state: &mut State) {
        self.repick_pointer_surface(state);
        if self.mode == SessionMode::Scroll
            || self.mosaic_animating()
            || !self.pointer_focus_active(state)
        {
            return;
        }
        let pos = self.pointer_pos;
        if self.popup_at(state, pos).is_some() {
            return;
        }
        let under = match self.chrome_at(state, pos) {
            Some((_, _, Chrome::Layer)) => None,
            // On a client's menu the pointer has not left the client.
            #[cfg(feature = "xwayland")]
            Some((_, _, Chrome::Unmanaged)) => return,
            None => self.window_at(pos),
        };
        self.pointer_crossing(state, under);
    }

    /// The next pointer-rest check, auto-raise or edge-preview dwell.
    pub fn focus_deadline(&self) -> Option<std::time::Instant> {
        self.pointer_rest
            .map(|rest| rest.due)
            .into_iter()
            .chain(self.auto_raise.map(|(_, due)| due))
            .chain(self.edge_dwell_deadline())
            .min()
    }

    /// Run the due pointer-rest check (focus_on_pointer_rest_callback) and
    /// auto-raise (window_raise_with_delay_callback), and the edge preview's
    /// dwell. Returns whether the dwell activated its preview, which needs a
    /// frame.
    pub fn run_focus_timers(&mut self, state: &mut State, now: std::time::Instant) -> bool {
        if let Some(mut rest) = self.pointer_rest.filter(|rest| now >= rest.due) {
            self.pointer_rest = None;
            let live = rest.window.is_none_or(|id| self.windows.contains_key(&id));
            if live && self.pointer_focus_active(state) {
                let pos = self.rest_pos();
                if pos != rest.pos {
                    // Still moving: poll again.
                    rest.pos = pos;
                    rest.due = now + crate::focus_policy::POINTER_REST_INTERVAL;
                    self.pointer_rest = Some(rest);
                } else if rest
                    .window
                    .is_none_or(|id| self.pointer_window == Some(Some(id)))
                    && self.still_under_pointer(state, rest.window)
                {
                    self.focus_mouse_mode(state, rest.window, now);
                }
            }
        }
        if let Some((id, _)) = self.auto_raise.filter(|(_, due)| now >= *due) {
            self.auto_raise = None;
            // Raised only when not already on top and still under the pointer.
            if self.mode == SessionMode::Gnome
                && self.stacking.last() != Some(&id)
                && self.pointer_window == Some(Some(id))
            {
                self.raise_family(id);
            }
        }
        self.run_edge_dwell(state, now)
    }

    /// Pointer button: deliver to the focused window and focus the
    /// window under the cursor on press (click-to-focus). A press on a
    /// layer-shell surface moves keyboard focus there (unless the
    /// overview park owns it, or the surface asked for no keyboard, as
    /// IBus's candidate window does) so panel menus take keys; the
    /// button itself follows pointer focus from the last motion.
    pub fn pointer_button(&mut self, state: &mut State, button: u32, pressed: bool, time: u32) {
        if pressed {
            self.cancel_edge_dwell();
            self.focus_output_at(state, self.pointer_pos);
            // A new press ends any long press in progress; one that lands
            // on the bare wallpaper begins its own below.
            self.background.cancel();
        } else {
            self.background.release(button);
        }
        let trace = std::env::var_os("TUNA_POINTER_TRACE").is_some();
        if trace {
            // Everything that decides where a press lands, before it acts:
            // the hit-tested layer (by namespace), popup and window, the
            // manager and seat grabs and the current pointer focus.
            let pos = self.pointer_pos;
            let layer =
                crate::layer::topmost_layer_at(state, pos.x.floor() as i32, pos.y.floor() as i32)
                    .map(|(surface, (x, y))| {
                        let namespace = state
                            .panel_surfaces
                            .iter()
                            .find(|record| record.surface == surface)
                            .map_or("unknown", |record| record.namespace.as_str());
                        format!("{namespace}@{x},{y}")
                    });
            let (seat_grab, focused) = self.pointer.as_ref().map_or((false, false), |pointer| {
                (pointer.is_grabbed(), pointer.current_focus().is_some())
            });
            let active = self.model.active_workspace();
            let stack: Vec<String> = self
                .presentation_order()
                .into_iter()
                .map(|id| {
                    let workspace = self.model.window(id).map(|entry| entry.workspace);
                    match self.windows.get(&id) {
                        Some(w) => {
                            let g = self.drawn(id, w.geometry);
                            format!(
                                "{id}:{},{},{}x{}:ws{workspace:?}/{active}{}",
                                g.loc.x,
                                g.loc.y,
                                g.size.w,
                                g.size.h,
                                if w.minimized { ":min" } else { "" }
                            )
                        }
                        None => format!("{id}:absent"),
                    }
                })
                .collect();
            eprintln!(
                "tuna-compositor: pointer trace: manager button received popup_grab={} move_modifier={} pressed={pressed} pos=({:.1},{:.1}) layer={layer:?} popup={} window={:?} overview={} grab={:?} seat_grab={seat_grab} focused={focused} stack={stack:?}",
                state.popup_grab_active(),
                {
                    let modifier = self.focus_policy.modifier;
                    modifier != 0 && self.held_mods() & modifier == modifier
                },
                pos.x,
                pos.y,
                self.popup_at(state, pos).is_some(),
                self.window_at(pos),
                self.overview_open,
                self.grab,
            );
        }
        // A right click while a move is held toggles where it drops; the
        // click is the compositor's, whichever button is let go first.
        if button == crate::focus_policy::BUTTON_RIGHT {
            if pressed {
                self.move_toggle_held = self.toggle_move_target(state, false);
                if self.move_toggle_held {
                    return;
                }
            } else if std::mem::take(&mut self.move_toggle_held) {
                return;
            }
        }
        // Release ends a move/resize grab. It is still delivered (unless
        // its press was swallowed): the client's press opened smithay's
        // implicit click grab, and only the matching release closes it.
        // Dropping it pinned pointer focus to the dragged window for
        // good, so the panel never saw another click (#97).
        if !pressed
            && self.touch_grab.is_none()
            && self.grab.is_some_and(|grab| {
                Self::strip_grab_owner(grab).is_none_or(|owner| owner.button == button)
            })
        {
            self.end_grab(state, false);
        }
        if pressed {
            self.resize_press = Some(ResizePress {
                button,
                time,
                double_click: None,
            });
        }
        // A blocked parent click activates its modal dialog and is consumed.
        // Do this before Super+drag so the parent cannot be moved through it.
        let strip_owned = self.grab.and_then(Self::strip_grab_owner).is_some();
        // An X11 client's pointer grab takes a press on a native window
        // or the desktop (the click outside a menu that closes it).
        #[cfg(feature = "xwayland")]
        if pressed && !strip_owned && self.x11_grab_press(state, button, time) {
            return;
        }
        // The strip's edge previews and tab indicators are the
        // compositor's own.
        if pressed
            && button == crate::focus_policy::BUTTON_LEFT
            && !strip_owned
            && (self.press_edge_preview(state, self.pointer_pos)
                || self.press_tab(state, self.pointer_pos))
        {
            self.swallowed_button = Some(button);
            return;
        }
        if pressed && button == crate::focus_policy::BUTTON_LEFT && !strip_owned {
            let pos = self.pointer_pos;
            if let Some((id, edges)) = self.full_column_edge_at(state, pos) {
                // As a press on any window's border: check it is alive,
                // and leave one its modal dialog blocks as it is.
                self.check_alive(id);
                if self.modal_blocks(state, id, pos) {
                    self.apply_focus_raise(state, Some(id), self.focus_policy.raise_on_click);
                } else {
                    self.apply_focus_raise(state, Some(id), false);
                    self.begin_resize_owned(state, id, edges, pos, Some(button));
                }
                self.swallowed_button = Some(button);
                return;
            }
        }
        if pressed && !self.overview_open && !strip_owned {
            let pos = self.pointer_pos;
            if self.chrome_at(state, pos).is_none() && self.popup_at(state, pos).is_none() {
                if let Some(id) = self.window_at(pos) {
                    if self.modal_blocks(state, id, pos) {
                        // meta_window_handle_ungrabbed_event: every press
                        // focuses and checks the window is alive.
                        self.check_alive(id);
                        self.apply_focus_raise(state, Some(id), self.focus_policy.raise_on_click);
                        self.swallowed_button = Some(button);
                        return;
                    }
                }
            }
        }
        // GNOME's window clicks (window.c meta_window_handle_ungrabbed_event):
        // with the whole mouse-button-modifier held, button 1 moves, the
        // resize button resizes from the pressed third and the menu button
        // shows the window menu; those presses stay with the compositor.
        // Any other press focuses and is delivered, raising only when
        // unmodified with raise-on-click. The strip uses the same modifier
        // and buttons; its resize grab changes the column width, or a
        // window's height inside its column (niri's Mod+drag resize).
        let mut press_raise = self.focus_policy.raise_on_click;
        if pressed && !self.overview_open && !strip_owned {
            let pos = self.pointer_pos;
            if self.chrome_at(state, pos).is_none() && self.popup_at(state, pos).is_none() {
                if let Some((id, frame)) = self
                    .window_at(pos)
                    .and_then(|id| Some((id, self.render_geometry(id)?)))
                {
                    // meta_window_handle_ungrabbed_event focuses the pressed
                    // window and checks it is alive before its modifier
                    // actions.
                    self.check_alive(id);
                    let decision = self.focus_policy.press(
                        self.held_mods(),
                        button,
                        state.shortcuts_inhibited(),
                        (frame.loc.x, frame.loc.y, frame.size.w, frame.size.h),
                        (pos.x, pos.y),
                    );
                    // Every swallowed press: the trigger machine already
                    // disarmed the Super tap on it, so releasing Super
                    // will not open the overview, and the release is
                    // swallowed with it.
                    match decision {
                        crate::focus_policy::Press::Focus { raise } => press_raise = raise,
                        crate::focus_policy::Press::Move => {
                            self.apply_focus_raise(state, Some(id), false);
                            self.begin_move_owned(state, id, pos, Some(button));
                            self.swallowed_button = Some(button);
                            return;
                        }
                        crate::focus_policy::Press::Resize { edges } => {
                            self.apply_focus_raise(state, Some(id), false);
                            self.begin_resize_owned(state, id, edges, pos, Some(button));
                            self.swallowed_button = Some(button);
                            return;
                        }
                        crate::focus_policy::Press::Menu { raise } => {
                            self.apply_focus_raise(state, Some(id), raise);
                            self.menu_requests.push((
                                id,
                                pos.x.round() as i32,
                                pos.y.round() as i32,
                            ));
                            self.swallowed_button = Some(button);
                            return;
                        }
                    }
                }
            }
        }
        let on_popup = self.popup_at(state, self.pointer_pos).is_some();
        // xdg-shell grab rule: a press on another client's surface (or on
        // nothing) dismisses the grabbed popups and is consumed, so the
        // click never reaches what is beneath. A press on a surface of
        // the grab's own client is delivered normally: that client
        // decides (a GTK panel closes one popover and opens the next).
        if pressed && !on_popup && state.popup_grab_active() {
            let target = self
                .surface_for_click(state, self.pointer_pos)
                .and_then(|s| s.client())
                .map(|c| c.id());
            if target.is_none() || target != state.popup_grab_owner() {
                state.dismiss_popup_grab();
                self.swallowed_button = Some(button);
                return;
            }
        }
        if !pressed && self.swallowed_button == Some(button) {
            self.swallowed_button = None;
            return;
        }
        if pressed && !on_popup {
            self.press_focus(state, self.pointer_pos, press_raise);
            if self.on_bare_wallpaper(state, self.pointer_pos) {
                self.background
                    .press(button, self.pointer_pos, std::time::Instant::now());
            }
        }
        // Mapping, closing or restacking a surface can change what lies
        // under a stationary pointer. Refresh enter/focus before the press;
        // releases still follow Smithay's implicit grab to their original owner.
        if pressed {
            self.pointer_motion(state, self.pointer_pos, time);
        } else {
            self.resync_x11_pointer(state, time);
        }
        if let Some(pointer) = self.pointer.clone() {
            if trace {
                eprintln!(
                    "tuna-compositor: pointer trace: client button dispatched focused={}",
                    pointer.current_focus().is_some()
                );
            }
            let serial = SERIAL_COUNTER.next_serial();
            if pressed {
                state.pointer_press_serial = Some(serial);
            }
            pointer.button(
                state,
                &ButtonEvent {
                    serial,
                    time,
                    button,
                    state: if pressed {
                        ButtonState::Pressed
                    } else {
                        ButtonState::Released
                    },
                },
            );
            if pressed {
                crate::pointer_grab::HeldGrab::take_over(state, &pointer, serial);
            }
            // wl_seat v5+: clients act on pointer events only at a
            // frame boundary (GTK4 drops unframed clicks).
            pointer.frame(state);
        }
        // A release that dropped the drag ends its window drag.
        self.end_finished_toplevel_drag(state);
    }

    /// Whether a press at `pos` lands on the wallpaper itself: nothing of
    /// a client's, the shell's or the strip's is there, the overview is
    /// closed and nothing else has the input.
    fn on_bare_wallpaper(&self, state: &State, pos: Point<f64, Logical>) -> bool {
        !self.overview_open
            && !self.lock_input_active
            && !self.input_owned(state)
            && self.popup_at(state, pos).is_none()
            && self.chrome_at(state, pos).is_none()
            && self.window_at(pos).is_none()
            && self.tab_at(state, pos).is_none()
            && !self.edge_preview_takes_press(state, pos)
    }

    /// Whether an interaction under way has the input wherever the pointer
    /// is: a window move or resize, a finger holding a strip window, a
    /// client's drag, the window switcher, or a button held from a client's
    /// surface or from a press the compositor took. A button held on the
    /// wallpaper itself holds no surface and does not count.
    fn input_owned(&self, state: &State) -> bool {
        self.grab.is_some()
            || self.strip_touch.is_some()
            || self.switcher.is_open()
            || self.swallowed_button.is_some()
            || state.client_dnd_active()
            || self
                .pointer
                .as_ref()
                .and_then(crate::pointer_grab::HeldGrab::surface)
                .is_some()
    }

    /// A primary press (or touch begin) at `pos` takes focus: a layer
    /// surface that wants the keyboard on press gets it (unless the
    /// overview park owns it, or the surface asked for no keyboard, as
    /// IBus's candidate window does), so panel menus take keys; a window
    /// is focused, and raised with `raise`. Overview presses are the
    /// runtime's (preview hits).
    fn press_focus(&mut self, state: &mut State, pos: Point<f64, Logical>, raise: bool) {
        if let Some((surface, _, chrome)) = self.chrome_at(state, pos) {
            // An unmanaged X11 window never takes the keyboard: its
            // client's own grabs route keys on the X side.
            if chrome == Chrome::Layer
                && !self.overview_open
                && crate::layer::surface_takes_keyboard_on_press(&surface)
            {
                let serial = SERIAL_COUNTER.next_serial();
                if let Some(keyboard) = self.keyboard.clone() {
                    keyboard.set_focus(state, Some(surface.clone()), serial);
                }
                state.sync_selection_focus(Some(&surface));
            }
        } else if self.overview_open {
            // Overview presses are the runtime's (preview hits).
        } else if let Some(id) = self.window_at(pos) {
            // A lock or on-demand layer can own the keyboard while the
            // model still names this window. A click must restore actual
            // seat focus even when the model's focused ID is unchanged;
            // the window's own grabbed popup holding it is the window's.
            let keyboard_matches = self.keyboard.is_none()
                || state.keyboard_focus_root() == self.keyboard_surface(state, id);
            if self.model.focused() != Some(id) || !keyboard_matches {
                // A top bar or dock with the keyboard is no dialog: a click
                // takes it from there, as in GNOME. It lets go as it hears
                // of it, and until then doesn't get it again.
                let held = self
                    .exclusive_held
                    .take_if(|surface| state.yields_keyboard_to_windows(surface));
                self.apply_focus_raise(state, Some(id), raise);
                if held.is_some() {
                    self.exclusive_held = held;
                }
            } else if raise && self.mode == SessionMode::Gnome {
                // Pointer focus leaves windows focused beneath others:
                // every raise-on-click press raises, focused or not.
                self.raise_family(id);
            }
        }
    }

    /// The last remote touchscreen left: drop the capability once
    /// [`TOUCH_RETIRE_GRACE`] has passed. GTK releases its touch device
    /// with the capability and then drops a `wl_touch.cancel` or `up` it
    /// has queued but not processed, leaving that finger down for good.
    pub fn retire_touch_capability(&mut self, now: std::time::Instant) {
        self.touch_retire_at = Some(now + TOUCH_RETIRE_GRACE);
    }

    /// Follow the touchscreens present after an input dispatch. A pending
    /// retirement keeps its grace period: an unrelated event must not drop
    /// the capability early. A touchscreen unplugged without one pending
    /// goes at once.
    pub fn sync_touch_capability(&mut self, state: &mut State, present: bool) {
        if present || self.touch_retire_at.is_none() {
            self.set_touch_capability(state, present);
        }
    }

    /// When a retired capability is due, for the loop's timed wake.
    pub fn touch_retire_deadline(&self) -> Option<std::time::Instant> {
        self.touch_retire_at
    }

    /// Drop a retired capability that is due; polled every tick.
    pub fn retire_due_touch_capability(&mut self, state: &mut State, now: std::time::Instant) {
        if self.touch_retire_at.is_some_and(|due| now >= due) {
            self.set_touch_capability(state, false);
        }
    }

    /// The seat's touch capability follows the touchscreens (Mutter's
    /// `lookup_device_capabilities`): advertised only while one is
    /// present, so toolkits bind `wl_touch` then.
    pub fn set_touch_capability(&mut self, state: &mut State, present: bool) {
        self.touch_retire_at = None;
        if present == self.touch.is_some() {
            return;
        }
        if present {
            self.touch =
                Some(state.seat_mut().add_touch_with_default_grab(|| {
                    Box::new(crate::touch_grab::SequenceDefaultGrab)
                }));
        } else {
            self.cancel_touch(state);
            state.seat_mut().remove_touch();
            self.touch = None;
        }
    }

    /// What a touch point at `pos` lands on, as Mutter picks the actor
    /// under each touch point when it begins: popups over layer surfaces
    /// over windows. In the overview, windows are compositor-drawn
    /// previews and take no touch, as they take no pointer focus; an
    /// attached modal dialog blocks its parent.
    fn touch_target(
        &self,
        state: &State,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        if let Some(popup) = self.popup_at(state, pos) {
            return Some((popup.surface, popup.origin.to_f64()));
        }
        if let Some((surface, (ox, oy))) =
            crate::layer::topmost_layer_at(state, pos.x.floor() as i32, pos.y.floor() as i32)
        {
            return Some((surface, (f64::from(ox), f64::from(oy)).into()));
        }
        if self.overview_open {
            return None;
        }
        let id = self.window_at(pos)?;
        if let Some(dialog) = self.close_dialog_hit(state, id, pos) {
            return Some(dialog);
        }
        if self.modal_target(id) != id || (self.is_x11(id) && self.x11_unreachable(state, pos)) {
            return None;
        }
        let window = self.windows.get(&id)?;
        let surface = window.surface.wl_surface()?.into_owned();
        let origin = self.input_origin(id, &surface, pos);
        Some((surface, origin))
    }

    /// A touch begin is a primary press for focus
    /// (`meta_window_handle_ungrabbed_event` treats `CLUTTER_TOUCH_BEGIN`
    /// as button 1): it focuses and raises, and with the window-action
    /// modifier held starts a move (on a strip window once it travels,
    /// see [`StripTouch`]). Returns whether the press was
    /// consumed (a popup dismissal, a blocked modal parent, a move).
    fn touch_begin_focus(
        &mut self,
        state: &mut State,
        slot: u32,
        pos: Point<f64, Logical>,
        time: u32,
    ) -> bool {
        if self.grab.is_none()
            && (self.press_edge_preview(state, pos) || self.press_tab(state, pos))
        {
            return true;
        }
        let on_popup = self.popup_at(state, pos).is_some();
        // The xdg-shell grab rule, as for a press: a touch on another
        // client's surface (or nothing) dismisses the grabbed popups and
        // is consumed.
        if !on_popup && state.popup_grab_active() {
            let target = self
                .surface_for_click(state, pos)
                .and_then(|s| s.client())
                .map(|c| c.id());
            if target.is_none() || target != state.popup_grab_owner() {
                state.dismiss_popup_grab();
                return true;
            }
        }
        if on_popup {
            return false;
        }
        let mut raise = self.focus_policy.raise_on_click;
        let layer =
            crate::layer::topmost_layer_at(state, pos.x.floor() as i32, pos.y.floor() as i32);
        if !self.overview_open && layer.is_none() && self.grab.is_none() {
            if let Some(id) = self.window_at(pos) {
                if self.modal_blocks(state, id, pos) {
                    self.apply_focus_raise(state, Some(id), raise);
                    return true;
                }
                if let Some(frame) = self.render_geometry(id) {
                    let decision = self.focus_policy.press(
                        self.held_mods(),
                        crate::tablet::BTN_LEFT,
                        state.shortcuts_inhibited(),
                        (frame.loc.x, frame.loc.y, frame.size.w, frame.size.h),
                        (pos.x, pos.y),
                    );
                    match decision {
                        crate::focus_policy::Press::Focus { raise: r } => raise = r,
                        crate::focus_policy::Press::Move => {
                            // One finger at a time works the strip.
                            if self.strip_touch.is_some() {
                                return true;
                            }
                            self.apply_focus_raise(state, Some(id), false);
                            let button = Some(crate::tablet::BTN_LEFT);
                            if let Some(owner) = self.strip_pointer_owner(state, id, button) {
                                self.cancel_client_touches(state);
                                self.strip_touch = Some(StripTouch {
                                    slot,
                                    owner,
                                    start: pos,
                                    start_time: time,
                                    scroll_x: None,
                                });
                                return true;
                            }
                            self.begin_touch_grab(state, slot, |manager, state| {
                                manager.begin_move_owned(state, id, pos, None);
                            });
                            return true;
                        }
                        crate::focus_policy::Press::Resize { edges } => {
                            self.apply_focus_raise(state, Some(id), false);
                            self.begin_touch_grab(state, slot, |manager, state| {
                                manager.begin_resize_owned(state, id, edges, pos, None);
                            });
                            return true;
                        }
                        crate::focus_policy::Press::Menu { raise } => {
                            self.apply_focus_raise(state, Some(id), raise);
                            self.menu_requests.push((
                                id,
                                pos.x.round() as i32,
                                pos.y.round() as i32,
                            ));
                            return true;
                        }
                    }
                }
            }
        }
        self.press_focus(state, pos, raise);
        false
    }

    /// Start a window move or resize driven by touch point `slot`. The
    /// grab takes the touch away from the client, which Mutter reports
    /// as `wl_touch.cancel` (a grab moves the sprite's focus).
    fn begin_touch_grab(
        &mut self,
        state: &mut State,
        slot: u32,
        begin: impl FnOnce(&mut Self, &mut State),
    ) {
        let pos = self
            .touch_points
            .get(&slot)
            .copied()
            .or_else(|| state.touch_presses.get(&slot).map(|press| press.location));
        let Some(pos) = pos else {
            return;
        };
        self.touch_grab = Some(slot);
        self.grab_pos = pos;
        begin(self, state);
        if self.grab.is_none() {
            self.touch_grab = None;
            return;
        }
        self.cancel_client_touches(state);
        self.grab_motion(state, pos);
    }

    /// A touch point began at `pos`.
    pub fn touch_down(
        &mut self,
        state: &mut State,
        slot: u32,
        pos: Point<f64, Logical>,
        time: u32,
    ) {
        let Some(touch) = self.touch.clone() else {
            return;
        };
        self.touch_swallowed.remove(&slot);
        if !pos.x.is_finite() || !pos.y.is_finite() {
            self.touch_swallowed.insert(slot);
            return;
        }
        self.touch_points.insert(slot, pos);
        self.focus_output_at(state, pos);
        // A finger coming down ends any long press in progress; the only
        // one, on the bare wallpaper, begins its own below.
        self.background.cancel();
        // A second finger during a touch move is the compositor's when it
        // toggles where the window drops.
        if self.touch_grab.is_some_and(|held| held != slot) && self.toggle_move_target(state, true)
        {
            self.touch_swallowed.insert(slot);
            return;
        }
        if self.touch_begin_focus(state, slot, pos, time) {
            if self.touch_grab != Some(slot) {
                self.touch_swallowed.insert(slot);
            }
            return;
        }
        if self.touch_points.len() == 1 && self.on_bare_wallpaper(state, pos) {
            self.background
                .touch_down(slot, pos, std::time::Instant::now());
        }
        let focus = self.touch_target(state, pos);
        let serial = SERIAL_COUNTER.next_serial();
        let location =
            self.surface_location(state, focus.as_ref().map(|(surface, _)| surface), pos);
        match &focus {
            Some((surface, _)) => {
                state.touch_presses.insert(
                    slot,
                    crate::TouchPress {
                        slot,
                        serial,
                        surface: surface.clone(),
                        location: pos,
                        told: location,
                    },
                );
            }
            None => {
                state.touch_presses.remove(&slot);
            }
        }
        touch.down(
            state,
            focus,
            &smithay::input::touch::DownEvent {
                slot: Some(slot).into(),
                location,
                serial,
                time,
            },
        );
    }

    /// A touch point moved: it stays with the surface it began on (the
    /// implicit grab), or drives the window move it started.
    pub fn touch_motion(
        &mut self,
        state: &mut State,
        slot: u32,
        pos: Point<f64, Logical>,
        time: u32,
    ) {
        if !pos.x.is_finite() || !pos.y.is_finite() {
            return;
        }
        if let Some(point) = self.touch_points.get_mut(&slot) {
            *point = pos;
            self.background.touch_motion(slot, pos);
        }
        if self.touch_grab == Some(slot) {
            self.grab_pos = pos;
            self.grab_motion(state, pos);
            return;
        }
        if let Some(touch) = self.strip_touch.filter(|touch| touch.slot == slot) {
            self.strip_touch_motion(state, touch, pos, time);
            return;
        }
        if self.touch_swallowed.contains(&slot) {
            return;
        }
        if let Some(touch) = self.touch.clone() {
            // The sequence stays with the surface it began on; the surface
            // under the point is for a touch drag-and-drop, whose target
            // follows the finger (`meta_wayland_drag_grab` on touch).
            // A window attached to that drag follows first.
            self.toplevel_drag_motion(state);
            let under = self.touch_target(state, pos);
            let held = state
                .touch_presses
                .get(&slot)
                .map(|press| press.surface.clone());
            state.held_focus = held
                .as_ref()
                .and_then(|surface| self.held_focus(state, surface, pos));
            // A drag's target is what lies under the finger.
            let heard = match state.client_dnd_touch() {
                Some(_) => under.as_ref().map(|(surface, _)| surface),
                None => held.as_ref(),
            };
            let location = self.surface_location(state, heard, pos);
            if let Some(press) = state.touch_presses.get_mut(&slot) {
                press.told = location;
            }
            touch.motion(
                state,
                under,
                &smithay::input::touch::MotionEvent {
                    slot: Some(slot).into(),
                    location,
                    time,
                },
            );
            // Not taken when another grab has the touch.
            state.held_focus = None;
        }
    }

    /// A touch point lifted.
    pub fn touch_up(&mut self, state: &mut State, slot: u32, time: u32) {
        // A lift carries no position: tell Xwayland it again should a menu
        // have opened or closed under the finger.
        if let (Some(pos), Some(press)) = (
            self.touch_points.get(&slot).copied(),
            state.touch_presses.get(&slot),
        ) {
            let told = press.told;
            if self.surface_location(state, Some(&press.surface), pos) != told {
                self.touch_motion(state, slot, pos, time);
            }
        }
        self.touch_points.remove(&slot);
        self.background.touch_up(slot);
        state.touch_presses.remove(&slot);
        let swallowed = self.touch_swallowed.remove(&slot);
        if self.touch_grab == Some(slot) {
            self.end_grab(state, false);
            return;
        }
        if let Some(touch) = self.strip_touch.filter(|touch| touch.slot == slot) {
            if touch.scroll_x.is_some() && self.strip_pointer_valid(state, touch.owner) {
                self.strip_touch = None;
                self.strip_swipe_end(state, time);
            } else {
                self.drop_strip_touch(state);
            }
            return;
        }
        if swallowed {
            return;
        }
        if let Some(touch) = self.touch.clone() {
            touch.up(
                state,
                &smithay::input::touch::UpEvent {
                    slot: Some(slot).into(),
                    serial: SERIAL_COUNTER.next_serial(),
                    time,
                },
            );
        }
        // A finger that dropped its drag ends the window drag too.
        self.end_finished_toplevel_drag(state);
    }

    /// One hardware frame of touch events ended (`wl_touch.frame`).
    pub fn touch_frame(&mut self, state: &mut State) {
        if let Some(touch) = self.touch.clone() {
            touch.frame(state);
        }
    }

    /// The compositor claimed every touch sequence (a shell gesture, a
    /// grab): each client holding one gets `wl_touch.cancel` and hears
    /// nothing more of them (`meta_wayland_touch_cancel`). The fingers'
    /// later events go nowhere until they lift.
    pub fn cancel_client_touches(&mut self, state: &mut State) {
        self.background.cancel();
        let Some(touch) = self.touch.clone() else {
            return;
        };
        if !state.touch_presses.is_empty() {
            self.touch_cancels += 1;
        }
        state.touch_presses.clear();
        // A client's touch drag cancelled with them ends in no drop, for
        // its toplevel drag too.
        state.protocols.toplevel_drag.set_cancelling(true);
        touch.cancel(state);
        state.protocols.toplevel_drag.set_cancelling(false);
        for slot in self.touch_points.keys() {
            if self.touch_grab != Some(*slot) {
                self.touch_swallowed.insert(*slot);
            }
        }
        self.end_finished_toplevel_drag(state);
    }

    /// A shell gesture or the lock took every finger, and hears their
    /// later events itself: what they did to the strip is called off and
    /// clients get `wl_touch.cancel`.
    pub fn claim_touches(&mut self, state: &mut State) {
        self.cancel_strip_touch(state);
        self.cancel_client_touches(state);
    }

    /// Call off what a finger does to the strip: its window goes back, or
    /// the view does. A mouse or tablet drag goes on.
    fn cancel_strip_touch(&mut self, state: &mut State) {
        if self.touch_grab.is_some() {
            self.cancel_strip_pointer(state);
        } else {
            self.drop_strip_touch(state);
        }
    }

    /// The device cancelled every touch (`CLUTTER_TOUCH_CANCEL`): clients
    /// get `wl_touch.cancel` and a touch-driven move ends.
    pub fn cancel_touch(&mut self, state: &mut State) {
        self.cancel_strip_touch(state);
        if self.touch_grab.is_some() {
            self.end_grab(state, true);
        }
        self.cancel_client_touches(state);
        self.touch_points.clear();
        self.touch_swallowed.clear();
    }

    /// Whether a touch at `pos` would reach a client surface.
    pub fn touch_lands_on_client(&self, state: &State, pos: Point<f64, Logical>) -> bool {
        self.touch_target(state, pos).is_some()
    }

    /// Whether a touch at `pos` would reach a top bar: not one of its
    /// menus, nor where the bar is hidden or a fullscreen window covers it.
    pub fn touch_lands_on_top_bar(&self, state: &State, pos: Point<f64, Logical>) -> bool {
        self.touch_target(state, pos)
            .is_some_and(|(surface, _)| crate::layer::is_top_bar_surface(state, &surface))
    }

    /// The seat's touch state for the compositor state file.
    pub fn touch_introspect(&self, state: &State) -> serde_json::Value {
        serde_json::json!({
            "capability": self.touch.is_some(),
            "sequences": state.touch_presses.len(),
            "client_cancels": self.touch_cancels,
            "grab": self.touch_grab.is_some(),
        })
    }

    /// gnome-shell 51 `Keyboard.setCursorLocation` and `_animateWindow`:
    /// with the keyboard at `keyboard` and the focused field's cursor at
    /// `cursor`, slide the field's window up out of the keyboard's way
    /// or back where it started, easing over `duration`
    /// (`KEYBOARD_ANIMATION_TIME`, EASE_OUT_QUAD) and ending in a real
    /// move (`_windowSlideAnimationComplete`). Only a floating window
    /// moves: Mutter's constraints hold maximized, tiled and fullscreen
    /// frames in place.
    pub fn osk_slide(
        &mut self,
        keyboard: Option<crate::osk::KeyboardBox>,
        cursor: Option<crate::osk::FieldCursor>,
        now: std::time::Duration,
        duration: std::time::Duration,
    ) {
        if let Some(id) = self.osk_slide.window() {
            if !self.windows.contains_key(&id) {
                self.let_go_osk_slide(id);
            }
        }
        let windows = &self.windows;
        let moves = self.osk_slide.update(keyboard, cursor, |id| {
            windows
                .get(&id)
                .filter(|window| window.layout == WindowLayout::Floating)
                .map(|window| window.geometry.loc.y)
        });
        for (id, to) in moves {
            let Some(window) = self.windows.get(&id) else {
                continue;
            };
            self.osk_slide_moves.retain(|slide| slide.id != id);
            let from = window.geometry.loc.y;
            if duration.is_zero() {
                self.osk_slide_set_y(id, to);
            } else {
                self.osk_slide_moves.push(OskSlideMove {
                    id,
                    from,
                    to,
                    start: now,
                    duration,
                });
            }
        }
    }

    /// Advance the keyboard's window slides to `now`.
    pub fn step_osk_slide(&mut self, now: std::time::Duration) {
        let moves = std::mem::take(&mut self.osk_slide_moves);
        for slide in moves {
            let t = now.saturating_sub(slide.start).as_secs_f64() / slide.duration.as_secs_f64();
            let eased = crate::transitions::ease_out_quad(t);
            let y = f64::from(slide.from) + f64::from(slide.to - slide.from) * eased;
            if t >= 1.0 {
                self.osk_slide_set_y(slide.id, slide.to);
            } else {
                self.osk_slide_set_y(slide.id, y.round() as i32);
                self.osk_slide_moves.push(slide);
            }
        }
    }

    /// Whether a keyboard window slide is easing.
    pub fn osk_slide_running(&self) -> bool {
        !self.osk_slide_moves.is_empty()
    }

    /// The window the keyboard slid up, for the state file.
    pub fn osk_slide_window(&self) -> Option<u64> {
        self.osk_slide.window()
    }

    /// The focused field's cursor in global coordinates: `rect` is local
    /// to `surface`, a window's toplevel surface or a popup of it (a
    /// GtkPopover's entry), which slides that window as gnome-shell's
    /// keyboard slides `global.display.focus_window` (mutter's input
    /// focus reports the cursor in stage coordinates, through the
    /// popup's own actor).
    pub fn field_cursor(
        &self,
        surface: &WlSurface,
        rect: (i32, i32, i32, i32),
    ) -> Option<crate::osk::FieldCursor> {
        let at = |id: u64, origin: Point<i32, Logical>| crate::osk::FieldCursor {
            window: id,
            y: origin.y + rect.1,
            height: rect.3,
        };
        if let Some((id, window)) = self
            .windows
            .iter()
            .find(|(_, window)| window.surface.wl_surface().as_deref() == Some(surface))
        {
            return Some(at(
                *id,
                crate::popup::surface_origin(surface, window.geometry.loc),
            ));
        }
        self.windows.iter().find_map(|(id, window)| {
            let root = window.surface.wl_surface()?;
            let origin = crate::popup::surface_origin(&root, window.geometry.loc);
            crate::popup::placed_popups(&root, origin, true)
                .into_iter()
                .find(|placed| &placed.surface == surface)
                .map(|placed| at(*id, placed.origin))
        })
    }

    fn osk_slide_set_y(&mut self, id: u64, y: i32) {
        if let Some(window) = self.windows.get_mut(&id) {
            window.geometry.loc.y = y;
        }
    }

    /// `_onFocusWindowMoving`: a window the user grabs is let go where
    /// it is, and its slide stops.
    fn let_go_osk_slide(&mut self, id: u64) {
        self.osk_slide.let_go(id);
        self.osk_slide_moves.retain(|slide| slide.id != id);
    }

    /// Scroll the client under the pointer as Mutter 51's
    /// `handle_scroll_event` (`meta-wayland-pointer.c`) does: the source
    /// as `axis_source`, the device's natural scrolling as
    /// `axis_relative_direction`, then per axis a wheel's value120 with
    /// [`WHEEL_STEP_PX`] per detent, or a finger or continuous distance
    /// in pixels as libinput reported it, and `axis_stop` for an axis
    /// that finished (`meta-wayland-pointer.c:927-967`). No acceleration
    /// or speed setting scales a scroll. Always closed by a pointer
    /// frame.
    pub fn pointer_axis(&mut self, state: &mut State, scroll: Scroll) {
        let Some(pointer) = self.pointer.clone() else {
            return;
        };
        let direction = if scroll.inverted {
            smithay::backend::input::AxisRelativeDirection::Inverted
        } else {
            smithay::backend::input::AxisRelativeDirection::Identical
        };
        let mut frame = AxisFrame::new(scroll.time).source(scroll.source.wl());
        let mut any = false;
        for (axis, amount, stopped) in [
            (Axis::Horizontal, scroll.horizontal, scroll.stop.horizontal),
            (Axis::Vertical, scroll.vertical, scroll.stop.vertical),
        ] {
            if stopped {
                any = true;
                frame = frame.stop(axis);
                continue;
            }
            if amount == 0.0 {
                continue;
            }
            any = true;
            frame = frame.relative_direction(axis, direction);
            frame = if scroll.source == ScrollSource::Wheel {
                frame
                    .value(axis, amount / 120.0 * WHEEL_STEP_PX)
                    .v120(axis, amount.round() as i32)
            } else {
                frame.value(axis, amount)
            };
        }
        if !any {
            return;
        }
        self.resync_x11_pointer(state, scroll.time);
        pointer.axis(state, frame);
        pointer.frame(state);
    }

    /// Mark the session locked as the lock engages, before the first
    /// [`Self::hold_lock_focus`] of the tick.
    pub fn set_session_locked(&mut self) {
        self.session_locked = true;
        self.strip_drift = None;
    }

    /// While locked, keyboard focus is the lock surface, or nobody when
    /// none is up (ext-session-lock-v1: nothing behind the lock has
    /// focus). Applications get wl_keyboard.leave as the session locks,
    /// as GNOME's lock screen takes focus, instead of keeping it until
    /// the first key press; [`Self::unlock_input`] hands it back on
    /// unlock.
    pub fn hold_lock_focus(
        &mut self,
        state: &mut State,
        surface: Option<&smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
    ) {
        self.session_locked = true;
        self.strip_drift = None;
        // Nor does an application go on hearing of the clipboard, and the lock
        // screen has no use for what the session copied. Reconciling a layer
        // surface behind the lock may have given it the clipboard this tick.
        state.sync_selection_focus(None);
        state.lock_focus_surface = surface.cloned();
        if let Some(keyboard) = self.keyboard.clone() {
            if keyboard.current_focus().as_ref() != surface {
                let serial = SERIAL_COUNTER.next_serial();
                match surface {
                    Some(surface) => keyboard.set_focus(state, Some(surface.clone()), serial),
                    None => clear_keyboard_focus(state, &keyboard, serial),
                }
            }
        }
    }

    /// Hand the keyboard back to whoever owns it when nothing holds it
    /// (after a popup grab): the parked overview first, then an
    /// Exclusive layer surface (the panel holding Ctrl+Alt+Tab focus
    /// keeps its keyboard across its own menus), and only then the
    /// focused window. Handing an Exclusive hold back to a window (or
    /// nothing) strands the panel inactive with GTK focus intact but no
    /// keyboard (G-PANEL-FOCUS). Unlock walks the same owners through
    /// [`Self::unlock_input`], which also honours a popup grab taken
    /// while locked and never raises.
    pub fn restore_keyboard_owner(&mut self, state: &mut State) {
        if let Some(held) = self.overview_held.clone() {
            let serial = SERIAL_COUNTER.next_serial();
            if let Some(keyboard) = self.keyboard.clone() {
                keyboard.set_focus(state, Some(held.clone()), serial);
            }
            state.sync_selection_focus(Some(&held));
        } else if let Some(exclusive) = crate::layer::exclusive_keyboard_layer(state) {
            let serial = SERIAL_COUNTER.next_serial();
            if let Some(keyboard) = self.keyboard.clone() {
                keyboard.set_focus(state, Some(exclusive.clone()), serial);
            }
            state.sync_selection_focus(Some(&exclusive));
        } else {
            let focused = self.model.focused();
            self.apply_focus(state, focused);
        }
    }

    /// The authoritative lock-to-session handoff, never a per-frame focus sync.
    /// Clear client-visible holds before entering any session surface, but keep
    /// physical/XKB state until real keyup. Trusted AT runs before this filter.
    ///
    /// The keyboard goes back to what had it, as GNOME Shell's `popModal`
    /// does. The lock dismissed the shell's popup grabs
    /// ([`crate::State::dismiss_shell_popup_grab_for_lock`]); an
    /// application's grab outlived it, revoked rather than dismissed as
    /// by GNOME's modal stage grab, and gets the keyboard back (its
    /// topmost popup); otherwise the owner a popup grab hands back to
    /// (the parked overview, an Exclusive layer, the focused window).
    pub fn unlock_input(&mut self, state: &mut State) {
        self.session_locked = false;
        state.lock_focus_surface = None;
        if let Some(keyboard) = &self.keyboard {
            self.unlock_quarantined.extend(keyboard.pressed_keys());
            keyboard.clear_forwarded_pressed_keys();
            // Even without a mapped shield the session may retain focus and
            // a pre-lock client-visible hold. A leave balances that client's
            // state before its genuine release becomes quarantined.
            clear_keyboard_focus(state, keyboard, SERIAL_COUNTER.next_serial());
        }
        // A popup grab is a logical owner, not a Smithay keyboard grab.
        // Lock input moved actual focus away; restore its deepest surface
        // without dismissing it or stealing focus for the underlying window.
        let grabbed = state.popup_grab_surface().cloned();
        // No grab to return to: the next reconcile re-delivers pointer
        // focus as after a grab.
        self.unlock_pointer_refocus = grabbed.is_none();
        let owner = grabbed
            .or_else(|| self.overview_held.clone())
            .or_else(|| crate::layer::exclusive_keyboard_layer(state));
        if let Some(surface) = owner {
            if let Some(keyboard) = self.keyboard.clone() {
                keyboard.set_focus(state, Some(surface.clone()), SERIAL_COUNTER.next_serial());
            }
            state.sync_selection_focus(Some(&surface));
        } else {
            self.apply_focus_raise(state, self.model.focused(), false);
        }
    }

    /// Consume a quarantined physical hold after the trusted AT has seen it.
    /// Releases clear real seat state too, even if another route consumes them.
    pub fn discard_quarantined_key_input(
        &mut self,
        state: &mut State,
        input: &ManagerInput,
    ) -> bool {
        let ManagerInput::Key { keycode, .. } = input else {
            return false;
        };
        let code = keycode.saturating_add(XKB_X11_OFFSET).into();
        if !self.unlock_quarantined.contains(&code) {
            return false;
        }
        self.discard_key_input(state, input);
        true
    }

    /// Route one input event to the session-lock surface and nothing
    /// else (ext-session-lock-v1): keys go to it with keyboard focus
    /// held there, the pointer acts on it at the output origin, and no
    /// compositor shortcut fires. Touchpad swipes go to it too, as
    /// pointer gestures: GNOME's unlock dialog lifts its curtain with a
    /// three-finger swipe (`unlockDialog.js:584-592`, `swipeTracker.js`
    /// `TouchpadSwipeGesture` under `UNLOCK_SCREEN`), while the global
    /// overview and workspace trackers are not allowed in that mode.
    /// Relative motion is dropped: nothing behind the lock may hear it.
    pub fn lock_input(
        &mut self,
        state: &mut State,
        surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
        input: ManagerInput,
    ) {
        self.note_modifiers(&input);
        if let Some(keyboard) = self.keyboard.clone() {
            if keyboard.current_focus().as_ref() != Some(surface) {
                keyboard.set_focus(state, Some(surface.clone()), SERIAL_COUNTER.next_serial());
            }
        }
        match input {
            ManagerInput::Key {
                keycode,
                pressed,
                time,
            } => {
                self.lock_input_active = true;
                self.keyboard_key(state, keycode, pressed, time);
                self.lock_input_active = false;
            }
            ManagerInput::Motion { pos, time } => {
                self.pointer_pos = pos;
                if let Some(pointer) = self.pointer.clone() {
                    let entering = pointer.current_focus().as_ref() != Some(surface);
                    pointer.motion(
                        state,
                        Some((surface.clone(), state.lock_surface_origin(surface))),
                        &MotionEvent {
                            location: pos,
                            serial: SERIAL_COUNTER.next_serial(),
                            time,
                        },
                    );
                    pointer.frame(state);
                    if entering {
                        Self::lock_cursor_entered(state, &pointer, surface);
                    }
                }
            }
            ManagerInput::Button {
                button,
                pressed,
                time,
            } => {
                if let Some(pointer) = self.pointer.clone() {
                    self.lock_pointer_enter(state, &pointer, surface, time);
                    let serial = SERIAL_COUNTER.next_serial();
                    if pressed {
                        state.pointer_press_serial = Some(serial);
                    }
                    pointer.button(
                        state,
                        &ButtonEvent {
                            serial,
                            time,
                            button,
                            state: if pressed {
                                ButtonState::Pressed
                            } else {
                                ButtonState::Released
                            },
                        },
                    );
                    pointer.frame(state);
                }
            }
            ManagerInput::Axis {
                horizontal,
                vertical,
                source,
                inverted,
                stop,
                time,
            } => {
                if let Some(pointer) = self.pointer.clone() {
                    self.lock_pointer_enter(state, &pointer, surface, time);
                }
                self.pointer_axis(
                    state,
                    Scroll {
                        horizontal,
                        vertical,
                        source,
                        inverted,
                        stop,
                        time,
                    },
                )
            }
            ManagerInput::SwipeBegin { fingers, time } => {
                let Some(pointer) = self.pointer.clone() else {
                    return;
                };
                self.lock_pointer_enter(state, &pointer, surface, time);
                if pointer.current_focus().as_ref() != Some(surface) {
                    // A button held elsewhere since before the lock:
                    // the swipe would reach that surface, so it goes
                    // nowhere.
                    return;
                }
                self.lock_swipe = true;
                pointer.gesture_swipe_begin(
                    state,
                    &smithay::input::pointer::GestureSwipeBeginEvent {
                        serial: SERIAL_COUNTER.next_serial(),
                        time,
                        fingers,
                    },
                );
                pointer.frame(state);
            }
            ManagerInput::SwipeUpdate { delta, time, .. } => {
                // Only a swipe that began on the lock surface goes on:
                // one begun before the lock was the session's.
                if !self.lock_swipe {
                    return;
                }
                if let Some(pointer) = self.pointer.clone() {
                    pointer.gesture_swipe_update(
                        state,
                        &smithay::input::pointer::GestureSwipeUpdateEvent { time, delta },
                    );
                    pointer.frame(state);
                }
            }
            ManagerInput::SwipeEnd { cancelled, time } => {
                if !std::mem::take(&mut self.lock_swipe) {
                    return;
                }
                if let Some(pointer) = self.pointer.clone() {
                    pointer.gesture_swipe_end(
                        state,
                        &smithay::input::pointer::GestureSwipeEndEvent {
                            serial: SERIAL_COUNTER.next_serial(),
                            time,
                            cancelled,
                        },
                    );
                    pointer.frame(state);
                }
            }
            // Touch reaches only the lock surface too, at the output
            // origin like the pointer.
            ManagerInput::TouchDown { slot, pos, time } => {
                let Some(touch) = self.touch.clone() else {
                    return;
                };
                if !pos.x.is_finite() || !pos.y.is_finite() {
                    return;
                }
                self.touch_swallowed.remove(&slot);
                self.touch_points.insert(slot, pos);
                let origin = state.lock_surface_origin(surface);
                touch.down(
                    state,
                    Some((surface.clone(), origin)),
                    &smithay::input::touch::DownEvent {
                        slot: Some(slot).into(),
                        location: pos,
                        serial: SERIAL_COUNTER.next_serial(),
                        time,
                    },
                );
            }
            ManagerInput::TouchMotion { slot, pos, time } => {
                self.touch_motion(state, slot, pos, time)
            }
            ManagerInput::TouchUp { slot, time } => self.touch_up(state, slot, time),
            ManagerInput::TouchFrame { .. } => self.touch_frame(state),
            ManagerInput::TouchCancel { .. } => self.cancel_touch(state),
            // GNOME's lock screen is the shell's own and takes no pinch
            // or hold, so no client hears them while locked.
            ManagerInput::PinchBegin { .. }
            | ManagerInput::PinchUpdate { .. }
            | ManagerInput::PinchEnd { .. }
            | ManagerInput::HoldBegin { .. }
            | ManagerInput::HoldEnd { .. } => {}
            _ => {}
        }
    }

    /// A lock surface mapped under a still pointer has had no motion to
    /// enter it, so a press or scroll would go to no surface (and a drag
    /// begun there would stay focusless under the implicit grab). Enter
    /// it where the pointer stands first, as Mutter repicks on a stage
    /// change. Never during a grab: a held button keeps its surface.
    fn lock_pointer_enter(
        &mut self,
        state: &mut State,
        pointer: &smithay::input::pointer::PointerHandle<State>,
        surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
        time: u32,
    ) {
        if pointer.is_grabbed() || pointer.current_focus().as_ref() == Some(surface) {
            return;
        }
        pointer.motion(
            state,
            Some((surface.clone(), state.lock_surface_origin(surface))),
            &MotionEvent {
                location: self.pointer_pos,
                serial: SERIAL_COUNTER.next_serial(),
                time,
            },
        );
        pointer.frame(state);
        Self::lock_cursor_entered(state, pointer, surface);
    }

    /// The pointer just entered the lock surface: whatever cursor the
    /// surface it left asked for no longer applies, and the lock client
    /// answers this enter with its own (#1879). A held button keeps the
    /// old focus, and its cursor stays unshown ([`crate::cursor::Pointer::resolve_locked`]).
    fn lock_cursor_entered(
        state: &mut State,
        pointer: &smithay::input::pointer::PointerHandle<State>,
        surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    ) {
        if pointer.current_focus().as_ref() == Some(surface) {
            state.cursor_image = smithay::input::pointer::CursorImageStatus::default_named();
        }
    }

    /// Deliver a key event to the focused window. Returns false when no
    /// keyboard capability exists.
    pub fn keyboard_key(
        &mut self,
        state: &mut State,
        keycode: u32,
        pressed: bool,
        time: u32,
    ) -> bool {
        let Some(keyboard) = self.keyboard.clone() else {
            return false;
        };
        if self.lock_input_active && !pressed {
            // A second lock may own the genuine keyup of a hold quarantined
            // by the previous unlock. Do not poison a later fresh press.
            self.unlock_quarantined
                .remove(&keycode.saturating_add(XKB_X11_OFFSET).into());
        }
        if !self.lock_input_active
            && self.discard_quarantined_key_input(
                state,
                &ManagerInput::Key {
                    keycode,
                    pressed,
                    time,
                },
            )
        {
            return true;
        }
        let move_key = pressed && !self.lock_input_active && self.keyboard_move_key(state, keycode);
        if move_key || (pressed && keycode == ESCAPE_KEYCODE && self.cancel_strip_pointer(state)) {
            keyboard.input_discard(
                state,
                keycode.saturating_add(XKB_X11_OFFSET).into(),
                KeyState::Pressed,
            );
            self.accelerators.hold(keycode, 0);
            return true;
        }
        let mode = if self.lock_input_active {
            tuna_shell_control::MODE_LOCK_SCREEN
        } else if crate::layer::exclusive_popup_keyboard_layer(state).is_some() {
            tuna_shell_control::MODE_POPUP
        } else if self.overview_open {
            tuna_shell_control::MODE_OVERVIEW
        } else {
            tuna_shell_control::MODE_NORMAL
        };
        // The release of a key whose press was consumed is swallowed.
        if !pressed
            && self
                .accelerators
                .release(keycode, time, mode, state.shortcuts_inhibited())
        {
            keyboard.input_discard(
                state,
                keycode.saturating_add(XKB_X11_OFFSET).into(),
                KeyState::Released,
            );
            return true;
        }
        let mode_mask = if self.lock_input_active {
            tuna_shell_control::MODE_LOCK_SCREEN | tuna_shell_control::MODE_UNLOCK_SCREEN
        } else {
            mode
        };
        // A window with approved shortcut inhibition receives the shell's
        // grabbed accelerators too. Lock input always remains compositor-owned.
        let inhibited = !self.lock_input_active && state.shortcuts_inhibited();
        // The duplicate key-down of a key held on a grab is consumed too.
        if pressed && self.accelerators.repeat(keycode, time, mode, inhibited) {
            keyboard.input_discard(
                state,
                keycode.saturating_add(XKB_X11_OFFSET).into(),
                KeyState::Pressed,
            );
            return true;
        }
        let grabs = if pressed && !inhibited {
            self.accelerators.active_in(mode_mask)
        } else {
            Vec::new()
        };
        // An input-method grab may hand this key back later: remember the
        // lock side it was routed on ([`crate::ime_returns`]).
        state.protocols.ime_returns.routed(keycode, pressed, time);
        // Smithay's keyboard input takes XKB codespace (evdev + 8):
        // it feeds the code straight to xkbcommon and sends
        // `raw - 8` on the wire, so passing our evdev tables through
        // unchanged would mistranslate every key and panic on codes
        // below 8 (Escape, digits) once a client holds keyboard focus.
        // `Some(None)` is a key swallowed without an action (see
        // [`lock_super_chord_is_swallowed`]).
        let lock_input = self.lock_input_active;
        let intercepted = keyboard.input::<Option<AdmittedGrab>, _>(
            state,
            keycode.saturating_add(XKB_X11_OFFSET).into(),
            if pressed {
                KeyState::Pressed
            } else {
                KeyState::Released
            },
            SERIAL_COUNTER.next_serial(),
            time,
            |_, modifiers, handle| {
                let mods = accelerator_mods(modifiers);
                let raw: Vec<u32> = handle.raw_syms().iter().map(|k| k.raw()).collect();
                if grabs.is_empty() {
                    return if lock_input && lock_super_chord_is_swallowed(mods, &raw) {
                        FilterResult::Intercept(None)
                    } else {
                        FilterResult::Forward
                    };
                }
                let modified = handle.modified_sym().raw();
                match grabs.iter().find(|(g, _)| {
                    accelerator_matches(
                        g.accelerator.keysym,
                        g.accelerator.mods,
                        &raw,
                        modified,
                        mods,
                    )
                }) {
                    Some(grab) => FilterResult::Intercept(Some(*grab)),
                    None if lock_input && lock_super_chord_is_swallowed(mods, &raw) => {
                        FilterResult::Intercept(None)
                    }
                    None => FilterResult::Forward,
                }
            },
        );
        if let Some(None) = intercepted {
            // Swallowed: its release must not reach the lock surface either.
            if pressed && !self.accelerators.is_held(keycode) {
                self.accelerators.hold(keycode, mode);
            }
        }
        if let Some(Some((grab, generation))) = intercepted {
            let action = grab.accelerator.action;
            if !self.lock_input_active
                && media_trace_enabled()
                && matches!(
                    grab.accelerator.keysym,
                    0x1008ff11 | 0x1008ff12 | 0x1008ff13 | 0x1008ffb2
                )
            {
                trace_media(
                    "media-accelerator-fired",
                    serde_json::json!({
                        "action": action, "keysym": grab.accelerator.keysym,
                        "mods": grab.accelerator.mods, "mode": mode,
                    }),
                    self.lock_input_active,
                );
            }
            self.accelerators
                .fire(keycode, (grab, generation), time, mode);
        }
        true
    }

    /// GNOME's Hide: take the window off the screen and hand focus to
    /// the next window down. Returns whether it was hidden.
    pub fn minimize(&mut self, state: &mut State, id: u64) -> bool {
        self.cancel_strip_pointer(state);
        let Some(window) = self.windows.get_mut(&id) else {
            return false;
        };
        if window.minimized {
            return true;
        }
        window.minimized = true;
        self.mosaic_land_family(id);
        // Only on being hidden: a minimized window keeps its column, and
        // navigating to that column restores it on commit.
        let parents = self.transient_parents();
        self.retain_strip_preview(state, |_, other| {
            !crate::transient_family::ancestors(other, &parents).contains(&id)
        });
        if self
            .model
            .focused()
            .is_some_and(|focused| self.hidden_by_minimize().contains(&focused))
        {
            if self.is_launcher(id) {
                let prev = self.previous_visible_window();
                self.keeping_focused_output(state, |manager, state| {
                    manager.apply_focus_raise(state, prev, false);
                });
            } else {
                let workspace = self.model.active_workspace();
                self.focus_topmost(state, workspace);
            }
        }
        self.sync_x11_iconic();
        true
    }

    /// Always on Top windows stay above every other window, and verified
    /// launchers stay above them too: a stable partition of the stacking
    /// order.
    fn keep_above_on_top(&mut self) {
        self.pointer_scene_dirty.set(true);
        let parents = self.transient_parents();
        let flags = self
            .windows
            .iter()
            .filter_map(|(id, w)| w.above.then_some(*id))
            .collect();
        let inherited =
            crate::transient_family::inherit_flags(&parents, &flags, self.windows.keys().copied());
        let launchers: HashSet<u64> = self
            .stacking
            .iter()
            .copied()
            .filter(|id| self.is_launcher_family(*id, &parents))
            .collect();
        self.stacking
            .sort_by_key(|id| (launchers.contains(id), inherited.contains(id)));
    }

    /// Whether `id` is on every workspace.
    pub fn is_sticky(&self, id: u64) -> bool {
        self.windows.get(&id).is_some_and(|w| w.sticky)
    }

    /// Whether `id` is Always on Top.
    pub fn is_above(&self, id: u64) -> bool {
        self.windows.get(&id).is_some_and(|w| w.above)
    }

    /// Whether `id` is matched as a scratch overlay window.
    pub fn is_scratch_overlay(&self, id: u64) -> bool {
        self.windows.get(&id).is_some_and(|w| w.scratch_overlay)
    }

    /// Update the active scratch overlay rules and reconcile existing
    /// windows. Returns `true` when any window's overlay state changed.
    pub fn set_scratch_overlay_windows(
        &mut self,
        state: &mut State,
        rules: crate::scratch::OverlayRules,
    ) -> bool {
        if self.scratch_rules == rules {
            return false;
        }
        self.scratch_rules = rules;
        self.reconcile_scratch_overlays(state)
    }

    fn apply_scratch_overlay_state(&mut self, state: &mut State, id: u64) -> bool {
        let matched = self.model.window(id).is_some_and(|entry| {
            self.scratch_rules
                .matches(entry.app_id.as_deref(), Some(entry.title.as_str()))
        });
        let layout = {
            let Some(window) = self.windows.get_mut(&id) else {
                return false;
            };
            if window.scratch_overlay == matched {
                return false;
            }
            window.scratch_overlay = matched;
            window.float_hidden = false;
            if matched {
                window.above = true;
                window.sticky = true;
            } else {
                window.above = false;
                window.sticky = false;
            }
            window.layout
        };
        if matched {
            if layout == WindowLayout::Strip {
                self.restore_window(id);
            }
        } else if self.mode == SessionMode::Scroll
            && !self.scroll_attached(id)
            && layout == WindowLayout::Floating
        {
            self.apply_layout(state, id, WindowLayout::Strip);
        }
        true
    }

    fn sync_scratch_overlay(&mut self, state: &mut State, id: u64) -> bool {
        if !self.apply_scratch_overlay_state(state, id) {
            return false;
        }
        self.keep_above_on_top();
        self.refresh_workspace_affinity(state);
        if self.mode == SessionMode::Scroll {
            self.follow_focus(state);
            self.relayout_strip(state);
        }
        true
    }

    fn reconcile_scratch_overlays(&mut self, state: &mut State) -> bool {
        let ids: Vec<u64> = self.windows.keys().copied().collect();
        let mut changed = false;
        for id in ids {
            if self.apply_scratch_overlay_state(state, id) {
                changed = true;
            }
        }
        if changed {
            self.keep_above_on_top();
            self.refresh_workspace_affinity(state);
            if self.mode == SessionMode::Scroll {
                self.follow_focus(state);
                self.relayout_strip(state);
            }
        }
        changed
    }

    /// Whether `id` is hidden (minimized).
    pub fn is_minimized(&self, id: u64) -> bool {
        self.windows.get(&id).is_some_and(|w| w.minimized)
    }

    /// A full-width column is told it is maximized only when its client or a
    /// window action asked for maximize; Super+F (niri `maximize-column`)
    /// sends no state, so the client keeps its rounded corners.
    fn maximize_requested_column(&self, id: u64) -> bool {
        self.maximize_requested.contains(&id)
            && self
                .windows
                .get(&id)
                .is_some_and(|window| window.layout == WindowLayout::Strip)
            && self.strip_column_width(id).full
    }

    /// Whether `id` is maximized.
    pub fn is_maximized(&self, id: u64) -> bool {
        self.windows.get(&id).is_some_and(|window| {
            window.layout == WindowLayout::Maximized
                || (window.layout == WindowLayout::Strip && self.strip_column_width(id).full)
        })
    }

    /// Carry out one of GNOME's window-menu actions on `id`.
    pub fn window_action(
        &mut self,
        state: &mut State,
        id: u64,
        action: tuna_shell_control::WindowAction,
    ) -> bool {
        use tuna_shell_control::WindowAction;
        if action == WindowAction::ToggleShowDesktop {
            return self.toggle_show_desktop(state);
        }
        if !self.windows.contains_key(&id) {
            return false;
        }
        match action {
            WindowAction::ToggleShowDesktop => unreachable!("handled above"),
            WindowAction::ToggleFullscreen => {
                let fullscreen = self.is_fullscreen(id);
                self.set_fullscreen(state, id, !fullscreen)
            }
            WindowAction::Raise => {
                self.raise_family(id);
                true
            }
            WindowAction::Lower => self.lower(id),
            WindowAction::RaiseOrLower => self.raise_or_lower(id),
            WindowAction::MaximizeVertically => self.toggle_partial_maximize(state, id, true),
            WindowAction::MaximizeHorizontally => self.toggle_partial_maximize(state, id, false),
            WindowAction::MoveToMonitor { direction } => self.move_to_monitor(state, id, direction),
            WindowAction::MoveTo { place } => self.move_to_place(state, id, place),
            WindowAction::Minimize => self.minimize(state, id),
            WindowAction::ToggleMaximize => {
                let maximized = self.is_maximized(id);
                self.set_maximized(state, id, !maximized)
            }
            WindowAction::Move => {
                self.focus(state, Some(id));
                self.begin_move(state, id);
                // mutter's keyboard move (META_GRAB_OP_KEYBOARD_MOVING).
                if let Some(PointerGrab::Move { keyboard, .. }) = self.grab.as_mut() {
                    *keyboard = true;
                }
                true
            }
            WindowAction::Resize => {
                self.focus(state, Some(id));
                // xdg_toplevel resize edge bottom_right.
                self.begin_resize(state, id, 10);
                true
            }
            WindowAction::ShowMenu => {
                // Mutter opens the keyboard window menu at the frame's
                // corner.
                let Some(loc) = self.windows.get(&id).map(|w| w.geometry.loc) else {
                    return false;
                };
                self.menu_requests.push((id, loc.x, loc.y));
                true
            }
            WindowAction::Unmaximize => self.set_maximized(state, id, false),
            WindowAction::Maximize => self.set_maximized(state, id, true),
            WindowAction::ToggleTiledLeft => self.toggle_tiled(state, id, TileSide::Left),
            WindowAction::ToggleTiledRight => self.toggle_tiled(state, id, TileSide::Right),
            WindowAction::ToggleTiledTopLeft => self.toggle_tiled(state, id, TileSide::TopLeft),
            WindowAction::ToggleTiledTopRight => self.toggle_tiled(state, id, TileSide::TopRight),
            WindowAction::ToggleTiledBottomLeft => {
                self.toggle_tiled(state, id, TileSide::BottomLeft)
            }
            WindowAction::ToggleTiledBottomRight => {
                self.toggle_tiled(state, id, TileSide::BottomRight)
            }
            WindowAction::ToggleStripFloat => self.toggle_strip_float(state, id),
            WindowAction::ToggleMosaicFloat => self.toggle_mosaic_float(state, id),
            WindowAction::ToggleCaptureExclusion => self.toggle_capture_exclusion(id),
            WindowAction::MoveToWorkspace { workspace } => {
                self.move_to_workspace(state, id, workspace)
            }
            WindowAction::ToggleSticky => {
                if let Some(window) = self.windows.get_mut(&id) {
                    window.sticky = !window.sticky;
                }
                self.refresh_workspace_affinity(state);
                true
            }
            WindowAction::ToggleAbove => {
                if let Some(window) = self.windows.get_mut(&id) {
                    window.above = !window.above;
                }
                self.keep_above_on_top();
                true
            }
            WindowAction::MoveToWorkspaceLeft | WindowAction::MoveToWorkspaceRight => {
                let Some(current) = self.model.window(id).map(|e| e.workspace) else {
                    return false;
                };
                let target = if action == WindowAction::MoveToWorkspaceLeft {
                    match current.checked_sub(1) {
                        Some(t) => t,
                        None => {
                            return self.prepend_workspace_with(state, id).unwrap_or(false);
                        }
                    }
                } else {
                    current.saturating_add(1)
                };
                // Mutter moves the window and leaves the view where it is.
                self.move_to_workspace(state, id, target)
            }
        }
    }

    /// GNOME's `show-desktop` (mutter `handle_show_desktop`): hide every
    /// window on the active workspace, or, when this workspace is
    /// already showing the desktop, bring back what that hid and focus
    /// the top one. Windows hidden before stay hidden.
    pub fn toggle_show_desktop(&mut self, state: &mut State) -> bool {
        let workspace = self.model.active_workspace();
        if let Some(hidden) = self.showing_desktop.remove(&workspace) {
            self.unshow_desktop(hidden);
            self.focus_topmost(state, workspace);
            return true;
        }
        let minimized = self.hidden_by_minimize();
        let shown: Vec<u64> = self
            .stacking
            .iter()
            .copied()
            .filter(|id| {
                self.windows.contains_key(id)
                    && !minimized.contains(id)
                    && (self.on_all_workspaces(*id)
                        || self
                            .model
                            .window(*id)
                            .is_some_and(|entry| entry.workspace == workspace))
            })
            .collect();
        self.cancel_strip_pointer(state);
        for id in &shown {
            if let Some(window) = self.windows.get_mut(id) {
                window.minimized = true;
            }
            self.mosaic_land_family(*id);
        }
        self.sync_x11_iconic();
        self.apply_focus(state, None);
        eprintln!(
            "tuna-compositor: showing the desktop on workspace {workspace} ({} hidden)",
            shown.len()
        );
        self.showing_desktop.insert(workspace, shown);
        true
    }

    /// Bring back the windows `show-desktop` hid, in their old stacking
    /// order (mutter `meta_workspace_unshow_desktop`).
    fn unshow_desktop(&mut self, hidden: Vec<u64>) {
        for id in hidden {
            let Some(window) = self.windows.get_mut(&id) else {
                continue;
            };
            window.minimized = false;
            self.raise_family(id);
        }
        self.sync_x11_iconic();
        eprintln!("tuna-compositor: desktop no longer shown");
    }

    /// Whether `show-desktop` is in effect on `workspace`.
    pub fn showing_desktop(&self, workspace: u32) -> bool {
        self.showing_desktop.contains_key(&workspace)
    }

    /// Activating a window while its workspace shows the desktop ends
    /// it, as mutter's `meta_window_activate_full` does.
    fn end_show_desktop_for(&mut self, id: u64) {
        let workspace = self.model.window(id).map(|entry| entry.workspace);
        let workspace = match workspace {
            Some(workspace) if self.showing_desktop.contains_key(&workspace) => workspace,
            _ if self.on_all_workspaces(id) => self.model.active_workspace(),
            _ => return,
        };
        if let Some(hidden) = self.showing_desktop.remove(&workspace) {
            self.unshow_desktop(hidden);
        }
    }

    /// GNOME's `lower`: under every other window (Always on Top windows
    /// stay above it).
    fn lower(&mut self, id: u64) -> bool {
        if self.is_launcher(id) {
            return false;
        }
        let parents = self.transient_parents();
        let family: Vec<u64> = self
            .stacking
            .iter()
            .copied()
            .filter(|w| *w == id || crate::transient_family::ancestors(*w, &parents).contains(&id))
            .collect();
        self.stacking.retain(|w| !family.contains(w));
        let mut stacking = family;
        stacking.append(&mut self.stacking);
        self.stacking = stacking;
        self.keep_above_on_top();
        true
    }

    /// Mutter's `handle_raise_or_lower`: lower a window that is on top,
    /// or that no shown window above it overlaps; raise it otherwise.
    fn raise_or_lower(&mut self, id: u64) -> bool {
        let Some(geometry) = self.geometry(id) else {
            return false;
        };
        let shown = self.shown_in(id, geometry);
        let hidden = self.hidden_windows();
        let active = self.model.active_workspace();
        let position = self.stacking.iter().position(|w| *w == id);
        let obscured = position.is_some_and(|at| {
            self.stacking[at + 1..].iter().any(|above| {
                !hidden.contains(above)
                    && (self.on_all_workspaces(*above)
                        || self
                            .model
                            .window(*above)
                            .is_some_and(|entry| entry.workspace == active))
                    && self
                        .geometry(*above)
                        .and_then(|rect| self.shown_in(*above, rect))
                        .zip(shown)
                        .is_some_and(|(rect, shown)| rect.overlaps(shown))
            })
        });
        if obscured {
            self.raise_family(id);
            true
        } else {
            self.lower(id)
        }
    }

    /// The work area of the output a window is on (the one its floating
    /// rectangle overlaps most, else the primary): mutter's
    /// `meta_window_get_work_area_current_monitor`.
    fn window_work_area(&self, state: &State, id: u64) -> Option<Rectangle<i32, Logical>> {
        let window = self.windows.get(&id)?;
        let outputs = state.output_slices();
        let output = self
            .output_on(id, floating_rect(window), &outputs)
            .map(|(_, rect)| *rect);
        Some(Self::placement_work_area(state, output))
    }

    /// `maximize-vertically` / `maximize-horizontally` on a floating
    /// window: stretch it across the work area on that axis, or put that
    /// axis back. A maximized window is restored instead, and the strip
    /// keeps its columns.
    fn toggle_partial_maximize(&mut self, state: &mut State, id: u64, vertical: bool) -> bool {
        if self.strip_rules(id) || self.is_launcher(id) {
            return false;
        }
        match self.window_layout(id) {
            Some(WindowLayout::Floating) => {}
            Some(_) => return self.restore_window(id),
            None => return false,
        }
        let Some(work) = self.window_work_area(state, id) else {
            return false;
        };
        let Some(old) = self.geometry(id) else {
            return false;
        };
        let entry = self.partial_maximized.entry(id).or_default();
        let mut geometry = old;
        let axis = if vertical {
            &mut entry.vertical
        } else {
            &mut entry.horizontal
        };
        let filled = if vertical {
            (old.loc.y, old.size.h) == (work.loc.y, work.size.h)
        } else {
            (old.loc.x, old.size.w) == (work.loc.x, work.size.w)
        };
        match axis.take() {
            Some((at, len)) if filled => {
                if vertical {
                    (geometry.loc.y, geometry.size.h) = (at, len);
                } else {
                    (geometry.loc.x, geometry.size.w) = (at, len);
                }
            }
            _ => {
                if vertical {
                    *axis = Some((old.loc.y, old.size.h));
                    (geometry.loc.y, geometry.size.h) = (work.loc.y, work.size.h);
                } else {
                    *axis = Some((old.loc.x, old.size.w));
                    (geometry.loc.x, geometry.size.w) = (work.loc.x, work.size.w);
                }
            }
        }
        if entry.vertical.is_none() && entry.horizontal.is_none() {
            self.partial_maximized.remove(&id);
        }
        if let Some(window) = self.windows.get_mut(&id) {
            window.geometry = geometry;
        }
        self.configure(id, self.model.focused() == Some(id));
        self.note_size_change(id, old);
        true
    }

    /// Mutter's `handle_move_to_monitor`: move a window to the monitor
    /// next to its own that way (`meta_monitor_manager_get_logical_monitor_neighbor`),
    /// keeping its place there and its layout. No monitor that way, no move.
    fn move_to_monitor(
        &mut self,
        state: &mut State,
        id: u64,
        direction: tuna_shell_control::Direction,
    ) -> bool {
        if self.strip_rules(id) {
            return self.move_column_to_monitor(state, id, direction);
        }
        let outputs = state.output_slices();
        let Some(window) = self.windows.get(&id) else {
            return false;
        };
        let current = Self::output_of(floating_rect(window), &outputs)
            .map(|(_, rect)| *rect)
            .or_else(|| {
                let primary = state.primary_output_name()?;
                outputs
                    .iter()
                    .find(|(name, _)| *name == primary)
                    .map(|(_, rect)| *rect)
            });
        let Some(current) = current else {
            return false;
        };
        let Some(name) = monitor_neighbor(current, &outputs, direction) else {
            return false;
        };
        let layout = window.layout;
        self.move_to_output(state, id, &name);
        // A floating window of scroll mode has its home there too.
        if self.mode == SessionMode::Scroll {
            if let Some(window) = self.windows.get_mut(&id) {
                window.strip_output.clone_from(&name);
            }
            if self.model.focused() == Some(id) {
                self.focus_output_of(id);
                self.sync_focused_output(state);
            }
        }
        match layout {
            WindowLayout::Floating => {
                self.configure(id, self.model.focused() == Some(id));
                true
            }
            layout => self.apply_layout(state, id, layout),
        }
    }

    /// Scroll mode's move-to-monitor (ADR 0019 slice 7): the whole column
    /// of `id` goes to the neighbour's visible strip, right of the column
    /// focused last there, and that output is its home. Focus follows a
    /// column that had it. False, with nothing changed, without an output
    /// that way.
    fn move_column_to_monitor(
        &mut self,
        state: &mut State,
        id: u64,
        direction: tuna_shell_control::Direction,
    ) -> bool {
        let anchor = self.strip_anchor(id);
        // A dialog over a floating window goes with it.
        if self.strip_floated(anchor) == Some(true) {
            return self.move_to_monitor(state, anchor, direction);
        }
        let from = self.strip_key_of(anchor);
        let outputs = &self.strip_output_rects;
        let Some(name) = outputs
            .iter()
            .find(|(output, _)| *output == from.output)
            .and_then(|(_, current)| monitor_neighbor(*current, outputs, direction))
        else {
            return false;
        };
        self.move_column_to(state, anchor, &name)
    }

    /// Put the whole column of `id` on the visible strip of output `name`,
    /// right of the column focused last there, and make that its home.
    fn move_column_to(&mut self, state: &mut State, id: u64, name: &str) -> bool {
        let anchor = self.strip_anchor(id);
        let from = self.strip_key_of(anchor);
        let Some(workspace) = self.model.window(anchor).map(|entry| entry.workspace) else {
            return false;
        };
        let mut columns = self.strip_columns_on(&from);
        let Some((index, _)) = Self::strip_locate(&columns, anchor) else {
            return false;
        };
        let (column, members) = columns.swap_remove(index);
        self.cancel_strip_pointer(state);
        let follows = self
            .strip_focused()
            .filter(|focused| members.contains(&self.strip_anchor(*focused)));
        let to = self.key_for(name, workspace);
        let mut arranged = self.strip_columns_on(&to);
        let slot = self
            .focus_history
            .iter()
            .find_map(|id| Self::strip_locate(&arranged, self.strip_anchor(*id)))
            .map_or(arranged.len(), |(last, _)| last + 1);
        arranged.insert(slot, (column, members.clone()));
        for &member in &members {
            self.move_to_output(state, member, name);
            if let Some(window) = self.windows.get_mut(&member) {
                name.clone_into(&mut window.strip_output);
            }
        }
        if !self.write_strip_columns(&to, arranged) {
            return false;
        }
        self.follow_sticky_strips();
        if let Some(focused) = follows {
            self.apply_focus(state, Some(focused));
            self.focus_output_of(focused);
            self.sync_focused_output(state);
        }
        for &member in &members {
            if let Some(layout) = self.window_layout(member) {
                self.apply_layout(state, member, layout);
            }
        }
        self.refit_strip_view(state, &from);
        match follows {
            Some(focused) => self.follow_strip_column(state, focused),
            None => self.refit_strip_view(state, &to),
        }
        self.relayout_strip(state);
        true
    }

    /// niri `focus-monitor-*` (ADR 0019 slice 8): the focused output
    /// becomes the neighbour that way, and the column last focused in its
    /// strip gets the keyboard, or no window on an empty one. False, with
    /// nothing changed, without another output on that axis; with one only
    /// the other way, true and nothing changes.
    fn focus_monitor(
        &mut self,
        state: &mut State,
        direction: tuna_shell_control::Direction,
    ) -> bool {
        use tuna_shell_control::Direction as D;
        let back = match direction {
            D::Left => D::Right,
            D::Right => D::Left,
            D::Up => D::Down,
            D::Down => D::Up,
        };
        let outputs = &self.strip_output_rects;
        let focused = self.focused_output();
        let Some(&(_, current)) = outputs.iter().find(|(name, _)| name == focused) else {
            return false;
        };
        let Some(name) = monitor_neighbor(current, outputs, direction) else {
            return monitor_neighbor(current, outputs, back).is_some();
        };
        self.commit_strip_preview(state);
        self.cancel_strip_pointer(state);
        let target = self.strip_last_focused(&self.key_for(&name, self.model.active_workspace()));
        self.apply_focus(state, target);
        self.focus_output_named(state, name);
        if let Some(id) = target {
            self.follow_strip_column(state, id);
        }
        self.relayout_strip(state);
        true
    }

    /// Mutter's `handle_move_to_corner_*`, `handle_move_to_side_*` and
    /// `handle_move_to_center`: move a floating window's frame to that
    /// place in its monitor's work area, keeping its size.
    fn move_to_place(
        &mut self,
        state: &mut State,
        id: u64,
        place: tuna_shell_control::WindowPlace,
    ) -> bool {
        use tuna_shell_control::WindowPlace as P;
        if self.strip_rules(id) || self.window_layout(id) != Some(WindowLayout::Floating) {
            return false;
        }
        let (Some(work), Some(frame)) = (self.window_work_area(state, id), self.geometry(id))
        else {
            return false;
        };
        let x = match place {
            P::NorthWest | P::West | P::SouthWest => work.loc.x,
            P::North | P::South => frame.loc.x,
            P::NorthEast | P::East | P::SouthEast => work.loc.x + work.size.w - frame.size.w,
            P::Center => work.loc.x + (work.size.w - frame.size.w) / 2,
        };
        let y = match place {
            P::NorthWest | P::North | P::NorthEast => work.loc.y,
            P::West | P::East => frame.loc.y,
            P::SouthWest | P::South | P::SouthEast => work.loc.y + work.size.h - frame.size.h,
            P::Center => work.loc.y + (work.size.h - frame.size.h) / 2,
        };
        if let Some(window) = self.windows.get_mut(&id) {
            window.geometry.loc = (x, y).into();
        }
        self.configure(id, self.model.focused() == Some(id));
        true
    }

    /// Whether the window has a workspace to its left (and always one
    /// to its right: GNOME's workspaces are dynamic).
    pub fn workspace_left_of(&self, id: u64) -> bool {
        !self.on_all_workspaces(id) && self.model.window(id).is_some_and(|e| e.workspace > 0)
    }

    pub fn workspace_right_of(&self, id: u64) -> bool {
        !self.on_all_workspaces(id)
            && self.model.window(id).is_some_and(|entry| {
                entry
                    .workspace
                    .checked_add(1)
                    .is_some_and(|next| self.model.workspace_allowed(next))
            })
    }

    /// GNOME's popup for the active workspace: `(index, count)`.
    pub fn workspace_popup(&self) -> (u32, u32) {
        let active = self.model.active_workspace();
        let occupied = self
            .model
            .windows()
            .filter(|w| !w.on_all_workspaces)
            .map(|w| w.workspace)
            .max();
        (
            active,
            self.model
                .fixed_workspace_count()
                .unwrap_or_else(|| tuna_shell_control::dynamic_workspace_count(occupied, active)),
        )
    }

    /// Workspace-switcher popups since the last call.
    pub fn take_workspace_popups(&mut self) -> Vec<(u32, u32)> {
        std::mem::take(&mut self.workspace_popups)
    }

    /// A workspace key the shell owns ran into an edge: `direction`'s sign
    /// (-1 before the first workspace, 1 past the last) is what
    /// [`Self::take_edge_bump`] returns next. A zero direction is ignored.
    pub fn set_edge_bump(&mut self, direction: i32) {
        if direction != 0 {
            self.edge_bump = Some(direction.signum());
        }
    }

    /// The edge a workspace key or wheel step ran into since the last
    /// call: -1 before the first workspace, 1 past the last.
    pub fn take_edge_bump(&mut self) -> Option<i32> {
        self.edge_bump.take()
    }

    /// Window-menu requests since the last call: `(window, x, y)`.
    pub fn take_menu_requests(&mut self) -> Vec<(u64, i32, i32)> {
        std::mem::take(&mut self.menu_requests)
    }

    /// When an armed long press on the wallpaper is due.
    pub fn background_menu_deadline(&self) -> Option<std::time::Instant> {
        self.background.deadline()
    }

    /// The shell's `BackgroundMenu` messages for the right clicks and long
    /// presses on the bare wallpaper recognized by `now`: where each
    /// opens, local to the output it is on. Nothing opens over the lock
    /// screen or the overview, or during another interaction
    /// ([`Self::input_owned`]), even one begun since the press.
    pub fn take_background_menus(
        &mut self,
        state: &State,
        now: std::time::Instant,
        locked: bool,
    ) -> Vec<tuna_shell_control::Message> {
        if locked || self.lock_input_active || self.overview_open || self.input_owned(state) {
            self.background.cancel();
            self.background.take();
            return Vec::new();
        }
        self.background.tick(now);
        let slices = state.output_slices();
        self.background
            .take()
            .into_iter()
            .map(|at| {
                let (x, y) = (at.x.floor() as i32, at.y.floor() as i32);
                let slice = slices
                    .iter()
                    .find(|(_, area)| area.contains((x, y)))
                    .or_else(|| slices.first());
                let (connector, origin) = match slice {
                    Some((name, area)) => (Some(name.clone()), area.loc),
                    None => (None, (0, 0).into()),
                };
                tuna_shell_control::Message::BackgroundMenu {
                    connector,
                    x: x - origin.x,
                    y: y - origin.y,
                }
            })
            .collect()
    }

    /// Replace the accelerator grabs (org.gnome.Shell GrabAccelerators).
    pub fn set_accelerators(&mut self, accelerators: Vec<tuna_shell_control::Accelerator>) {
        self.set_accelerator_grabs(
            accelerators
                .into_iter()
                .map(|accelerator| tuna_shell_control::AcceleratorGrab {
                    accelerator,
                    flags: 0,
                })
                .collect(),
        );
    }

    /// Atomic replacement (typed GrabAccelerators). Unchanged grabs keep
    /// their admission generation; removed and re-created grabs get a
    /// new one, so an earlier physical press cannot report to them.
    pub fn set_accelerator_grabs(&mut self, grabs: Vec<tuna_shell_control::AcceleratorGrab>) {
        self.accelerators.set_grabs(grabs);
    }

    /// Crossing the lock boundary invalidates pre-lock repeats and
    /// releases; the physical keys stay owned until their real release.
    pub fn invalidate_held_accelerators(&mut self) {
        self.accelerators.invalidate_held();
    }

    /// Releases of GRAB_TRIGGER_RELEASE grabs since the last call:
    /// `(action, time, mode)`.
    pub fn take_accelerators_released(&mut self) -> Vec<(u32, u32, u32)> {
        self.accelerators.take_released()
    }

    pub fn trace_media_accelerators(&self, locked: bool) {
        if locked || !media_trace_enabled() {
            return;
        }
        trace_media(
            "accelerators-runtime-applied",
            serde_json::json!({
                "media": self.accelerators.installed().iter()
                    .filter(|a| matches!(a.keysym, 0x1008ff11 | 0x1008ff12 | 0x1008ff13 | 0x1008ffb2))
                    .map(|a| [a.action, a.keysym, a.mods, a.modes]).collect::<Vec<_>>(),
            }),
            locked,
        );
    }

    /// Replace the switcher's chords (the shell's GNOME keybindings).
    pub fn set_switcher_keys(&mut self, keys: Vec<tuna_shell_control::SwitcherKey>) {
        self.switcher.set_keys(keys);
    }

    /// The keys that lock the session: keysym and `MOD_*` bits. A press
    /// that fires a grab of one is for [`Self::take_lock_pressed`] and not
    /// for the shell.
    pub fn set_lock_keys(&mut self, keys: Vec<(u32, u32)>) {
        self.accelerators.set_lock_keys(keys);
    }

    /// Whether `input` presses a key that locks the session, for while the
    /// recovery overlay takes the keys and no grab fires.
    pub fn lock_key_pressed(&self, state: &mut State, input: &ManagerInput) -> bool {
        let ManagerInput::Key {
            keycode,
            pressed: true,
            ..
        } = input
        else {
            return false;
        };
        let Some(keyboard) = self.keyboard.clone() else {
            return false;
        };
        let mods = accelerator_mods(&keyboard.modifier_state());
        let code = keycode.saturating_add(XKB_X11_OFFSET).into();
        let (raw, modified) = keyboard.with_xkb_state(state, |context| {
            let Ok(xkb) = context.xkb().lock() else {
                return (Vec::new(), 0);
            };
            key_syms(&xkb, code)
        });
        self.accelerators.locks(&raw, modified, mods)
    }

    /// Whether a key that locks the session was pressed since the last call.
    pub fn take_lock_pressed(&mut self) -> bool {
        self.accelerators.take_lock_pressed()
    }

    /// Accelerators fired since the last call: `(action, time, mode)`.
    pub fn take_accelerators_fired(&mut self) -> Vec<(u32, u32, u32)> {
        self.accelerators.take_fired()
    }

    /// Move a window by a delta, keeping it on its workspace. A manual
    /// move from a managed layout restores the stashed geometry first
    /// (GNOME drag-off shape), then applies the delta.
    pub fn move_window(&mut self, id: u64, dx: i32, dy: i32) -> bool {
        self.settle(id);
        if !self.restore_layout(id) {
            return false;
        }
        let Some(window) = self.windows.get_mut(&id) else {
            return false;
        };
        let loc = window.geometry.loc;
        window.geometry.loc = (loc.x + dx, loc.y + dy).into();
        true
    }

    /// Resize a window and advertise the new size via configure. A
    /// manual resize from a managed layout restores the stashed
    /// geometry first, then applies the new size.
    pub fn resize_window(&mut self, id: u64, width: i32, height: i32) -> bool {
        self.settle(id);
        if width <= 0 || height <= 0 {
            return false;
        }
        if !self.restore_layout(id) {
            return false;
        }
        let Some(window) = self.windows.get_mut(&id) else {
            return false;
        };
        window.geometry.size = (width, height).into();
        self.configure(id, self.model.focused() == Some(id));
        true
    }

    /// Return a window to floating: pop the stashed geometry when one
    /// was kept, otherwise keep the current geometry. Returns false
    /// for unknown ids.
    fn restore_layout(&mut self, id: u64) -> bool {
        let Some(window) = self.windows.get_mut(&id) else {
            return false;
        };
        if window.layout != WindowLayout::Floating {
            if let Some(restore) = window.restore.take() {
                window.geometry = restore;
            }
            window.set_layout(WindowLayout::Floating);
            window.restore = None;
            // Never placed floating (opened in scroll mode before its
            // first commit): a Wayland client picks its own
            // size from an empty configure and is placed at it, instead
            // of every such window taking the same default rectangle
            // (#1676). X11 clients keep the stashed rectangle.
            if std::mem::take(&mut window.restore_unplaced)
                && matches!(
                    window.surface.underlying_surface(),
                    WindowSurface::Wayland(_)
                )
            {
                window.unplaced = true;
                window.awaits_own_size = true;
            }
        }
        true
    }

    /// Current presentation layout, if the window is managed.
    pub fn window_layout(&self, id: u64) -> Option<WindowLayout> {
        self.windows.get(&id).map(|window| window.layout)
    }

    /// Ask a window's client to close (polite `close` request). The
    /// client unmaps itself; `reconcile` drops it on the next tick and
    /// focus falls back. False for unknown ids. Like `meta_window_delete`,
    /// the request checks the window is alive.
    pub fn close_window(&mut self, id: u64) -> bool {
        let Some(window) = self.windows.get(&id) else {
            return false;
        };
        match window.surface.underlying_surface() {
            WindowSurface::Wayland(toplevel) => {
                toplevel.send_close();
            }
            #[cfg(feature = "xwayland")]
            WindowSurface::X11(surface) => {
                if surface.close().is_err() {
                    eprintln!("tuna-compositor: window {id} X11 close refused");
                    return false;
                }
            }
        }
        eprintln!("tuna-compositor: window {id} close requested");
        self.check_alive(id);
        true
    }

    /// Close the focused window, if any.
    pub fn close_focused(&mut self) -> bool {
        self.strip_focused().is_some_and(|id| self.close_window(id))
    }

    /// Work area a maximized window fills: the output minus the shell
    /// panel strip ([`WORK_AREA_TOP`]) and whatever else layer surfaces
    /// reserve on it with exclusive zones (a fixed Dash to Dock dock, as
    /// Mutter's struts shrink `meta_workspace_get_work_area`).
    fn work_area(state: &State) -> Rectangle<i32, Logical> {
        let primary = state.primary_size();
        let (w, h) = (primary.w.max(0), primary.h.max(0));
        work_area_within(w, h, state.primary_reserved())
    }

    /// The primary output's rectangle in the global space.
    fn primary_rect(state: &State) -> Option<Rectangle<i32, Logical>> {
        state
            .outputs
            .iter()
            .find(|entry| entry.primary)
            .map(|entry| Rectangle::new(entry.loc.into(), entry.size))
    }

    /// The space between two strip windows: the gap and both borders.
    /// Every strip size is a window's own, so together with
    /// [`Self::strip_area`] this leaves the gap outside each border.
    fn strip_layout_gap(&self) -> i32 {
        self.strip_gap + 2 * self.strip_border.width
    }

    /// The part of the work area the strip shows: `work` less the struts.
    /// Neighbouring columns are still drawn through the struts, as niri
    /// draws them.
    fn strip_view_area(&self, work: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
        let min = |window: i32| window + 2 * (self.strip_gap + self.strip_border.width);
        self.strip_struts.inset(
            work,
            (min(MIN_WINDOW_SIZE.0), min(MIN_WINDOW_SIZE.1)).into(),
        )
    }

    /// What the strip is laid out and scrolled in: [`Self::strip_view_area`]
    /// grown by a border on every side, since the outermost
    /// [`Self::strip_layout_gap`] has only one border in it.
    fn strip_area(&self, work: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
        let border = self.strip_border.width;
        let mut area = self.strip_view_area(work);
        area.loc -= (border, border).into();
        area.size += (2 * border, 2 * border).into();
        area
    }

    /// [`Self::strip_area`] of `output`'s work area.
    fn strip_work_area_on(&self, state: &State, output: &str) -> Rectangle<i32, Logical> {
        let target = state
            .output_slices()
            .into_iter()
            .find_map(|(name, rect)| (name == output).then_some(rect));
        self.strip_area(Self::placement_work_area(state, target))
    }

    /// [`Self::strip_work_area_on`] the output that owns window `id`.
    fn strip_work_area_of(&self, state: &State, id: u64) -> Rectangle<i32, Logical> {
        self.strip_work_area_on(state, self.strip_owner(id))
    }

    /// The work area of the output that owns window `id`, without the
    /// strip's struts and border.
    fn strip_owner_work_area(&self, state: &State, id: u64) -> Rectangle<i32, Logical> {
        Self::output_work_area(state, self.strip_owner(id))
    }

    /// The work area of `output`, else of the primary.
    fn output_work_area(state: &State, output: &str) -> Rectangle<i32, Logical> {
        let target = state
            .outputs
            .iter()
            .find(|entry| entry.name == output)
            .map(|entry| Rectangle::new(entry.loc.into(), entry.size));
        Self::placement_work_area(state, target.or_else(|| Self::primary_rect(state)))
    }

    /// The size of [`Self::strip_view_area`] in the current work area, for
    /// speeds and fractions of the view, which borders do not change.
    fn strip_view_size(&self, state: &State) -> Size<i32, Logical> {
        self.strip_view_size_on(state, self.active_strip_output())
    }

    /// [`Self::strip_view_size`] of the strip of `output`.
    fn strip_view_size_on(&self, state: &State, output: &str) -> Size<i32, Logical> {
        let work = Self::output_work_area(state, output);
        self.strip_view_area(work).size
    }

    /// Whole output, including the panel strip, for a fullscreen window
    /// whose floating rectangle is `floating`: the output that rectangle
    /// is on, as Mutter fullscreens a window on its own monitor
    /// (`window->monitor`), else the primary.
    fn fullscreen_area(
        state: &State,
        floating: Rectangle<i32, Logical>,
    ) -> Rectangle<i32, Logical> {
        let outputs = state.output_slices();
        Self::output_of(floating, &outputs)
            .or_else(|| {
                let primary = state.primary_output_name()?;
                outputs.iter().find(|(name, _)| *name == primary)
            })
            .map(|(_, rect)| *rect)
            .unwrap_or_default()
    }

    /// Gap between scroll-mode strip columns (niri default).
    const STRIP_GAP: i32 = 16;
    const MAX_STRIP_GAP: i32 = 1024;
    /// Strip column width presets as work-area fractions, cycled with
    /// Super+R (niri preset-column-widths).
    const STRIP_PRESETS: [f64; 3] = [0.3333333333, 0.5, 0.6666666667];
    /// niri's default `default-column-width`, also the width a column is
    /// laid out at until its window has chosen one.
    const STRIP_DEFAULT_PROPORTION: f64 = 0.5;
    /// niri's `cooldown-ms=150` on its Super+wheel workspace binds.
    const STRIP_WHEEL_COOLDOWN_MS: u32 = 150;

    /// The width a column opening now starts with.
    fn new_column_width(&self) -> ColumnWidth {
        Self::opening_width(self.strip_default_width)
    }

    /// The width a column opening now for `id` starts with: its window
    /// rule's, else the default, under the full width if it opens maximized.
    fn new_column_width_for(&self, id: u64) -> ColumnWidth {
        let entry = self.model.window(id);
        let width = entry
            .and_then(|entry| {
                self.window_rules
                    .default_column_width(entry.app_id.as_deref(), &entry.title)
            })
            .or_else(|| {
                let app = entry?.app_id.as_deref()?;
                self.width_memory.get(app)
            })
            .map_or_else(|| self.new_column_width(), Self::opening_width);
        ColumnWidth {
            full: self.opens_maximized(id),
            ..width
        }
    }

    /// `width` as `default-column-width` is written: a work-area fraction,
    /// or 0 for the window's own choice.
    fn opening_width(width: f64) -> ColumnWidth {
        let chosen_by_client = width <= 0.0;
        ColumnWidth {
            proportion: if chosen_by_client {
                Self::STRIP_DEFAULT_PROPORTION
            } else {
                width
            },
            awaits_client: chosen_by_client,
            preset: None,
            fixed: None,
            full: false,
            own_sets: 0,
        }
    }

    /// Record the width of `id`'s column as the window enters the strip.
    /// Where the window chooses (`default-column-width` 0), a placed
    /// window's floating width is its choice; one that has not drawn yet
    /// is asked for it ([`Self::adopt_strip_widths`]).
    fn open_strip_column(&mut self, state: &State, id: u64) {
        let Some(window) = self.windows.get(&id) else {
            return;
        };
        if matches!(
            window.layout,
            WindowLayout::Strip | WindowLayout::StripFullscreen
        ) {
            return;
        }
        let column = window.strip_column;
        let own = (!window.unplaced).then(|| floating_rect(window).size.w);
        let recorded = self.strip_widths.get(&column).copied();
        let mut width = recorded.unwrap_or_else(|| self.new_column_width_for(id));
        if let Some(opening) = self.opening.get_mut(&id) {
            if recorded.is_none() && width.full {
                opening.rule_full = true;
                opening.full_before = Some((column, false));
            }
        }
        if let Some(own) = own.filter(|_| width.awaits_client) {
            width.fixed = Some(self.fit_client_width(state, id, own));
            width.awaits_client = false;
        }
        self.strip_widths.insert(column, width);
    }

    /// Whether `id` is opening and its window rule opens it as a full-width
    /// column. Never a window that is already open, and only in the strip.
    fn opens_maximized(&self, id: u64) -> bool {
        self.opening.contains_key(&id)
            && self.follows_open_rules(id)
            && self.model.window(id).is_some_and(|entry| {
                self.window_rules
                    .open_maximized(entry.app_id.as_deref(), &entry.title)
            })
    }

    /// Whether a window rule may open `id` maximized, fullscreen or
    /// floating: in scroll mode only, and not launchers or dialogs above the
    /// strip.
    fn follows_open_rules(&self, id: u64) -> bool {
        self.mode == SessionMode::Scroll && !self.is_launcher(id) && !self.scroll_attached(id)
    }

    /// The windows whose rules are not settled yet and that have made their
    /// first commit: their app ids and titles are the ones they open with.
    fn committed_openings(&self) -> Vec<u64> {
        let mut committed: Vec<u64> = self
            .opening
            .iter()
            .filter(|(_, opening)| opening.committed)
            .map(|(id, _)| *id)
            .collect();
        committed.sort_unstable();
        committed
    }

    /// Settle the window rules of [`Self::committed_openings`].
    fn settle_window_rules(&mut self, state: &mut State) {
        for id in self.committed_openings() {
            self.settle_window_rule(state, id);
        }
    }

    /// `id` has opened, on the workspace its rule names
    /// ([`Self::settle_rule_workspace`]): look the rest of its window rule up
    /// for the last time. Its client's requests so far are applied already.
    /// It made them before it was told of the rule, so they add to the rule
    /// and undo none of it.
    fn settle_window_rule(&mut self, state: &mut State, id: u64) {
        self.settle_column_width(state, id);
        if let Some(opening) = self.opening.remove(&id) {
            self.keep_asked_width(id, opening);
        }
        let fullscreen = self.follows_open_rules(id)
            && !self.is_fullscreen(id)
            && self.model.window(id).is_some_and(|entry| {
                self.window_rules
                    .open_fullscreen(entry.app_id.as_deref(), &entry.title)
            });
        if fullscreen {
            self.set_fullscreen(state, id, true);
        }
    }

    /// The connected output `id`'s window rule opens it on
    /// (`open-on-output`); a rule naming one that is not connected is
    /// ignored.
    fn rule_output(&self, id: u64) -> Option<String> {
        if !self.follows_open_rules(id) {
            return None;
        }
        let entry = self.model.window(id)?;
        self.window_rules
            .open_on_output(entry.app_id.as_deref(), &entry.title)
            .filter(|name| self.strip_output_connected(name))
            .map(str::to_owned)
    }

    /// Put a window being mapped on the output its rule names, by the name
    /// it has so far ([`Self::settle_rule_output`] has the last word). Not
    /// when `apply` is false, as for a window its session restores.
    fn open_on_rule_output(&mut self, state: &State, id: u64, apply: bool) {
        let before = self
            .windows
            .get(&id)
            .map(|window| window.strip_output.clone());
        if let Some(name) = self.rule_output(id).filter(|_| apply) {
            // Its rectangle moves with it, as the one it restores to from a
            // column; the size it has (an X11 client's) stays.
            let target = state
                .outputs
                .iter()
                .find(|entry| entry.name == name)
                .map(|entry| Rectangle::new(entry.loc.into(), entry.size));
            let wanted = self.windows.get(&id).map(|window| window.geometry.size);
            let geometry =
                target.map(|_| self.placement_on(state, wanted, target, self.center_new_windows));
            if let Some(window) = self.windows.get_mut(&id) {
                window.strip_output.clone_from(&name);
                window.preferred_output = Some(name);
                if let Some(geometry) = geometry {
                    window.geometry = geometry;
                }
            }
        }
        let opened = self
            .windows
            .get(&id)
            .map(|window| window.strip_output.clone());
        if let Some(opening) = self.opening.get_mut(&id) {
            opening.asked_output = opening.committed;
            opening.output_before = before;
            opening.output_opened = opened;
        }
    }

    /// Move a mapped window that has made its first commit to the output
    /// its window rule names, or back to the one it opened on if the rule
    /// no longer matches. The user's move, or a restored session, is left.
    /// Returns whether it moved.
    fn settle_rule_output(&mut self, state: &mut State, id: u64) -> bool {
        let Some(opening) = self.opening.get_mut(&id) else {
            return false;
        };
        if !opening.committed || std::mem::replace(&mut opening.asked_output, true) {
            return false;
        }
        let (before, opened) = (opening.output_before.clone(), opening.output_opened.clone());
        let Some(window) = self.windows.get(&id) else {
            return false;
        };
        let current = self.strip_owner(id).to_owned();
        if window.open_rule == OpenRule::Done || Some(&current) != opened.as_ref() {
            return false;
        }
        let target = match self.rule_output(id) {
            Some(name) => name,
            None if before != opened => {
                match before.filter(|name| self.strip_output_connected(name)) {
                    Some(name) => name,
                    None => return false,
                }
            }
            None => return false,
        };
        if target == current {
            return false;
        }
        self.relocate_opening(state, id, &target)
    }

    /// Put the opening window `id` on output `target`, out of a column it
    /// shares. A window rule did it, not the user.
    fn relocate_opening(&mut self, state: &mut State, id: u64, target: &str) -> bool {
        if self.strip_floated(id) == Some(true) {
            let layout = self.windows.get(&id).map(|window| window.layout);
            self.move_to_output(state, id, target);
            if let Some(window) = self.windows.get_mut(&id) {
                target.clone_into(&mut window.strip_output);
            }
            match layout {
                Some(layout) if layout != WindowLayout::Floating => {
                    self.apply_layout(state, id, layout);
                }
                _ => self.configure(id, self.model.focused() == Some(id)),
            }
        } else if self.takes_column(id) {
            let opened_in = self.windows.get(&id).map(|window| window.strip_column);
            self.detach_strip_column(id);
            let own = self.windows.get(&id).map(|window| window.strip_column);
            if let Some(own) = own.filter(|_| own != opened_in) {
                let width = self.new_column_width_for(id);
                self.strip_widths.insert(own, width);
            }
            if !self.move_column_to(state, id, target) {
                return false;
            }
        } else {
            return false;
        }
        self.note_sent_move(id);
        if self.model.focused() == Some(id) {
            self.focus_output_of(id);
            self.sync_focused_output(state);
        }
        true
    }

    /// A session restores the mapped window `id`, which wins over its
    /// rule's output: it goes back to the one it opened on without the rule.
    fn return_from_rule_output(&mut self, state: &mut State, id: u64) {
        let Some(opening) = self.opening.get_mut(&id) else {
            return;
        };
        opening.asked_output = true;
        let (before, opened) = (opening.output_before.clone(), opening.output_opened.clone());
        let current = self.strip_owner(id).to_owned();
        if Some(&current) == before.as_ref() || Some(&current) != opened.as_ref() {
            return;
        }
        if let Some(name) = before.filter(|name| self.strip_output_connected(name)) {
            self.relocate_opening(state, id, &name);
        }
    }

    /// Settle what the window rule of `id` says of its output, its layer and
    /// its workspace, in that order, as when it maps; else what
    /// `open-on-workspace` says of its workspace. A window sent out of sight
    /// takes neither focus nor the focused output. Returns whether a rule
    /// names a workspace.
    fn settle_rule_placement(&mut self, state: &mut State, id: u64) -> bool {
        let focus = (self.focused_output.clone(), self.focused_output_window);
        let moved = self.settle_rule_output(state, id);
        self.settle_rule_floating(state, id);
        let named = self.settle_rule_workspace(state, id);
        if !named {
            if let Some(workspace) = self.take_named_workspace(id) {
                self.send_to_named_workspace(state, id, workspace);
            }
        }
        if moved && !self.on_active_workspace(id) {
            // Its own output is no longer the window it opened on.
            (self.focused_output, self.focused_output_window) =
                (focus.0, focus.1.filter(|window| *window != id));
            self.sync_focused_output(state);
        }
        named
    }

    /// Whether `id`'s window rule opens it in the floating layer.
    fn rule_floats(&self, id: u64) -> bool {
        self.follows_open_rules(id)
            && self.model.window(id).is_some_and(|entry| {
                self.window_rules
                    .open_floating(entry.app_id.as_deref(), &entry.title)
            })
    }

    /// Float a window being mapped, if its rule says so by the name it has
    /// so far: it never becomes a column then.
    fn float_by_rule(&mut self, id: u64) {
        if self.rule_floats(id) {
            self.set_strip_floating(id, true);
        }
    }

    /// Put a mapped window that has made its first commit in the layer its
    /// window rule says, unless the user chose one. What was asked for it so
    /// far, full width or fullscreen, holds there too.
    fn settle_rule_floating(&mut self, state: &mut State, id: u64) {
        let (Some(opening), Some(window)) = (self.opening.get(&id).cloned(), self.windows.get(&id))
        else {
            return;
        };
        let (floating, layout) = (window.strip_floating, window.layout);
        if opening.asked_float || self.rule_floats(id) == floating {
            return;
        }
        let fullscreen = self.is_fullscreen(id);
        let maximized = !fullscreen
            && (opening.asked_itself == Some(true) || layout == WindowLayout::Maximized);
        if floating {
            self.set_strip_floating(id, false);
            // A dialog by now, or no longer in scroll mode.
            if !self.takes_column(id) {
                return;
            }
            let elsewhere = self
                .model
                .window(id)
                .is_some_and(|entry| entry.workspace != self.model.active_workspace());
            self.stacking.retain(|other| *other != id);
            self.stack_opened(id, elsewhere);
            self.apply_layout(state, id, WindowLayout::Strip);
        } else {
            self.lift_from_strip(id);
            // Its rule sets the width, should it become a column again.
            if let Some(column) = self.windows.get(&id).map(|window| window.strip_column) {
                self.strip_widths.remove(&column);
            }
            self.undo_opening(state, id, opening);
        }
        if fullscreen {
            self.set_fullscreen(state, id, true);
        } else if maximized {
            self.set_maximized(state, id, true);
        }
        self.follow_focus(state);
        self.relayout_strip(state);
        // First shown like this, not springing to it.
        self.snap_strip_columns();
    }

    /// Undo what `id`, which opened as a column and has now left the strip,
    /// changed for the others: as if it had never been one. What still holds
    /// because of another window that is opening too becomes that window's to
    /// undo.
    fn undo_opening(&mut self, state: &mut State, id: u64, opening: Opening) {
        if let Some((column, full)) = opening.full_before {
            self.undo_full_width(id, column, full);
        }
        let Some(before) = opening.beside else {
            return;
        };
        if let (Some(column), Some(alone)) = (before.joined, before.alone) {
            self.undo_shared_height(before.workspace, column, alone);
        }
        for later in self.opening.values_mut() {
            if let Some(later) = later.beside.as_mut().filter(|later| {
                (later.workspace, &later.output) == (before.workspace, &before.output)
                    && later.order > before.order
            }) {
                later.offset = before.offset;
                later.recent = before.recent;
            }
        }
        // Direct manipulation owns the view.
        if self.grab.and_then(Self::strip_grab_owner).is_some() {
            return;
        }
        let key = self.key_for(
            &self.strip_output_for(Some(&before.output)),
            before.workspace,
        );
        self.strip_views.entry(key.clone()).or_default().offset = before.offset;
        // Another window was focused in the strip since, which scrolled the
        // view to it.
        let recent = self.last_strip_window(&key);
        if let Some(recent) = recent.filter(|_| recent != before.recent) {
            self.follow_strip_column(state, recent);
        }
    }

    /// Give `column` back whether it was `full` before `id` opened and
    /// changed that, unless another opening window asked for it as it is now.
    fn undo_full_width(&mut self, id: u64, column: u64, full: bool) {
        let Some(width) = self.strip_widths.get_mut(&column) else {
            return;
        };
        let windows = &self.windows;
        let mut members: Vec<(&u64, &mut Opening)> = self
            .opening
            .iter_mut()
            .filter(|(other, _)| {
                **other != id && windows.get(other).is_some_and(|w| w.strip_column == column)
            })
            .collect();
        members.sort_unstable_by_key(|(other, _)| **other);
        if let Some((_, heir)) = members
            .iter_mut()
            .find(|(_, opening)| opening.asked_itself == Some(width.full))
        {
            heir.full_before = Some((column, full));
            return;
        }
        width.full = full;
        for (_, opening) in members {
            opening.asked_full = full;
        }
    }

    /// Give the window that was alone in `column` its height from then back,
    /// if it is alone there again.
    fn undo_shared_height(&mut self, workspace: u32, column: u64, alone: (u64, TileHeight)) {
        let columns = self.strip_columns_on(&self.strip_key_on(alone.0, workspace));
        let Some((_, members)) = columns
            .iter()
            .find(|(other, members)| *other == column && members.contains(&alone.0))
        else {
            return;
        };
        if members.len() == 1 {
            // Not over a height the user chose since.
            let height = self.windows.get(&alone.0).map(|w| w.strip_height);
            if height == Some(TileHeight::AUTO) {
                self.set_strip_height(alone.0, alone.1);
            }
            return;
        }
        // Still shared, maybe only with windows that leave in turn.
        let heir = self
            .opening
            .iter_mut()
            .filter(|(id, _)| members.contains(id))
            .filter_map(|(_, opening)| opening.beside.as_mut())
            .filter(|later| later.joined == Some(column) && later.alone.is_none())
            .min_by_key(|later| later.order);
        if let Some(heir) = heir {
            heir.alone = Some(alone);
        }
    }

    /// `id` stays in its column, and so does the full width it asked for,
    /// whoever asked first.
    fn keep_asked_width(&mut self, id: u64, opening: Opening) {
        let Some(column) = self.windows.get(&id).map(|window| window.strip_column) else {
            return;
        };
        let full = self.strip_widths.get(&column).map(|width| width.full);
        if opening.asked_itself.is_some() && opening.asked_itself == full {
            self.forget_full_before(column);
        }
    }

    /// `column` has the width a window that stays asked for: no window that
    /// is opening undoes it.
    fn forget_full_before(&mut self, column: u64) {
        for opening in self.opening.values_mut() {
            opening.full_before = opening.full_before.filter(|(other, _)| *other != column);
        }
    }

    /// Give `id`'s column the width its window rule sets now. A column it
    /// shares keeps its width, except for a full width that only a rule
    /// `id` no longer matches gave it, and so does one already resized,
    /// under the full width. A window its session put back keeps the width
    /// it was saved with, whatever a rule or the width remembered for its
    /// app would give a new column.
    fn settle_column_width(&mut self, state: &mut State, id: u64) {
        let (Some(opening), Some(column)) = (
            self.opening.get(&id).cloned(),
            self.windows.get(&id).map(|window| window.strip_column),
        ) else {
            return;
        };
        if opening.restored || self.strip_restored.contains_key(&id) {
            return;
        }
        let shared = self
            .windows
            .iter()
            .any(|(other, window)| *other != id && window.strip_column == column);
        let mut width = self.new_column_width_for(id);
        width.full |= opening.asked_full;
        let Some(current) = self.strip_widths.get_mut(&column) else {
            return;
        };
        let before = *current;
        if shared {
            current.full &= width.full || !opening.rule_full;
        } else if current.preset.is_none() && current.fixed.is_none() {
            *current = width;
        } else {
            current.full = width.full;
        }
        if *current == before {
            return;
        }
        // First shown at this width, not springing to it.
        self.column_animations.remove(&id);
        if self.mode == SessionMode::Scroll {
            self.follow_focus(state);
            self.relayout_strip(state);
        }
    }

    /// A width a window chose for its column, at most the work area's
    /// width inside the gaps.
    fn fit_client_width(&self, state: &State, id: u64, width: i32) -> i32 {
        if self.strip_view_size(state).w <= 0 {
            return width;
        }
        let work_w = self.strip_work_area_of(state, id).size.w;
        width.min(Self::strip_width(work_w, self.strip_layout_gap(), 1.0))
    }

    /// Columns whose window was asked to choose its width take the one it
    /// committed in answer (niri's `default-column-width {}`).
    fn adopt_strip_widths(&mut self, state: &mut State) {
        let answered: Vec<(u64, u64, i32)> = self
            .stacking
            .iter()
            .filter_map(|id| {
                let window = self.windows.get(id)?;
                if window.layout != WindowLayout::Strip
                    || !self.strip_widths.get(&window.strip_column)?.awaits_client
                {
                    return None;
                }
                let WindowSurface::Wayland(toplevel) = window.surface.underlying_surface() else {
                    return None;
                };
                toplevel.current_state().size.filter(|size| size.w == 0)?;
                let size = committed_size(toplevel.wl_surface())?;
                (size.w > 0).then_some((*id, window.strip_column, size.w))
            })
            .collect();
        if answered.is_empty() {
            return;
        }
        for (id, column, chosen) in answered {
            let fixed = self.fit_client_width(state, id, chosen);
            if let Some(width) = self.strip_widths.get_mut(&column) {
                // The first window of the column to answer decides.
                if std::mem::take(&mut width.awaits_client) {
                    width.fixed = Some(fixed);
                }
            }
            // First shown at the width it chose, not springing to it.
            self.column_animations.remove(&id);
        }
        self.follow_focus(state);
        self.relayout_strip(state);
    }

    /// Work-area fraction for a column's preset slot, or the one it
    /// opened with.
    fn strip_proportion(&self, width: ColumnWidth) -> f64 {
        width
            .preset
            .and_then(|slot| self.strip_presets.get(slot).copied())
            .unwrap_or(width.proportion)
    }

    /// One column width for a work area at a proportion (niri
    /// gaps-twice formula), shared by layout and scroll clamping.
    fn strip_width(work_w: i32, gap: i32, proportion: f64) -> i32 {
        (((work_w - gap) as f64 * proportion) as i32 - gap).max(1)
    }

    /// A fresh strip column id.
    fn alloc_strip_column(&mut self) -> u64 {
        self.next_strip_column = self.next_strip_column.saturating_add(1);
        self.next_strip_column
    }

    /// The width choice of `id`'s column.
    fn strip_column_width(&self, id: u64) -> ColumnWidth {
        self.windows
            .get(&id)
            .and_then(|window| self.strip_widths.get(&window.strip_column))
            .copied()
            .unwrap_or_else(|| self.new_column_width_for(id))
    }

    /// A client's xdg (or ICCCM) minimum and maximum window size; zero
    /// means unconstrained, as in xdg-shell.
    fn size_hints(&self, id: u64) -> SizeHints {
        let none = (Size::from((0, 0)), Size::from((0, 0)));
        let Some(window) = self.windows.get(&id) else {
            return none;
        };
        match window.surface.underlying_surface() {
            WindowSurface::Wayland(toplevel) => with_states(toplevel.wl_surface(), |states| {
                let mut cached = states
                    .cached_state
                    .get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
                let current = cached.current();
                (current.min_size, current.max_size)
            }),
            #[cfg(feature = "xwayland")]
            WindowSurface::X11(surface) => {
                // WM_NORMAL_HINTS bound the client window; the frame
                // rectangle differs from it by the title bar or shadow.
                let frame = X11Frame::of(surface);
                let bound = |client: Option<Size<i32, Logical>>, none: Size<i32, Logical>| {
                    client.map_or(none, |client| {
                        let framed = frame.frame_size_for_client(client);
                        Size::from((
                            if client.w > 0 { framed.w } else { 0 },
                            if client.h > 0 { framed.h } else { 0 },
                        ))
                    })
                };
                (
                    bound(surface.min_size(), none.0),
                    bound(surface.max_size(), none.1),
                )
            }
        }
    }

    /// The resolved width of the column holding `members` (niri
    /// `update_tile_sizes`): its preset or fixed width, then clamped to
    /// the largest member minimum and smallest member maximum, the
    /// minimum winning a conflict.
    fn strip_column_pixels(&self, members: &[u64], work_w: i32) -> i32 {
        let width = members
            .first()
            .map(|id| self.strip_column_width(*id))
            .unwrap_or_else(|| self.new_column_width());
        let base = if width.full {
            Self::strip_width(work_w, self.strip_layout_gap(), 1.0)
        } else {
            width
                .fixed
                .map(|w| {
                    w.clamp(
                        MIN_WINDOW_SIZE.0,
                        work_w.saturating_mul(4).max(MIN_WINDOW_SIZE.0),
                    )
                })
                .unwrap_or_else(|| {
                    Self::strip_width(
                        work_w,
                        self.strip_layout_gap(),
                        self.strip_proportion(width),
                    )
                })
        };
        let mut min_w = 1;
        let mut max_w = i32::MAX;
        for id in members {
            let (min, max) = self.size_hints(*id);
            min_w = min_w.max(min.w);
            if max.w > 0 {
                max_w = max_w.min(max.w);
            }
        }
        base.clamp(min_w, max_w.max(min_w))
    }

    /// Window heights for one column's members (niri
    /// `update_tile_sizes`): fixed heights first, clamped to what the
    /// other windows' minimums leave and to the client's own limits;
    /// automatic heights then share the rest by weight, any whose
    /// minimum is not met taking that minimum instead. A lone window with
    /// an automatic height fills the column. `automatic` ignores fixed
    /// heights and weights, for tabs that share the full height.
    fn strip_tile_heights(&self, members: &[u64], work_h: i32, automatic: bool) -> Vec<i32> {
        let gap = f64::from(self.strip_layout_gap());
        let n = members.len();
        let hints: Vec<_> = members.iter().map(|id| self.size_hints(*id)).collect();
        let mins: Vec<f64> = hints
            .iter()
            .map(|(min, _)| f64::from(min.h.max(1)))
            .collect();
        let maxs: Vec<f64> = hints
            .iter()
            .map(|(_, max)| f64::from(max.h.max(0)))
            .collect();
        let specs: Vec<TileHeight> = if automatic {
            vec![TileHeight::AUTO; n]
        } else {
            members
                .iter()
                .map(|id| {
                    self.windows
                        .get(id)
                        .map_or(TileHeight::AUTO, |window| window.strip_height)
                })
                .collect()
        };
        let max_tile = (f64::from(work_h) - 2.0 * gap).max(1.0);
        let max_fixed = specs
            .iter()
            .position(|spec| matches!(spec, TileHeight::Fixed(_)))
            .filter(|_| n > 1)
            .map(|fixed| {
                let taken: f64 = (0..n).filter(|i| *i != fixed).map(|i| mins[i] + gap).sum();
                (max_tile - taken).round().max(1.0)
            })
            .unwrap_or(max_tile);
        let mut heights: Vec<Option<f64>> = specs
            .iter()
            .map(|spec| match spec {
                TileHeight::Auto { .. } => None,
                TileHeight::Fixed(h) => Some(f64::from((*h).max(1)).min(max_fixed)),
            })
            .collect();
        let mut height_left = f64::from(work_h) - gap * (n as f64 + 1.0);
        let mut auto_left = n;
        for i in 0..n {
            if mins[i] == maxs[i] {
                heights[i] = Some(mins[i]);
            }
            if let Some(h) = heights[i].as_mut() {
                if maxs[i] > 0.0 {
                    *h = h.min(maxs[i]);
                }
                *h = h.max(mins[i]);
                height_left -= *h;
                auto_left -= 1;
            }
        }
        let weight = |i: usize| match specs[i] {
            TileHeight::Auto { weight } => weight.max(f64::MIN_POSITIVE),
            TileHeight::Fixed(_) => 0.0,
        };
        let mut total_weight: f64 = (0..n).filter(|i| heights[*i].is_none()).map(weight).sum();
        'outer: while auto_left > 0 {
            let mut left = height_left;
            let mut weights = total_weight;
            for i in 0..n {
                if heights[i].is_some() {
                    continue;
                }
                let auto = left * weight(i) / weights;
                if mins[i] > auto {
                    heights[i] = Some(mins[i]);
                    height_left -= mins[i];
                    total_weight -= weight(i);
                    auto_left -= 1;
                    continue 'outer;
                }
                left -= auto.round().max(1.0);
                weights -= weight(i);
            }
            for (i, height) in heights.iter_mut().enumerate() {
                if height.is_some() {
                    continue;
                }
                let auto = (height_left * weight(i) / total_weight).round().max(1.0);
                *height = Some(auto);
                height_left -= auto;
                total_weight -= weight(i);
                auto_left -= 1;
            }
        }
        heights
            .into_iter()
            .map(|h| h.unwrap_or(1.0).round().clamp(1.0, f64::from(i32::MAX)) as i32)
            .collect()
    }

    /// Current session mode (scrollable-tiling spec).
    pub fn session_mode(&self) -> SessionMode {
        self.mode
    }

    /// The strip `key`'s columns left to right as (column id, members
    /// top to bottom). Order is stacking order: a column sits where its
    /// first member does, and members keep their stacking order inside
    /// it, so a column never depends on its windows being adjacent.
    fn strip_columns_on(&self, key: &StripKey) -> Vec<(u64, Vec<u64>)> {
        let mut columns: Vec<(u64, Vec<u64>)> = Vec::new();
        let mut index: HashMap<u64, usize> = HashMap::new();
        for id in &self.stacking {
            if !self.model.window(*id).is_some_and(|entry| {
                key.workspace
                    .is_none_or(|workspace| entry.workspace == workspace)
            }) || self.scroll_attached(*id)
                || self.is_launcher(*id)
            {
                continue;
            }
            let Some(window) = self
                .windows
                .get(id)
                .filter(|w| !w.strip_floating && w.strip_output == key.output)
            else {
                continue;
            };
            match index.get(&window.strip_column) {
                Some(slot) => columns[*slot].1.push(*id),
                None => {
                    index.insert(window.strip_column, columns.len());
                    columns.push((window.strip_column, vec![*id]));
                }
            }
        }
        columns
    }

    /// The active workspace's columns.
    fn strip_active_columns(&self) -> Vec<(u64, Vec<u64>)> {
        self.strip_columns_on(&self.active_strip_key())
    }

    /// The window a strip move has taken out of the layout
    /// (`move-leaves-layout`, or aimed at the floating layer). It is still a member of its column, which
    /// a cancelled move needs back.
    fn strip_left_window(&self) -> Option<u64> {
        if let Some(id) = self.toplevel_strip_dragged() {
            return Some(id);
        }
        match self.grab? {
            PointerGrab::StripMove {
                owner,
                slot,
                to_floating,
                ..
            } if to_floating || slot == StripSlot::Left => Some(owner.id),
            _ => None,
        }
    }

    /// `columns` without window `id`, nor its column if it was alone.
    fn strip_columns_without(columns: Vec<(u64, Vec<u64>)>, id: u64) -> Vec<(u64, Vec<u64>)> {
        columns
            .into_iter()
            .filter_map(|(column, mut members)| {
                members.retain(|member| *member != id);
                (!members.is_empty()).then_some((column, members))
            })
            .collect()
    }

    /// `workspace`'s columns as they are laid out and shown: all of them
    /// ([`strip_columns_on`](Self::strip_columns_on)), less a window that
    /// has left the layout.
    fn strip_laid_out_columns(&self, key: &StripKey) -> Vec<(u64, Vec<u64>)> {
        let columns = self.strip_columns_on(key);
        match self.strip_left_window() {
            Some(id) => Self::strip_columns_without(columns, id),
            None => columns,
        }
    }

    /// `id`'s column index and its index inside that column.
    fn strip_locate(columns: &[(u64, Vec<u64>)], id: u64) -> Option<(usize, usize)> {
        columns
            .iter()
            .enumerate()
            .find_map(|(column, (_, members))| {
                members
                    .iter()
                    .position(|member| *member == id)
                    .map(|tile| (column, tile))
            })
    }

    /// Total strip extent (columns plus inner gaps) for clamping.
    fn strip_total(&self, columns: &[(u64, Vec<u64>)], work_w: i32) -> i32 {
        if columns.is_empty() {
            0
        } else {
            columns
                .iter()
                .map(|(_, members)| {
                    self.strip_column_pixels(members, work_w) + self.strip_layout_gap()
                })
                .sum::<i32>()
                - self.strip_layout_gap()
        }
    }

    fn strip_column_layout_offset(&self, id: u64) -> i32 {
        if let Some(PointerGrab::StripMove { owner, .. }) = self.grab {
            if self
                .model
                .window(id)
                .is_some_and(|entry| entry.workspace == owner.workspace)
                && self.strip_owner(id) == self.strip_owner(owner.id)
            {
                // Preserve the admission world's floor/round bias, but use the
                // SAME rounded viewport delta as presentation throughout this
                // move, including a real map/reconcile at a fractional offset.
                let admission_bias =
                    (owner.offset as i32).saturating_sub(owner.offset.round() as i32);
                return (self.strip_offset().round() as i32).saturating_add(admission_bias);
            }
        }
        // Its own strip's, as `strip_layout` used: a column on every
        // workspace is also shown over another strip's view.
        self.strip_view_of(id).offset as i32
    }

    /// How far right of the strip's start a strip's only column is drawn,
    /// to sit in the middle of the work area (PaperWM does the same). Zero
    /// with more columns, with one too wide to have room around it, and in
    /// the `edge` mode. The view offset stays zero: such a strip has
    /// nothing to scroll.
    fn strip_lone_shift(&self, columns: &[(u64, Vec<u64>)], work_w: i32) -> i32 {
        let [(_, members)] = columns else { return 0 };
        if self.center_focused_column == CenterFocusedColumn::Edge {
            return 0;
        }
        let width = self.strip_column_pixels(members, work_w);
        ((work_w - width) / 2 - self.strip_layout_gap()).max(0)
    }

    /// Lay out the strip `key` in screen coordinates: columns with
    /// gaps between them and at the strip's ends (niri gaps-twice
    /// formula), the view offset applied; each column's windows stacked
    /// top to bottom with gaps, sharing the work area's height. Columns
    /// past the right edge overflow; the strip never squeezes.
    fn strip_layout(&self, state: &State, key: &StripKey) -> Vec<StripColumnLayout> {
        let work = self.strip_work_area_on(state, &key.output);
        let columns = self.strip_laid_out_columns(key);
        let left_column = self
            .strip_left_window()
            .and_then(|id| self.windows.get(&id))
            .map(|window| window.strip_column);
        let Some(first) = columns.first().and_then(|(_, members)| members.first()) else {
            return Vec::new();
        };
        // The overview draws every workspace's strip at that workspace's
        // own view offset, not at the active workspace's offset.
        let offset = if *key == self.active_strip_key() {
            self.strip_column_layout_offset(*first)
        } else {
            self.strip_offset_of(key) as i32
        };
        let mut x = work.loc.x + self.strip_layout_gap() - offset
            + self.strip_lone_shift(&columns, work.size.w);
        let mut out = Vec::with_capacity(columns.len());
        for (column, members) in columns {
            let width = self.strip_column_pixels(&members, work.size.w);
            let tabbed = self.strip_tabbed.contains(&column);
            let heights = if tabbed && members.len() > 1 {
                let full = self.strip_tile_heights(&members[..1], work.size.h, true)[0];
                vec![full; members.len()]
            } else {
                // The last window left in the dragged one's column fills
                // it, whatever height it had beside it.
                let alone = members.len() == 1 && left_column == Some(column);
                self.strip_tile_heights(&members, work.size.h, alone)
            };
            let mut y = work.loc.y + self.strip_layout_gap();
            let tiles = members
                .into_iter()
                .zip(heights)
                .map(|(id, h)| {
                    let tile = (id, y, h);
                    // Tabs share one slot: the hidden ones stay on it.
                    if !tabbed {
                        y = y.saturating_add(h).saturating_add(self.strip_layout_gap());
                    }
                    tile
                })
                .collect();
            out.push(StripColumnLayout {
                column,
                x,
                width,
                tiles,
            });
            x = x
                .saturating_add(width)
                .saturating_add(self.strip_layout_gap());
        }
        out
    }

    /// Initial view for a workspace not visited since entering scroll
    /// mode: follow its most recently focused column from the strip's start.
    fn strip_resting_offset(&self, state: &State, key: &StripKey) -> i32 {
        let work = self.strip_work_area_on(state, &key.output);
        let columns = self.strip_columns_on(key);
        let focused = self
            .focus_history
            .iter()
            .copied()
            .find(|id| columns.iter().any(|(_, members)| members.contains(id)));
        let total = self.strip_total(&columns, work.size.w) + 2 * self.strip_layout_gap();
        let max = (total - work.size.w).max(0);
        let Some(focused) = focused else { return 0 };
        let mut start = 0;
        for (_, members) in &columns {
            let width = self.strip_column_pixels(members, work.size.w);
            if members.contains(&focused) {
                if self.should_center_strip_column(width, work.size.w) {
                    return (self.center_strip_offset(start, width, work.size.w).round() as i32)
                        .clamp(0, max);
                }
                let right = start + width + 2 * self.strip_layout_gap() - work.size.w;
                return right.clamp(0, max);
            }
            start += width + self.strip_layout_gap();
        }
        0
    }

    /// One strip window's rectangle: its column's x and width, its own
    /// y and height inside the column.
    fn strip_column_area(&self, state: &State, id: u64) -> Rectangle<i32, Logical> {
        let key = self.strip_key_of(id);
        let work = self.strip_work_area_on(state, &key.output);
        for column in self.strip_layout(state, &key) {
            if let Some((_, y, h)) = column.tiles.iter().find(|(tile, _, _)| *tile == id) {
                return Rectangle {
                    loc: (column.x, *y).into(),
                    size: (column.width, (*h).max(1)).into(),
                };
            }
        }
        Rectangle {
            loc: (
                work.loc.x + self.strip_layout_gap(),
                work.loc.y + self.strip_layout_gap(),
            )
                .into(),
            size: (
                Self::strip_width(
                    work.size.w,
                    self.strip_layout_gap(),
                    self.strip_proportion(self.new_column_width_for(id)),
                ),
                (work.size.h - 2 * self.strip_layout_gap()).max(1),
            )
                .into(),
        }
    }

    /// The farthest the view scrolls: the strip with its end gaps,
    /// less the view.
    fn strip_max_offset(&self, state: &State) -> f64 {
        self.strip_max_offset_of(state, &self.active_strip_key())
    }

    fn strip_max_offset_of(&self, state: &State, key: &StripKey) -> f64 {
        let work = self.strip_work_area_on(state, &key.output);
        let columns = self.strip_laid_out_columns(key);
        let total = self.strip_total(&columns, work.size.w) + 2 * self.strip_layout_gap();
        (total - work.size.w).max(0) as f64
    }

    fn should_center_strip_column(&self, width: i32, work_w: i32) -> bool {
        match self.center_focused_column {
            CenterFocusedColumn::Never | CenterFocusedColumn::Edge => false,
            CenterFocusedColumn::Always => true,
            CenterFocusedColumn::OnOverflow => {
                width.saturating_add(2 * self.strip_layout_gap()) > work_w
            }
        }
    }

    fn center_strip_offset(&self, start: i32, width: i32, work_w: i32) -> f64 {
        f64::from(self.strip_layout_gap() + start) + f64::from(width - work_w) / 2.0
    }

    /// niri's default view motion (`center-focused-column "never"`):
    /// scroll the least that shows the focused column whole, a gap from
    /// the edge it was beyond.
    fn follow_focus(&mut self, state: &mut State) {
        let Some(focused) = self.strip_target() else {
            return;
        };
        self.follow_strip_column(state, focused);
    }

    /// Keep a particular strip column wholly visible after a width
    /// change, even when a client request targets a window outside focus.
    fn follow_strip_column(&mut self, state: &mut State, id: u64) {
        // Direct manipulation owns the view even if a new modal focus
        // target appears during this same family drag.
        if self.grab.and_then(Self::strip_grab_owner).is_some()
            || self.toplevel_strip_dragged().is_some()
        {
            return;
        }
        if self.mode != SessionMode::Scroll {
            return;
        }
        if let Some(offset) = self.strip_follow_offset(state, id) {
            let key = self.strip_key_on(self.strip_anchor(id), self.model.active_workspace());
            self.strip_view_mut(key).offset = offset;
        }
    }

    /// The view offset that shows `id`'s column as the centering mode
    /// wants, within the strip's ends; `None` when it has no column on the
    /// active workspace.
    fn strip_follow_offset(&self, state: &State, id: u64) -> Option<f64> {
        let key = self.strip_key_on(self.strip_anchor(id), self.model.active_workspace());
        self.strip_follow_offset_in(state, &key, id)
    }

    /// [`Self::strip_follow_offset`] in the strip `key`, of any workspace.
    fn strip_follow_offset_in(&self, state: &State, key: &StripKey, id: u64) -> Option<f64> {
        let focused = self.strip_anchor(id);
        let work = self.strip_work_area_on(state, &key.output);
        let mut start = 0;
        let mut width = None;
        for (_, members) in self.strip_columns_on(key) {
            let w = self.strip_column_pixels(&members, work.size.w);
            if members.contains(&focused) {
                width = Some(w);
                break;
            }
            start += w + self.strip_layout_gap();
        }
        let width = width?;
        // Column `start` sits at gap + start - offset in the view.
        let offset = if self.should_center_strip_column(width, work.size.w) {
            self.center_strip_offset(start, width, work.size.w)
        } else {
            let left = f64::from(start);
            let right = f64::from(start + width + 2 * self.strip_layout_gap() - work.size.w);
            let mut offset = self.strip_offset_of(key);
            if self.center_focused_column == CenterFocusedColumn::Edge {
                // PaperWM's `ensuredX`: the nearer edge; a tie goes right.
                offset = if (offset - left).abs() < (offset - right).abs() {
                    left
                } else {
                    right
                };
            } else if offset > left {
                offset = left;
            } else if offset < right {
                offset = right;
            }
            offset
        };
        Some(offset.clamp(0.0, self.strip_max_offset_of(state, key)))
    }

    /// Columns came or went in the strip `key` without the focus following:
    /// scroll its saved view to show the window to return to, the focused
    /// one if it is there, else the one focused last. Otherwise a later
    /// workspace switch restores a view that hides it.
    fn refit_strip_view(&mut self, state: &State, key: &StripKey) {
        // Direct manipulation owns the view it is in.
        let held = key
            .workspace
            .is_none_or(|workspace| workspace == self.model.active_workspace())
            && (self.grab.and_then(Self::strip_grab_owner).is_some()
                || self.toplevel_strip_dragged().is_some());
        if self.mode != SessionMode::Scroll || held {
            return;
        }
        let shown = self
            .strip_selected()
            .map(|id| self.strip_anchor(id))
            .filter(|id| self.strip_key_of(*id) == *key)
            .or_else(|| self.last_strip_window(key));
        if let Some(offset) = shown.and_then(|id| self.strip_follow_offset_in(state, key, id)) {
            self.strip_view_mut(key.clone()).offset = offset;
        }
    }

    /// [`Self::refit_strip_view`] for every strip of every workspace.
    fn refit_strip_views(&mut self, state: &State) {
        for workspace in self.model.workspaces().to_vec() {
            for key in self.strips_on(workspace) {
                self.refit_strip_view(state, &key);
            }
        }
    }

    /// The key of `output`'s strip on `workspace`.
    fn key_for(&self, output: &str, workspace: u32) -> StripKey {
        let every = self.workspace_policy.only_on_primary && output != self.strip_primary;
        StripKey {
            output: output.to_owned(),
            workspace: (!every).then_some(workspace),
        }
    }

    /// The active output's strip on `workspace`.
    fn strip_key(&self, workspace: u32) -> StripKey {
        self.key_for(self.active_strip_output(), workspace)
    }

    fn strip_output_connected(&self, name: &str) -> bool {
        self.strip_output_rects
            .iter()
            .any(|(output, _)| output == name)
    }

    /// The focused output (ADR 0019): the followed window's, else the one
    /// last pressed or focused, else the focused window's, else the primary.
    fn focused_output(&self) -> &str {
        let connected = |name: &&str| self.strip_output_connected(name);
        self.focused_output_window
            .filter(|id| self.windows.contains_key(id))
            .map(|id| self.strip_owner(id))
            .filter(connected)
            .or_else(|| Some(self.focused_output.as_str()).filter(connected))
            .or_else(|| {
                let id = self.model.focused()?;
                Some(self.strip_owner(id)).filter(connected)
            })
            .unwrap_or(&self.strip_primary)
    }

    /// Window `id` took focus: so does its output. A launcher is above the
    /// strips and moves nothing.
    fn focus_output_of(&mut self, id: u64) {
        if self.windows.contains_key(&id) && !self.is_launcher(id) {
            self.focused_output_window = Some(id);
        }
    }

    /// Run `hand_back`, which returns focus that a launcher, the overview
    /// or a window rule took. Nobody chose that window, so the focused
    /// output stays.
    fn keeping_focused_output(
        &mut self,
        state: &mut State,
        hand_back: impl FnOnce(&mut Self, &mut State),
    ) {
        let before = (self.focused_output.clone(), self.focused_output_window);
        hand_back(self, state);
        (self.focused_output, self.focused_output_window) = before;
        self.sync_focused_output(state);
    }

    /// A button, finger or stylus pressed at `pos`: on a window or its
    /// popup, that window's output, else the output under the press.
    fn focus_output_at(&mut self, state: &mut State, pos: Point<f64, Logical>) {
        let popup = self.popup_at(state, pos);
        let window = if self.overview_open || self.session_locked {
            None
        } else if let Some(popup) = popup {
            self.popup_window(&popup.surface)
        } else {
            match self.chrome_at(state, pos) {
                // An X11 menu takes no keyboard: its client keeps it.
                #[cfg(feature = "xwayland")]
                Some((_, _, Chrome::Unmanaged)) => return,
                Some((_, _, Chrome::Layer)) => None,
                None => self.window_at(pos),
            }
        };
        let owner = window
            .map(|id| self.strip_owner(id))
            .filter(|name| self.strip_output_connected(name))
            .map(str::to_owned);
        if let Some(name) = owner.or_else(|| self.output_name_at(pos)) {
            self.focus_output_named(state, name);
        }
    }

    /// The window whose popup `surface` is; `None` for a layer's.
    fn popup_window(&self, surface: &WlSurface) -> Option<u64> {
        self.presented_entries()
            .into_iter()
            .find(|(id, window, geometry)| {
                window.wl_surface().is_some_and(|parent| {
                    self.window_popups(*id, &parent, self.drawn(*id, *geometry))
                        .iter()
                        .any(|popup| popup.surface == *surface)
                })
            })
            .map(|(id, ..)| id)
    }

    fn output_name_at(&self, pos: Point<f64, Logical>) -> Option<String> {
        self.strip_output_rects
            .iter()
            .find(|(_, rect)| contains(*rect, pos))
            .map(|(name, _)| name.clone())
    }

    fn focus_output_named(&mut self, state: &mut State, name: String) {
        self.focused_output = name;
        self.focused_output_window = self
            .model
            .focused()
            .filter(|id| self.strip_owner(*id) == self.focused_output);
        self.sync_focused_output(state);
    }

    /// Remember the focused output, so that it stays when its window goes
    /// and does not return with a replugged one, and tell `state` where
    /// scroll mode opens new windows.
    fn sync_focused_output(&mut self, state: &mut State) {
        // Compared first: the common idle tick must not allocate.
        if self.focused_output() != self.focused_output {
            self.focused_output = self.focused_output().to_owned();
        }
        let wanted = (self.mode == SessionMode::Scroll).then_some(self.focused_output.as_str());
        if state.strip_focused_output.as_deref() != wanted {
            state.strip_focused_output = wanted.map(str::to_owned);
        }
    }

    /// The window column commands act on: the focused one while it is on
    /// the focused output, else the last of that output's strip that is
    /// not minimized.
    fn strip_focused(&self) -> Option<u64> {
        let focused = self.model.focused()?;
        if self.mode != SessionMode::Scroll
            || self.is_launcher(focused)
            || self.strip_owner(focused) == self.active_strip_output()
        {
            return Some(focused);
        }
        self.strip_last_focused(&self.active_strip_key())
    }

    /// The window of the strip `key` focused last, else of its last column,
    /// passing over minimized ones.
    fn strip_last_focused(&self, key: &StripKey) -> Option<u64> {
        let columns = self.strip_columns_on(key);
        let hidden = self.hidden_windows();
        let last = columns.iter().rev();
        // A dialog counts for its parent's column, and stays itself.
        self.strip_recent()
            .chain(last.flat_map(|(_, members)| members.iter().rev().copied()))
            .find(|id| {
                !hidden.contains(id)
                    && Self::strip_locate(&columns, self.strip_anchor(*id)).is_some()
            })
    }

    /// The output of the active strip: the one of the window a strip drag
    /// holds, else the focused one.
    fn active_strip_output(&self) -> &str {
        self.grab
            .and_then(Self::strip_grab_owner)
            .or(self.strip_touch.map(|touch| touch.owner))
            .map(|owner| self.strip_owner(owner.id))
            .filter(|name| self.strip_output_connected(name))
            .unwrap_or_else(|| self.focused_output())
    }

    /// The strip window `id` belongs to, on `workspace`.
    fn strip_key_on(&self, id: u64, workspace: u32) -> StripKey {
        self.key_for(self.strip_owner(id), workspace)
    }

    /// Every output's strip on `workspace`.
    fn strips_on(&self, workspace: u32) -> Vec<StripKey> {
        if self.strip_output_rects.is_empty() {
            return vec![self.strip_key(workspace)];
        }
        self.strip_output_rects
            .iter()
            .map(|(output, _)| self.key_for(output, workspace))
            .collect()
    }

    /// Every strip of every workspace, each once.
    fn all_strips(&self) -> Vec<StripKey> {
        let mut seen = HashSet::new();
        self.model
            .workspaces()
            .iter()
            .flat_map(|&workspace| self.strips_on(workspace))
            .filter(|key| seen.insert(key.clone()))
            .collect()
    }

    /// The strip a window opening now, or entering at `rect`, goes to.
    fn strip_output_for(&self, name: Option<&str>) -> String {
        name.filter(|name| self.strip_output_connected(name))
            .unwrap_or(&self.strip_primary)
            .to_owned()
    }

    /// Send every column whose home is one of the outputs `appeared` back
    /// to it (ADR 0019). `stacking` is the column order, so the columns
    /// keep the order they have among themselves.
    fn return_strip_columns(&mut self, appeared: &[String]) {
        if self.mode != SessionMode::Scroll || appeared.is_empty() {
            return;
        }
        let homes: HashMap<u64, String> = self
            .windows
            .values()
            .filter(|window| !window.strip_floating)
            .filter_map(|window| {
                let home = window.preferred_output.as_ref()?;
                appeared
                    .contains(home)
                    .then(|| (window.strip_column, home.clone()))
            })
            .collect();
        for window in self.windows.values_mut() {
            if let Some(home) = homes.get(&window.strip_column) {
                window.strip_output.clone_from(home);
            }
        }
    }

    /// After the outputs' rectangles changed: give an output that is back
    /// under `workspaces-only-on-primary`, secondary now, the view it showed
    /// as primary, and keep every connected output's views within their
    /// strips (ADR 0019).
    fn restore_strip_views(&mut self, state: &State, appeared: &[String]) {
        if self.mode != SessionMode::Scroll {
            return;
        }
        let active = self.model.active_workspace();
        for output in appeared {
            let key = self.key_for(output, active);
            if key.workspace.is_none() && !self.strip_views.contains_key(&key) {
                let shown = StripKey {
                    output: output.clone(),
                    workspace: Some(active),
                };
                if let Some(view) = self.strip_views.remove(&shown) {
                    self.strip_views.insert(key, view);
                }
                self.strip_views
                    .retain(|key, _| key.output != *output || key.workspace.is_none());
            }
        }
        for key in self.all_strips() {
            let max = self.strip_max_offset_of(state, &key);
            if let Some(view) = self.strip_views.get_mut(&key) {
                if view.offset > max {
                    view.offset = max;
                    view.snap();
                }
            }
        }
    }

    /// A window moved off `output` without ever being told a home has its
    /// home there. No name is no output: a window opened before any was.
    fn remember_home(window: &mut ManagedWindow, output: &str) {
        if !output.is_empty() {
            window
                .preferred_output
                .get_or_insert_with(|| output.to_owned());
        }
    }

    /// Append the columns of `output`, in their order, to the primary's
    /// strip on the workspace each window is on: the active one for those
    /// of a strip shown on every workspace.
    fn gather_strip(&mut self, output: &str) {
        // Outside scroll mode the stacking order is GNOME's: leave it.
        if self.mode == SessionMode::Scroll {
            let mut moving: BTreeMap<u32, Vec<u64>> = BTreeMap::new();
            for id in &self.stacking {
                let owned = self
                    .windows
                    .get(id)
                    .is_some_and(|w| w.strip_output == output && !w.strip_floating)
                    && !self.scroll_attached(*id)
                    && !self.is_launcher(*id);
                if let Some(entry) = self.model.window(*id).filter(|_| owned) {
                    moving.entry(entry.workspace).or_default().push(*id);
                }
            }
            let primary = self.strip_primary.clone();
            for (workspace, ids) in moving {
                let to = self.key_for(&primary, workspace);
                self.append_to_strip(&ids, &to);
            }
        }
        for window in self.windows.values_mut() {
            if window.strip_output == output {
                Self::remember_home(window, output);
                window.strip_output.clone_from(&self.strip_primary);
            }
        }
    }

    /// Put the windows `moving` after the last column of the strip `to`.
    fn append_to_strip(&mut self, moving: &[u64], to: &StripKey) {
        let last = self
            .strip_columns_on(to)
            .into_iter()
            .flat_map(|(_, members)| members)
            .filter(|id| !moving.contains(id))
            .filter_map(|id| self.stacking.iter().position(|other| *other == id))
            .max();
        if let Some(last) = last.map(|index| self.stacking[index]) {
            self.stacking.retain(|id| !moving.contains(id));
            if let Some(at) = self.stacking.iter().position(|id| *id == last) {
                self.stacking.splice(at + 1..at + 1, moving.iter().copied());
            }
        }
        for id in moving {
            if let Some(window) = self.windows.get_mut(id) {
                window.strip_output.clone_from(&to.output);
            }
        }
    }

    /// Give every window of a column one output, what `choose` says for
    /// the column's first window, and one home (ADR 0019,
    /// [`Self::strip_home_on`] that window's). Homes differ after windows
    /// were moved outside scroll mode.
    fn assign_strip_outputs(&mut self, choose: impl Fn(&ManagedWindow) -> Option<String>) {
        let mut columns: HashMap<u64, (String, Option<String>)> = HashMap::new();
        for id in self.stacking.clone() {
            let Some(window) = self.windows.get(&id) else {
                continue;
            };
            let (output, home) = columns
                .entry(window.strip_column)
                .or_insert_with(|| {
                    let output = self.strip_output_for(choose(window).as_deref());
                    let home = self.strip_home_on(window.preferred_output.as_deref(), &output);
                    (output, home)
                })
                .clone();
            if let Some(window) = self.windows.get_mut(&id) {
                window.strip_output = output;
                window.preferred_output = home;
            }
        }
    }

    /// The home of a column put on the strip of `output` (ADR 0019): the
    /// one it had while that is disconnected, else `output`. A home differs
    /// from the column's output only while it is away, so a replug moves no
    /// column that stands on a connected one.
    fn strip_home_on(&self, home: Option<&str>, output: &str) -> Option<String> {
        home.filter(|home| !self.strip_output_connected(home))
            .or_else(|| Some(output).filter(|name| !name.is_empty()))
            .map(str::to_owned)
    }

    /// `workspaces-only-on-primary` changed under the strip: no column
    /// changes output, but the secondaries' strips go to every workspace,
    /// keeping the view shown, or back to the active one.
    fn regroup_strips(&mut self, state: &mut State) {
        self.cancel_strip_pointer(state);
        self.strip_gesture = None;
        let active = self.model.active_workspace();
        for (mut key, view) in std::mem::take(&mut self.strip_views) {
            if key.output != self.strip_primary {
                if key.workspace.is_some_and(|workspace| workspace != active) {
                    continue;
                }
                key = self.key_for(&key.output, active);
            }
            self.strip_views.insert(key, view);
        }
        self.follow_sticky_strips();
        let mut ids: Vec<u64> = self.windows.keys().copied().collect();
        ids.sort_unstable();
        for id in ids {
            if let Some(layout @ (WindowLayout::Strip | WindowLayout::StripFullscreen)) =
                self.window_layout(id)
            {
                self.apply_layout(state, id, layout);
            }
        }
        self.refit_strip_views(state);
        self.relayout_strip(state);
        self.snap_all_strip_views();
    }

    /// Move `id`'s column, or `id` alone out of a shared one, to the strip
    /// of the connected output `name`, for a client's fullscreen request.
    fn move_to_strip(&mut self, state: &mut State, id: u64, name: &str) {
        if !self.takes_column(id)
            || !self.strip_output_connected(name)
            || self.strip_owner(id) == name
        {
            return;
        }
        self.cancel_strip_pointer(state);
        let Some(column) = self.windows.get(&id).map(|w| w.strip_column) else {
            return;
        };
        if self
            .windows
            .iter()
            .any(|(other, w)| *other != id && w.strip_column == column)
        {
            let column = self.split_strip_column(column);
            if let Some(window) = self.windows.get_mut(&id) {
                window.strip_column = column;
            }
        }
        let from = self.strip_key_of(id);
        self.move_to_output(state, id, name);
        let Some(workspace) = self.model.window(id).map(|entry| entry.workspace) else {
            return;
        };
        let to = self.key_for(name, workspace);
        self.append_to_strip(&[id], &to);
        self.follow_sticky_strips();
        self.refit_strip_view(state, &from);
        // The moved column is what its new strip shows, unless that strip
        // holds the focus, or its workspace is away and another window of
        // it is the one to return to.
        let focused_there = self
            .strip_selected()
            .is_some_and(|focused| self.strip_key_of(focused) == to);
        let shown = to
            .workspace
            .is_none_or(|workspace| workspace == self.model.active_workspace());
        if shown && !focused_there {
            self.follow_strip_column(state, id);
        } else {
            self.refit_strip_view(state, &to);
        }
        self.relayout_strip(state);
    }

    /// Whether `at` is over another output than the one of strip window
    /// `id`'s strip. A column aimed at the floating layer there goes back.
    fn strip_drag_left_output(&self, id: u64, at: Point<f64, Logical>) -> bool {
        let owner = self.strip_owner(id);
        self.strip_output_rects
            .iter()
            .any(|(name, rect)| name != owner && contains(*rect, at))
    }

    /// The strip that keys, swipes and new windows act on: the focused
    /// window's, else the primary's, on the active workspace.
    fn active_strip_key(&self) -> StripKey {
        self.strip_key(self.model.active_workspace())
    }

    /// The strip window `id` belongs to.
    fn strip_key_of(&self, id: u64) -> StripKey {
        let workspace = self
            .model
            .window(id)
            .map_or_else(|| self.model.active_workspace(), |entry| entry.workspace);
        self.strip_key_on(id, workspace)
    }

    /// Follow the outputs and a change of primary. A column stays on its
    /// owner's output, and only the views are keyed anew; a disconnected
    /// output's columns are gathered on the primary.
    fn refresh_strip_primary(&mut self, state: &State) {
        let rects = || {
            state.outputs.iter().map(|entry| {
                let rect = Rectangle::new(entry.loc.into(), entry.size);
                (entry.name.as_str(), rect)
            })
        };
        let seen = self.strip_output_rects.iter();
        // Compared first: the common idle tick must not allocate.
        let resized = !state.outputs.is_empty()
            && !rects().eq(seen.map(|(name, rect)| (name.as_str(), *rect)));
        let mut appeared: Vec<String> = Vec::new();
        if resized {
            appeared = rects()
                .filter(|(name, _)| !self.strip_output_connected(name))
                .map(|(name, _)| name.to_owned())
                .collect();
            self.strip_output_rects = rects()
                .map(|(name, rect)| (name.to_owned(), rect))
                .collect();
        }
        let Some(name) = state.primary_output_name() else {
            return;
        };
        // No column changes output with the primary; a plugged back
        // output's go home, and an unplugged one's are appended to the
        // primary's strip.
        self.return_strip_columns(&appeared);
        let moving: HashSet<u64> = self
            .windows
            .iter()
            .filter(|(_, window)| {
                !window.strip_output.is_empty()
                    && !self.strip_output_connected(&window.strip_output)
            })
            .map(|(id, _)| *id)
            .collect();
        let before = std::mem::replace(&mut self.strip_primary, name);
        let changed = !before.is_empty() && before != self.strip_primary;
        let primary_used = self
            .windows
            .values()
            .any(|window| window.strip_output == self.strip_primary);
        let unplugged = !before.is_empty() && !self.strip_output_connected(&before);
        let renamed = unplugged && !primary_used;
        if renamed {
            self.rename_strip(&before);
        } else {
            if changed && self.workspace_policy.only_on_primary {
                self.rekey_strip_views(&before);
            }
            // The old primary's columns keep their workspaces (ADR 0019):
            // gathered before they can pass for a secondary's.
            if unplugged {
                self.gather_strip(&before);
            }
        }
        self.follow_sticky_strips();
        while let Some(gone) = self
            .windows
            .values()
            .map(|window| &window.strip_output)
            .find(|output| !self.strip_output_connected(output))
            .filter(|output| **output != self.strip_primary)
            .cloned()
        {
            self.gather_strip(&gone);
        }
        // A gone output's views are kept for its return, while a window
        // still has its home there.
        let (rects, windows) = (&self.strip_output_rects, &self.windows);
        if !rects.is_empty() {
            self.strip_views.retain(|key, _| {
                rects.iter().any(|(name, _)| *name == key.output)
                    || windows
                        .values()
                        .any(|window| window.preferred_output.as_ref() == Some(&key.output))
            });
        }
        if resized {
            self.restore_strip_views(state, &appeared);
        }
        // Where the window a strip returns to is one that moved to the
        // primary, scroll just enough to show it; other views stay. A
        // primary that only changed name keeps its view unless each
        // workspace has strips of its own on every output.
        if !moving.is_empty() && !(renamed && self.workspace_policy.only_on_primary) {
            for workspace in self.model.workspaces().to_vec() {
                let primary = self.key_for(&self.strip_primary, workspace);
                let shown = self
                    .strip_selected()
                    .map(|id| self.strip_anchor(id))
                    .filter(|id| self.strip_key_of(*id) == primary)
                    .or_else(|| self.last_strip_window(&primary));
                if shown.is_some_and(|id| moving.contains(&id)) {
                    self.refit_strip_view(state, &primary);
                }
            }
        }
        if changed && self.workspace_policy.only_on_primary {
            let active = self.model.active_workspace();
            for output in [before, self.strip_primary.clone()] {
                if self.strip_output_connected(&output) {
                    let key = self.key_for(&output, active);
                    let max = self.strip_max_offset_of(state, &key);
                    let view = self.strip_view_mut(key);
                    view.offset = view.offset.min(max);
                }
            }
        }
    }

    /// The primary changed from `before` while `workspaces-only-on-primary`
    /// is on, so both strips' keys do too: the new primary's view becomes its
    /// active workspace's, and the old primary's strip keeps the one it was
    /// showing, or, gone, hands those of the other workspaces on.
    fn rekey_strip_views(&mut self, before: &str) {
        let active = self.model.active_workspace();
        let primary = self.strip_primary.clone();
        let key = |output: &str, workspace| StripKey {
            output: output.to_owned(),
            workspace,
        };
        let new = self.strip_views.remove(&key(&primary, None));
        if self.strip_output_connected(before) {
            let old = self.strip_view_state(&key(before, Some(active)));
            self.strip_views.retain(|key, _| key.output != before);
            self.strip_views.insert(key(before, None), old);
        } else {
            for workspace in self.model.workspaces().to_vec() {
                let from = key(before, Some(workspace));
                if let Some(view) = self.strip_views.get(&from).copied() {
                    if workspace != active {
                        self.strip_views
                            .insert(key(&primary, Some(workspace)), view);
                    }
                }
            }
        }
        if let Some(view) = new {
            self.strip_views.insert(key(&primary, Some(active)), view);
        }
    }

    /// Hand the columns of the strip `before` to the primary, with a copy
    /// of its views; `before` keeps its own for its return.
    fn rename_strip(&mut self, before: &str) {
        for window in self.windows.values_mut() {
            if window.strip_output == before {
                Self::remember_home(window, before);
                window.strip_output.clone_from(&self.strip_primary);
            }
        }
        // The primary's own views, of empty strips, would compete for the
        // same keys as the ones it takes over.
        self.strip_views
            .retain(|key, _| key.output != self.strip_primary);
        let taken: Vec<(StripKey, StripViewState)> = self
            .strip_views
            .iter()
            .filter(|(key, _)| key.output == before)
            .map(|(key, view)| {
                let key = StripKey {
                    output: self.strip_primary.clone(),
                    workspace: key.workspace,
                };
                (key, *view)
            })
            .collect();
        self.strip_views.extend(taken);
    }

    fn strip_view_state(&self, key: &StripKey) -> StripViewState {
        self.strip_views.get(key).copied().unwrap_or_default()
    }

    /// The view window `id` is drawn with: its strip's.
    fn strip_view_of(&self, id: u64) -> StripViewState {
        self.strip_view_state(&self.strip_key_of(id))
    }

    fn strip_offset_of(&self, key: &StripKey) -> f64 {
        self.strip_view_state(key).offset
    }

    fn strip_view_mut(&mut self, key: StripKey) -> &mut StripViewState {
        self.strip_views.entry(key).or_default()
    }

    /// `workspace`'s key, the same across renumbering.
    pub(crate) fn workspace_key(&mut self, workspace: u32) -> u64 {
        self.workspace_keys.key(workspace)
    }

    fn remap_strip_offsets(&mut self, indices: &[(u32, u32)]) {
        self.workspace_keys.remap(indices);
        let remap: HashMap<u32, u32> = indices.iter().copied().collect();
        self.strip_views = std::mem::take(&mut self.strip_views)
            .into_iter()
            .filter_map(|(mut key, view)| {
                if let Some(workspace) = key.workspace {
                    key.workspace = Some(*remap.get(&workspace)?);
                }
                Some((key, view))
            })
            .collect();
    }

    /// Renumber the workspaces remembered by index: the one the user left
    /// last, and those that opening windows were sent away from.
    fn remap_departed_workspace(&mut self, indices: &[(u32, u32)]) {
        let remap = |workspace: u32| {
            indices
                .iter()
                .find_map(|(old, new)| (*old == workspace).then_some(*new))
        };
        self.departed_workspace = self.departed_workspace.and_then(remap);
        for opening in self.opening.values_mut() {
            opening.home = opening.home.and_then(remap);
            opening.beside = opening.beside.take().and_then(|before| {
                Some(StripBefore {
                    workspace: remap(before.workspace)?,
                    ..before
                })
            });
        }
    }

    fn set_strip_offset(&mut self, offset: f64) {
        self.strip_view_mut(self.active_strip_key()).offset = offset;
    }

    /// Current strip view offset target (scroll mode): where the active
    /// workspace's view is going, which layout and tests use.
    pub fn strip_offset(&self) -> f64 {
        self.strip_offset_of(&self.active_strip_key())
    }

    /// Every strip, for the state snapshot: its output, workspace, view
    /// offset and the window ids of its columns. Empty outside scroll mode.
    pub fn strips_summary(&self) -> serde_json::Value {
        if self.mode != SessionMode::Scroll {
            return serde_json::json!([]);
        }
        self.all_strips()
            .into_iter()
            .map(|key| {
                let columns: Vec<Vec<u64>> = self
                    .strip_columns_on(&key)
                    .into_iter()
                    .map(|(_, members)| members)
                    .collect();
                serde_json::json!({
                    "output": key.output,
                    "workspace": key.workspace,
                    "offset": self.strip_offset_of(&key),
                    "columns": columns,
                })
            })
            .collect()
    }

    /// Where the strip view is drawn this frame; equals
    /// [`strip_offset`](Self::strip_offset) once its animation settles.
    pub fn strip_view(&self) -> f64 {
        self.strip_view_state(&self.active_strip_key()).shown
    }

    /// Where the view is going in the active workspace's strip, for the top
    /// bar's position bar (#2010); `None` outside scroll mode and on an
    /// empty strip.
    pub fn strip_view_position(&self, state: &State) -> Option<tuna_shell_control::StripView> {
        if self.mode != SessionMode::Scroll {
            return None;
        }
        let columns = self.strip_active_columns();
        let focused = self
            .strip_target()
            .and_then(|id| Self::strip_locate(&columns, self.strip_anchor(id)))
            .map(|(column, _)| column);
        let view_w = self
            .strip_work_area_on(state, &self.active_strip_key().output)
            .size
            .w;
        crate::strip_view::strip_view(
            columns.len(),
            focused,
            f64::from(self.strip_total(&columns, view_w) + 2 * self.strip_layout_gap()),
            f64::from(view_w),
            self.strip_offset(),
        )
    }

    /// The active workspace's strip in small while a strip navigation is
    /// under way with Super held (#2010, PaperWM's minimap), the selected
    /// column as its focused one. `None` with fewer than two columns, in
    /// the overview and while locked.
    pub fn strip_minimap(&self, state: &State) -> Option<tuna_shell_control::StripMinimap> {
        if self.strip_preview.is_empty() || self.overview_open || self.session_locked {
            return None;
        }
        let view = self
            .strip_view_position(state)
            .filter(|view| view.columns > 1)?;
        let columns = self.strip_active_columns();
        let view_w = self
            .strip_work_area_on(state, &self.active_strip_key().output)
            .size
            .w;
        let gap = self.strip_layout_gap();
        crate::strip_view::strip_minimap(
            view,
            f64::from(self.strip_total(&columns, view_w) + 2 * gap),
            f64::from(view_w),
            f64::from(gap),
            columns.into_iter().map(|(_, members)| {
                let width = self.strip_column_pixels(&members, view_w);
                (f64::from(width), members)
            }),
        )
    }

    /// Where each visible strip window's column animation heads, in strip
    /// coordinates.
    fn strip_column_targets(&self) -> Vec<(u64, Rectangle<i32, Logical>)> {
        self.visible_entries()
            .into_iter()
            .filter(|(id, _, _)| self.window_layout(*id) == Some(WindowLayout::Strip))
            .map(|(id, _, mut rect)| {
                // The layout's own rounding: a view scrolled by part of a
                // pixel must not move the target and restart an easing.
                rect.loc.x += self.strip_column_layout_offset(id);
                (id, rect)
            })
            .collect()
    }

    /// Whether the strip is still moving: its view, or a window whose
    /// column is not drawn where the layout puts it. A new layout counts
    /// before the first frame that heads for it, since the pointer picks
    /// windows where they are drawn (#2307).
    pub fn strip_animating(&self) -> bool {
        self.mode == SessionMode::Scroll
            && (self.strip_pointer_edge_pressure() != 0.0
                || self.strip_drifting()
                || self
                    .strip_views
                    .values()
                    .any(|view| view.shown != view.offset)
                || self
                    .column_animations
                    .values()
                    .any(crate::animation::ColumnSpring::running)
                || self.selection_moving()
                || self.strip_column_targets().iter().any(|(id, rect)| {
                    self.column_animations
                        .get(id)
                        .is_some_and(|animation| animation.to != *rect)
                }))
    }

    /// How the focused column is marked.
    pub fn focus_indicator(&self) -> FocusIndicator {
        self.focus_indicator
    }

    /// The look of the `paperwm` focus indicator.
    pub fn selection_style(&self) -> SelectionStyle {
        self.selection_style
    }

    /// Apply `org.tuna.shell.strip selection-border-*`.
    pub fn set_selection_style(&mut self, style: SelectionStyle) {
        self.selection_style = style;
    }

    /// The look of the `ring` focus indicator.
    pub fn focus_ring(&self) -> FocusRing {
        self.focus_ring
    }

    /// Apply `org.tuna.shell.strip focus-ring-*`.
    pub fn set_focus_ring(&mut self, ring: FocusRing) {
        self.focus_ring = ring;
    }

    /// The ring's colour now, drawn unless [`Self::focus_ring_gradient`]
    /// replaces it. `accent` is GNOME's accent colour.
    pub fn focus_ring_color(&self, state: &State, accent: [f32; 3]) -> Option<[f32; 3]> {
        let (active, urgent) = self.focus_ring_state(state)?;
        Some(self.focus_ring.with_accent(accent).color(active, urgent))
    }

    /// The ring's gradient now, if one is set for its state.
    pub fn focus_ring_gradient(&self, state: &State) -> Option<Gradient> {
        let (active, urgent) = self.focus_ring_state(state)?;
        self.focus_ring.gradient(active, urgent)
    }

    /// Whether the ring is active and urgent now: inactive while another
    /// surface (a shell menu) holds the keyboard. A seat focus of none is a change under
    /// way or an X11 client that takes the input focus itself, so the
    /// ring does not dim for it. Nor does it while strip navigation has
    /// moved it to a window that Super's release will focus; that window's
    /// urgency is the one shown.
    fn focus_ring_state(&self, state: &State) -> Option<(bool, bool)> {
        let id = self.strip_selected()?;
        let keyboard = state.keyboard_focus_root();
        let focused = self
            .model
            .focused()
            .and_then(|id| self.keyboard_surface(state, id));
        let active = keyboard.is_none() || keyboard == focused;
        let urgent = self.is_urgent(id) || self.demands_attention(id);
        Some((active, urgent))
    }

    /// The look of the border around every strip window.
    pub fn strip_border(&self) -> FocusRing {
        self.strip_border
    }

    /// Apply `org.tuna.shell.strip border-*`. A new width lays the strip
    /// out again; returns whether it did.
    pub fn set_strip_border(&mut self, state: &mut State, border: FocusRing) -> bool {
        let before = std::mem::replace(&mut self.strip_border, border);
        if before.width == border.width {
            return false;
        }
        self.apply_strip_setting(state);
        true
    }

    /// Whether the border of `id` is active and urgent now: active on the
    /// window the ring would mark, by the ring's rule. Unlike the ring's,
    /// any window's border shows its urgency.
    fn strip_border_state(&self, state: &State, id: u64) -> (bool, bool) {
        match self.focus_ring_state(state) {
            Some(focused) if self.strip_selected() == Some(id) => focused,
            _ => (false, self.is_urgent(id) || self.demands_attention(id)),
        }
    }

    /// The colour of `id`'s border now, and the gradient that replaces it,
    /// if one is set.
    pub fn strip_border_look(&self, state: &State, id: u64) -> ([f32; 3], Option<Gradient>) {
        let (active, urgent) = self.strip_border_state(state, id);
        (
            self.strip_border.color(active, urgent),
            self.strip_border.gradient(active, urgent),
        )
    }

    /// How far `id`'s border reaches past it: nothing for a window that is
    /// not laid out in the strip, such as a dialog or a fullscreen window.
    pub fn strip_border_width(&self, id: u64) -> i32 {
        if self.mode == SessionMode::Scroll && self.window_layout(id) == Some(WindowLayout::Strip) {
            self.strip_border.width
        } else {
            0
        }
    }

    /// The windows with a border this frame, with where each is drawn and
    /// its opacity: the drawn strip windows, minimizing ones aside.
    pub fn bordered_windows(&self) -> Vec<(u64, Rectangle<i32, Logical>, f32)> {
        if self.mode != SessionMode::Scroll || self.strip_border.width <= 0 {
            return Vec::new();
        }
        self.render_entries()
            .into_iter()
            .filter(|(id, ..)| self.strip_border_width(*id) > 0 && !self.is_minimized(*id))
            .map(|(id, window, rect)| (id, rect, self.render_alpha(&window)))
            .collect()
    }

    /// Where scroll mode opens new windows.
    pub fn open_window_position(&self) -> OpenWindowPosition {
        self.open_position
    }

    /// Set where scroll mode opens new windows.
    pub fn set_open_window_position(&mut self, position: OpenWindowPosition) {
        self.open_position = position;
    }

    /// How scroll mode positions the focused column.
    pub fn centering_mode(&self) -> CenterFocusedColumn {
        self.center_focused_column
    }

    /// Windows currently picked up in take mode, in the order taken.
    pub fn taken_windows(&self) -> &[u64] {
        &self.taken
    }

    /// Apply `org.tuna.shell.strip focus-indicator`.
    pub fn set_focus_indicator(&mut self, indicator: FocusIndicator) {
        self.focus_indicator = indicator;
    }

    /// Apply the live niri scrolling-layout settings.
    pub fn set_strip_preferences(
        &mut self,
        state: &mut State,
        gap: i32,
        presets: Vec<f64>,
        centering: CenterFocusedColumn,
    ) -> bool {
        let gap = gap.clamp(0, Self::MAX_STRIP_GAP);
        let presets: Vec<f64> = presets
            .into_iter()
            .filter(|value| value.is_finite() && 0.0 < *value && *value <= 1.0)
            .collect();
        if self.strip_gap == gap
            && self.strip_presets == presets
            && self.center_focused_column == centering
        {
            return false;
        }
        self.strip_gap = gap;
        self.strip_presets = presets;
        self.center_focused_column = centering;
        self.apply_strip_setting(state);
        true
    }

    /// Lay the strip out again after a layout setting changed, the
    /// focused column kept in view.
    fn apply_strip_setting(&mut self, state: &mut State) {
        if self.mode != SessionMode::Scroll {
            return;
        }
        let before = self.strip_offset();
        self.follow_focus(state);
        let target = self.strip_offset();
        self.set_strip_offset(before);
        self.scroll_strip_view(state, target - before);
        self.relayout_strip(state);
    }

    /// Apply `org.tuna.shell.strip strut-*` live. Returns whether they
    /// changed.
    pub fn set_strip_struts(&mut self, state: &mut State, struts: StripStruts) -> bool {
        if self.strip_struts == struts {
            return false;
        }
        self.strip_struts = struts;
        self.apply_strip_setting(state);
        true
    }

    /// Apply `org.tuna.shell.strip insert-hint` (niri's `insert-hint`
    /// `off`). Returns whether it changed.
    pub fn set_insert_hint(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.insert_hint, on) != on
    }

    /// Apply `org.tuna.shell.strip move-leaves-layout`: whether the strip
    /// closes up behind a dragged window, as in niri. A move under way
    /// keeps the choice it started with. Returns whether it changed.
    pub fn set_move_leaves_layout(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.move_leaves_layout, on) != on
    }

    /// Apply `org.tuna.shell.strip.keybindings`: the accelerators read for
    /// each key, the others keeping their defaults. Returns whether they
    /// changed.
    pub fn set_strip_keybindings(&mut self, read: &[(String, Vec<String>)]) -> bool {
        self.strip_keys.set(read)
    }

    /// The `org.tuna.shell.strip.keybindings` keys not at their defaults,
    /// with their accelerators.
    pub fn changed_strip_keybindings(&self) -> BTreeMap<String, Vec<String>> {
        self.strip_keys.changed()
    }

    /// Keep the first `count` workspaces while in scroll mode with dynamic
    /// workspaces (`org.tuna.shell.strip keep-named-workspaces`), from the
    /// next [`Self::reconcile_dynamic_workspaces`]. Returns whether it
    /// changed.
    pub fn set_kept_workspaces(&mut self, count: u32) -> bool {
        std::mem::replace(&mut self.kept_workspaces, count) != count
    }

    /// Apply `org.tuna.shell.strip open-on-workspace` (app id to workspace
    /// name) with GNOME's `workspace-names`. Only windows opened from now
    /// on follow it.
    pub fn set_open_on_workspace(&mut self, rules: HashMap<String, String>, names: Vec<String>) {
        self.open_on_workspace = rules;
        self.workspace_names = names;
    }

    /// Apply `org.tuna.shell.strip workspaces-without-top-bar`: names from
    /// `workspace-names`. A name that leaves the list forgets what
    /// Super+Ctrl+B chose for it.
    pub fn set_workspaces_without_top_bar(&mut self, names: &[String]) {
        self.without_top_bar = names
            .iter()
            .map(|name| name.trim())
            .filter(|name| !name.is_empty())
            .map(String::from)
            .collect();
        self.top_bar_back
            .retain(|name| self.without_top_bar.contains(name));
    }

    /// Apply `org.tuna.shell.strip default-column-width`: the work-area
    /// fraction columns opened from now on take, or 0 for the width their
    /// window chooses. Columns already in the strip keep theirs.
    pub fn set_strip_default_width(&mut self, width: f64) {
        self.strip_default_width = if (0.0..=1.0).contains(&width) {
            width
        } else {
            Self::STRIP_DEFAULT_PROPORTION
        };
    }

    /// Apply `org.tuna.shell.strip window-rules`. Windows already open keep
    /// their widths, workspaces and layers.
    pub fn set_window_rules(&mut self, rules: WindowRules) {
        self.window_rules = rules;
    }

    /// Apply `org.tuna.shell.strip focus-follows-mouse-max-scroll`: how
    /// far, as a fraction of the work-area width, sloppy and mouse focus
    /// may scroll the view to show the hovered column. Takes effect from
    /// the next hover; neither the view nor the focus moves now.
    pub fn set_strip_hover_max_scroll(&mut self, limit: f64) {
        self.strip_hover_max_scroll = if (0.0..=1.0).contains(&limit) {
            limit
        } else {
            0.0
        };
    }

    /// PaperWM's `drift-speed` default.
    pub const STRIP_DRIFT_SPEED: i32 = 2;

    /// Apply `org.tuna.shell.strip drift-speed`: how fast a held drift key
    /// goes on sliding the view, in pixels per millisecond; 0 leaves its
    /// step alone. A drift under way changes speed.
    pub fn set_strip_drift_speed(&mut self, speed: i32) {
        self.strip_drift_speed = speed.clamp(0, 20);
    }

    /// Apply `org.tuna.shell.strip`'s animation keys. A motion already
    /// running finishes as it began unless its target moves.
    pub fn set_animation_settings(
        &mut self,
        settings: crate::animation_settings::AnimationSettings,
    ) {
        self.animation_settings = settings;
    }

    /// Whether high contrast is on (the selection draws opaque).
    pub fn high_contrast(&self) -> bool {
        self.high_contrast
    }

    /// Apply `org.gnome.desktop.a11y.interface high-contrast`.
    pub fn set_high_contrast(&mut self, on: bool) {
        self.high_contrast = on;
    }

    /// Whether the top bar is hidden: on a workspace listed in
    /// `workspaces-without-top-bar` unless Super+Ctrl+B brought it back
    /// there, on any other when Super+Ctrl+B has hidden it. Only scroll mode
    /// hides it: the chord that brings it back exists nowhere else.
    pub fn top_bar_hidden(&self) -> bool {
        self.mode == SessionMode::Scroll
            && match self.name_without_top_bar() {
                Some(name) => !self.top_bar_back.contains(name),
                None => self.top_bar_off,
            }
    }

    /// The active workspace's trimmed name, if `workspaces-without-top-bar`
    /// lists it.
    fn name_without_top_bar(&self) -> Option<&str> {
        let active = self.model.active_workspace();
        let position = self.model.workspaces().iter().position(|w| *w == active)?;
        let name = self.workspace_names.get(position)?.trim();
        self.without_top_bar.contains(name).then_some(name)
    }

    /// Super+Ctrl+B: on a listed workspace only that name's bar changes,
    /// for the session; on any other the session-wide choice does.
    fn toggle_top_bar(&mut self) {
        match self.name_without_top_bar().map(String::from) {
            Some(name) => {
                if !self.top_bar_back.remove(&name) {
                    self.top_bar_back.insert(name);
                }
            }
            None => self.top_bar_off = !self.top_bar_off,
        }
    }

    /// Layouts chosen from the keyboard since the last call.
    pub fn take_mode_writes(&mut self) -> Vec<LayoutMode> {
        std::mem::take(&mut self.mode_writes)
    }

    /// The window layout in force.
    pub fn layout_mode(&self) -> LayoutMode {
        match self.mode {
            SessionMode::Scroll => LayoutMode::Scrolling,
            SessionMode::Gnome => self.previous_layout_mode(),
        }
    }

    /// The layout leaving scroll mode goes back to; outside scroll mode,
    /// the one in force.
    pub fn previous_layout_mode(&self) -> LayoutMode {
        if self.mosaic_enabled() {
            LayoutMode::Mosaic
        } else {
            LayoutMode::Windowed
        }
    }

    /// Switch to `mode`. Scrolling keeps the current layout as the one to
    /// go back to.
    pub fn set_layout_mode(&mut self, state: &mut State, mode: LayoutMode) {
        let scroll = mode == LayoutMode::Scrolling;
        if scroll != (self.mode == SessionMode::Scroll) {
            self.set_scroll(state, scroll);
        }
        if !scroll {
            self.set_mosaic(mode == LayoutMode::Mosaic);
        }
    }

    /// Switch to scroll mode, or from it back to the previous layout.
    /// Returns the layout now in force.
    pub fn toggle_scrolling(&mut self, state: &mut State) -> LayoutMode {
        let mode = match self.layout_mode() {
            LayoutMode::Scrolling => self.previous_layout_mode(),
            _ => LayoutMode::Scrolling,
        };
        self.set_layout_mode(state, mode);
        mode
    }

    /// Open-window-position cycles made from the keyboard since the last
    /// call.
    pub fn take_position_writes(&mut self) -> Vec<OpenWindowPosition> {
        std::mem::take(&mut self.position_writes)
    }

    /// Center-focused-column cycles made from the keyboard since the last
    /// call.
    pub fn take_centering_writes(&mut self) -> Vec<CenterFocusedColumn> {
        std::mem::take(&mut self.centering_writes)
    }

    /// The focused strip window and its column's motion; `None` when
    /// nothing in the strip holds the focus.
    fn selection_target(&self) -> Option<(u64, crate::animation::ColumnSpring)> {
        if self.mode != SessionMode::Scroll {
            return None;
        }
        let id = self.strip_selected()?;
        Some((id, *self.column_animations.get(&id)?))
    }

    /// Whether the selection still has to move: it is on its way between
    /// windows, or focus moved since the last frame stepped it.
    fn selection_moving(&self) -> bool {
        if self.focus_indicator != FocusIndicator::PaperWm {
            return false;
        }
        match (&self.selection, self.selection_target()) {
            (Some(mark), Some((target, _))) => mark.id != target || mark.running(),
            (None, Some(_)) => true,
            (Some(_), None) => true,
            (None, None) => false,
        }
    }

    /// Aim the selection at the focused column, before this frame moves
    /// either: it appears there at once, and goes to a newly focused window
    /// with the columns' own animations. On another workspace it appears
    /// there at once too: each workspace has its own mark.
    fn aim_selection(&mut self) {
        let target = self.selection_target();
        let settings = self.animation_settings;
        let workspace = self.model.active_workspace();
        if std::mem::replace(&mut self.selection_workspace, workspace) != workspace {
            self.selection = None;
        }
        match (&mut self.selection, target) {
            (Some(mark), Some((id, column))) => mark.retarget(id, &column, &settings),
            (selection, target) => {
                *selection = target.map(|(id, column)| crate::animation::FocusMark::on(id, &column))
            }
        }
    }

    /// Step the selection along with the focused column, already stepped.
    /// Reduced motion jumps. True while it moves between windows.
    fn step_selection(&mut self, dt: f64) -> bool {
        let target = self.selection_target();
        let animate = self.animations_enabled;
        match (&mut self.selection, target) {
            (Some(mark), Some((_, column))) => mark.step(dt, &column, animate),
            _ => false,
        }
    }

    /// Where the PaperWM selection's window rectangle is drawn this frame
    /// (logical, on screen); the selection itself extends past it.
    pub fn selection_rect(&self) -> Option<Rectangle<i32, Logical>> {
        if self.focus_indicator != FocusIndicator::PaperWm {
            return None;
        }
        let (target, _) = self.selection_target()?;
        // A dragged window carries its column with the pointer.
        let slide = self.slide_offset(target);
        if matches!(self.grab, Some(PointerGrab::StripMove { .. }))
            || self.toplevel_strip_dragged().is_some()
        {
            return self
                .render_geometry(target)
                .map(|rect| Rectangle::new(rect.loc + slide, rect.size));
        }
        let mut rect = self.selection.as_ref()?.value();
        rect.loc.x = self.strip_drawn_x(target, rect.loc.x);
        rect.loc += slide;
        Some(rect)
    }

    /// The focus marks drawn this frame: the focused workspace's, and
    /// while a workspace slide runs, one for each other workspace in view,
    /// as niri rings every workspace. It marks what arriving there would
    /// mark, so nothing pops when the slide ends: the window the switch
    /// focuses, which `paperwm` marks only if it is a column. Each mark
    /// is shifted and faded with its workspace.
    pub fn focus_marks(&self) -> Vec<DrawnMark> {
        if self.mode != SessionMode::Scroll
            || self.overview_open
            || self.focus_indicator == FocusIndicator::None
        {
            return Vec::new();
        }
        let sliding = self.workspace_slide.running();
        // `None` while `id`'s workspace is out of view.
        let shown = |id: u64| {
            let workspace = self.model.window(id)?.workspace;
            if !sliding || self.on_all_workspaces(id) {
                return Some((workspace, Point::default(), 1.0));
            }
            let slide = self.frame_slide_placement(id, workspace)?;
            Some((workspace, (slide.dx, slide.dy).into(), slide.alpha))
        };
        let mut marks = Vec::new();
        if let Some(window) = self.strip_selected() {
            // The selection's rectangle has the slide in it already.
            let rect = match self.focus_indicator {
                FocusIndicator::PaperWm => self.selection_rect(),
                _ => self
                    .render_geometry(window)
                    .map(|r| Rectangle::new(r.loc + self.slide_offset(window), r.size)),
            };
            if let Some(((workspace, _, alpha), rect)) = shown(window).zip(rect) {
                marks.push(DrawnMark {
                    workspace,
                    window,
                    rect,
                    alpha,
                    focused: true,
                });
            }
        }
        if !sliding {
            return marks;
        }
        let active = self.model.active_workspace();
        let hidden = self.hidden_windows();
        for &workspace in self.model.workspaces() {
            if workspace == active {
                continue;
            }
            let Some(window) = self
                .topmost_on(workspace, &hidden)
                // A modal dialog takes its parent's focus.
                .map(|id| self.modal_target(id))
                .filter(|&id| {
                    // A window on every workspace has its one mark.
                    !self.on_all_workspaces(id)
                        && self.strip_key_on(id, workspace) == self.strip_key(workspace)
                        && (self.focus_indicator != FocusIndicator::PaperWm
                            || self.window_layout(id) == Some(WindowLayout::Strip))
                })
            else {
                continue;
            };
            if let Some(((_, offset, alpha), r)) = shown(window).zip(self.render_geometry(window)) {
                marks.push(DrawnMark {
                    workspace,
                    window,
                    rect: Rectangle::new(r.loc + offset, r.size),
                    alpha,
                    focused: false,
                });
            }
        }
        marks
    }

    /// The colour of the ring on `window`, on a workspace that is not
    /// focused, and the gradient that replaces it, if one is set.
    pub fn unfocused_ring_look(&self, window: u64) -> ([f32; 3], Option<Gradient>) {
        let urgent = self.is_urgent(window) || self.demands_attention(window);
        (
            self.focus_ring.color(false, urgent),
            self.focus_ring.gradient(false, urgent),
        )
    }

    /// Jump the active strip's drawn view onto its target (no animation).
    fn snap_strip_view(&mut self) {
        self.strip_view_mut(self.active_strip_key()).snap();
    }

    /// [`snap_strip_view`](Self::snap_strip_view) for every strip.
    fn snap_all_strip_views(&mut self) {
        self.strip_views.values_mut().for_each(StripViewState::snap);
    }

    /// Apply the live motion policy (whether translation animates) and
    /// finish motion already in flight when it no longer may.
    pub fn set_motion_allowed(&mut self, enabled: bool) {
        self.animations_enabled = enabled;
        if !enabled {
            self.strip_drift = None;
            self.mosaic_land_all();
            self.snap_all_strip_views();
            for animation in self.column_animations.values_mut() {
                animation.step(0.0, false);
            }
            self.aim_selection();
            self.step_selection(0.0);
        }
    }

    fn reset_strip_edge(&mut self) {
        self.strip_edge_direction = 0;
        self.strip_edge_elapsed = 0.0;
        self.strip_edge_first_frame = false;
    }

    /// The farthest edge scrolling goes in work area `work`. The bands
    /// that start it stay at the edges of `work`, outside any struts, as
    /// niri's do.
    fn strip_edge_max(&self, key: &StripKey, work: Rectangle<i32, Logical>) -> f64 {
        let work = self.strip_area(work);
        let extent =
            self.strip_laid_out_columns(key)
                .into_iter()
                .fold(0i64, |extent, (_, members)| {
                    extent
                        .saturating_add(i64::from(self.strip_column_pixels(&members, work.size.w)))
                        .saturating_add(i64::from(self.strip_layout_gap()))
                });
        // One interior gap per column and one additional end gap.
        (extent
            .saturating_add(i64::from(self.strip_layout_gap()))
            .saturating_sub(i64::from(work.size.w)))
        .max(0) as f64
    }

    /// Tell the strip where a client drag-and-drop is (`None` when none
    /// runs, or when the overview or a shell drag owns it), so the view
    /// scrolls at the output edge as niri's `dnd-edge-view-scroll` does.
    pub fn set_client_dnd_edge(&mut self, state: &State, active: bool) {
        self.client_dnd_edge = active.then(|| {
            let pos = self.client_dnd_pos(state);
            let output = self.strip_output_at(pos).unwrap_or(&self.strip_primary);
            (pos, Self::output_work_area(state, output))
        });
    }

    /// The output whose strip is at `pos`, if any; the primary while no
    /// output is known.
    fn strip_output_at(&self, pos: Point<f64, Logical>) -> Option<&str> {
        if self.strip_output_rects.is_empty() {
            return Some(&self.strip_primary);
        }
        self.strip_output_rects
            .iter()
            .find(|(_, rect)| contains(*rect, pos))
            .map(|(name, _)| name.as_str())
    }

    /// Edge scrolling at the pointer. A strip move keeps its own band and
    /// speed; a client drag follows niri's defaults.
    fn strip_edge_source(&self) -> Option<StripEdgeSource> {
        if self.mode != SessionMode::Scroll || self.overview_open || self.workspace_slide.running()
        {
            return None;
        }
        if let Some(PointerGrab::StripMove {
            owner, to_floating, ..
        }) = self.grab
        {
            // Over the floating layer the edges tile instead.
            if to_floating
                || self.model.active_workspace() != owner.workspace
                || !self.strip_owner_present(owner.id)
                || !self
                    .model
                    .window(owner.id)
                    .is_some_and(|entry| entry.workspace == owner.workspace)
            {
                return None;
            }
            // The strip under the pointer, else the window's own.
            let home = self.strip_owner(owner.id);
            let output = self.strip_output_at(self.grab_point()).unwrap_or(home);
            let work = if output == home {
                owner.work
            } else {
                let over = self.strip_move_work.as_ref();
                over.filter(|(name, _)| name == output)?.1
            };
            return Some(StripEdgeSource {
                output: output.to_owned(),
                pos: self.grab_point(),
                work,
                workspace: owner.workspace,
                trigger: 10.0,
                speed: 50.0,
            });
        }
        if self.grab.is_some() {
            return None;
        }
        let (pos, work) = self.client_dnd_edge?;
        Some(StripEdgeSource {
            output: self.strip_output_at(pos)?.to_owned(),
            pos,
            work,
            workspace: self.model.active_workspace(),
            trigger: DND_EDGE_TRIGGER,
            speed: DND_EDGE_SPEED,
        })
    }

    fn strip_pointer_edge_pressure(&self) -> f64 {
        let Some(source) = self.strip_edge_source() else {
            return 0.0;
        };
        let StripEdgeSource {
            output,
            pos,
            work,
            workspace,
            trigger,
            ..
        } = source;
        if !pos.x.is_finite() || !pos.y.is_finite() || work.size.w <= 0 || work.size.h <= 0 {
            return 0.0;
        }
        let x = pos.x - f64::from(work.loc.x);
        let y = pos.y - f64::from(work.loc.y);
        if y < 0.0 || y >= f64::from(work.size.h) {
            return 0.0;
        }
        let width = f64::from(work.size.w);
        let band = trigger.min(width / 2.0);
        let x = x.clamp(0.0, width);
        let pressure = if x < band {
            -(band - x) / band
        } else if width - x < band {
            (band - (width - x)) / band
        } else {
            0.0
        };
        let key = self.key_for(&output, workspace);
        let offset = self.strip_offset_of(&key);
        if (pressure < 0.0 && offset <= 0.0)
            || (pressure > 0.0 && offset >= self.strip_edge_max(&key, work))
        {
            0.0
        } else {
            pressure
        }
    }

    fn observe_strip_edge(&mut self) {
        let pressure = self.strip_pointer_edge_pressure();
        let direction = if pressure < 0.0 {
            -1
        } else if pressure > 0.0 {
            1
        } else {
            0
        };
        if direction != self.strip_edge_direction {
            self.strip_edge_direction = direction;
            self.strip_edge_elapsed = 0.0;
            self.strip_edge_first_frame = direction != 0;
        }
    }

    fn step_strip_pointer_edge(&mut self, dt: f64) -> bool {
        self.observe_strip_edge();
        let pressure = self.strip_pointer_edge_pressure();
        if pressure == 0.0 {
            self.reset_strip_edge();
            return false;
        }
        if self.strip_edge_first_frame {
            // The previous renderer timestamp may precede this drag by minutes.
            self.strip_edge_first_frame = false;
            return true;
        }
        if !dt.is_finite() || dt <= 0.0 {
            return true;
        }
        let dt = dt.min(0.05);
        let old_dwell = self.strip_edge_elapsed;
        self.strip_edge_elapsed = (old_dwell + dt).min(0.1);
        let moving_dt = (old_dwell + dt - 0.1).max(0.0).min(dt);
        if moving_dt == 0.0 {
            return true;
        }
        let Some(source) = self.strip_edge_source() else {
            return false;
        };
        let StripEdgeSource {
            output,
            work,
            workspace,
            speed,
            ..
        } = source;
        let key = self.key_for(&output, workspace);
        let next = (self.strip_offset_of(&key) + pressure * speed * moving_dt)
            .clamp(0.0, self.strip_edge_max(&key, work));
        self.slide_strip_view(&key, next);
        // Direct viewport movement cancels only the view spring. Independent
        // column/family springs keep their current position and velocity;
        // clearing them would jump a newly mapped family's neighbors to target.
        self.strip_view_mut(key).snap();
        self.strip_pointer_edge_pressure() != 0.0
    }

    /// The user is about to slide the view of the strip `key` to `next`.
    fn note_strip_slide(&mut self, key: &StripKey, next: f64) {
        if next != self.strip_offset_of(key) {
            self.strip_slides = self.strip_slides.wrapping_add(1);
        }
    }

    /// The columns of the strips on `workspace`, for
    /// [`Self::layout_snapshot`]: of those shown on every workspace, or of
    /// those of `workspace` alone.
    fn snapshot_columns(
        &self,
        workspace: u32,
        everywhere: bool,
    ) -> Vec<crate::layout_events::Column> {
        use crate::layout_events::{Column, Width};
        self.strips_on(workspace)
            .iter()
            .filter(|key| key.workspace.is_none() == everywhere)
            .flat_map(|key| self.strip_columns_on(key))
            .filter_map(|(id, mut windows)| {
                // One the user put on every workspace moves with the view.
                windows.retain(|id| {
                    self.windows.get(id).is_some_and(|w| {
                        !w.minimized
                            && !w.sticky
                            && (self.on_sticky_strip(*id) || !self.on_all_workspaces(*id))
                    })
                });
                let width = self.strip_column_width(*windows.first()?);
                Some(Column {
                    id,
                    windows,
                    width: Width {
                        preset: width.preset,
                        fixed: width.fixed,
                        full: width.full,
                        awaits_client: width.awaits_client,
                        own_sets: width.own_sets,
                    },
                })
            })
            .collect()
    }

    /// Scroll mode's layout now, for [`crate::layout_events`]; `None`
    /// outside scroll mode.
    pub fn layout_snapshot(&mut self) -> Option<crate::layout_events::Snapshot> {
        use crate::layout_events::Snapshot;
        if self.mode != SessionMode::Scroll {
            return None;
        }
        let active = self.model.active_workspace();
        let mut workspaces = BTreeMap::new();
        for workspace in self.model.workspaces().to_vec() {
            let columns = self.snapshot_columns(workspace, false);
            workspaces.insert(self.workspace_keys.key(workspace), columns);
        }
        // Under a key of their own, which a workspace switch leaves alone.
        let everywhere = self.snapshot_columns(active, true);
        if !everywhere.is_empty() {
            workspaces.insert(crate::layout_events::EVERY_WORKSPACE, everywhere);
        }
        Some(Snapshot {
            active: self.workspace_keys.key(active),
            fixed_workspaces: self.model.fixed_workspace_count(),
            workspaces,
            windows: self.windows.keys().copied().collect(),
            sent_moves: self
                .windows
                .iter()
                .map(|(id, window)| (*id, window.sent_moves))
                .collect(),
            opening: self.opening.keys().copied().collect(),
            focused: self.strip_selected().map(|id| self.strip_anchor(id)),
            offset: self.strip_offset(),
            slides: self.strip_slides,
            sliding: self.strip_gesture.is_some()
                || self.strip_drift.is_some()
                || self.strip_edge_direction != 0,
            grabbed: self.grab.and_then(Self::strip_grab_owner).is_some(),
            overview: self.overview_open,
        })
    }

    /// Move the view target of the strip `key`, on the active workspace, to
    /// `next` and its windows along with it, without laying out.
    fn slide_strip_view(&mut self, key: &StripKey, next: f64) {
        // View translation does not configure a new client size. Restrict it
        // to real active-workspace strip actors and preserve their restores.
        // Move them as a relayout would, in its own rounding: otherwise their
        // place in the strip flips by a pixel and restarts their easing.
        // A window a client drag holds, and its dialogs, stay at the pointer.
        let lifted = self.toplevel_strip_dragged();
        let actors: Vec<(u64, i32)> = self
            .windows
            .iter()
            .filter(|(id, window)| {
                (window.layout == WindowLayout::Strip
                    || (self.scroll_dialogs.contains(id) && !self.floats_over_strip(**id)))
                    && lifted != Some(self.strip_anchor(**id))
                    && self
                        .model
                        .window(**id)
                        .is_some_and(|entry| key.workspace.is_none_or(|w| entry.workspace == w))
            })
            .map(|(id, _)| (*id, self.strip_column_layout_offset(*id)))
            .collect();
        self.note_strip_slide(key, next);
        self.strip_view_mut(key.clone()).offset = next;
        for (id, before) in actors {
            let shift = self.strip_column_layout_offset(id).saturating_sub(before);
            if let Some(window) = self.windows.get_mut(&id) {
                window.geometry.loc.x = window.geometry.loc.x.saturating_sub(shift);
            }
        }
    }

    /// Whether a drift key is held with somewhere left to slide, or time
    /// left before it does: nothing else has the view, focus stays where
    /// the drift began, and motion is allowed.
    fn strip_drifting(&self) -> bool {
        self.strip_drift.is_some_and(|drift| {
            let offset = self.strip_offset();
            self.animations_enabled
                && self.strip_drift_speed > 0
                && self.mode == SessionMode::Scroll
                && !self.overview_open
                && !self.session_locked
                && self.grab.is_none()
                && self.client_dnd_edge.is_none()
                && self.strip_touch.is_none()
                && self.strip_gesture.is_none()
                && self.model.active_workspace() == drift.workspace
                && self.strip_target() == drift.focus
                && if drift.step < 0.0 {
                    offset > 0.0
                } else {
                    offset < self.strip_edge_max(&self.active_strip_key(), drift.work)
                }
        })
    }

    /// Slide the view on under a held drift key (PaperWM's `drift-speed`),
    /// from when its step would have ended at that speed. `dt` is the real
    /// frame interval, as for [`Self::step_strip_pointer_edge`]. Returns
    /// whether the drift needs another frame.
    fn step_strip_drift(&mut self, dt: f64) -> bool {
        if !self.strip_drifting() {
            self.strip_drift = None;
            return false;
        }
        let speed = f64::from(self.strip_drift_speed) * 1000.0;
        let Some(drift) = self.strip_drift.as_mut() else {
            return false;
        };
        if drift.first_frame {
            // The previous renderer timestamp may precede the press by minutes.
            drift.first_frame = false;
            return true;
        }
        if !dt.is_finite() || dt <= 0.0 {
            return true;
        }
        let dt = dt.min(0.05);
        drift.held += dt;
        let moving_dt = (drift.held - drift.step.abs() / speed).clamp(0.0, dt);
        if moving_dt == 0.0 {
            return true;
        }
        let drift = *drift;
        let old = self.strip_offset();
        let key = self.strip_key(drift.workspace);
        let next = (old + drift.step.signum() * speed * moving_dt)
            .clamp(0.0, self.strip_edge_max(&key, drift.work));
        self.slide_strip_view(&key, next);
        // The step's animation may still run: it lands on the moving view
        // instead of jumping to it or starting over.
        let view = self.strip_view_mut(self.active_strip_key());
        if let Some((track, _)) = view.anim.as_mut() {
            let to = track.to();
            track.shift_to(if to == old { next } else { to + next - old });
        }
        view.shown = if view.shown == old {
            next
        } else {
            view.shown + next - old
        };
        self.strip_drifting()
    }

    /// A key event: letting go of the drift key, or of a modifier of its
    /// chord, ends the drift. Every route a key takes comes by here.
    fn note_drift_key(&mut self, keycode: u32, pressed: bool) {
        if !pressed
            && self
                .strip_drift
                .is_some_and(|drift| drift.keycode == keycode || is_modifier(keycode))
        {
            self.strip_drift = None;
        }
    }

    /// Advance the drawn strip view `dt` seconds toward the target with
    /// the view-movement animation: niri's default spring (critically
    /// damped, stiffness 800, epsilon 0.0001) unless set otherwise. A
    /// target that moved mid-flight restarts it from the drawn position,
    /// a spring with its current velocity, as niri does. Called once per
    /// frame by the runtime; returns whether the view is still moving
    /// (frames keep coming only while it does).
    pub fn step_strip_view(&mut self, dt: f64) -> bool {
        self.step_strip_view_with_pointer_dt(dt, dt)
    }

    /// Animations use adjusted animation time; direct pointer manipulation
    /// uses the actual frame interval, independent of the user's slow-animation aid.
    pub fn step_strip_view_with_pointer_dt(&mut self, dt: f64, pointer_dt: f64) -> bool {
        let settings = self.animation_settings;
        let edge_demand = self.step_strip_pointer_edge(pointer_dt);
        let direct_demand = self.step_strip_drift(pointer_dt) || edge_demand;
        if matches!(self.grab, Some(PointerGrab::StripResize { .. })) {
            self.snap_strip_columns();
        }
        let columns = self.strip_column_targets();
        self.column_animations
            .retain(|id, _| columns.iter().any(|(other, _)| id == other));
        for (id, rect) in columns {
            let animation = self
                .column_animations
                .entry(id)
                .or_insert_with(|| crate::animation::ColumnSpring::new(rect, rect));
            animation.set_settings(&settings);
            animation.retarget(rect);
        }
        self.aim_selection();
        let mut columns_moving = false;
        for animation in self.column_animations.values_mut() {
            columns_moving |= animation.step(dt, self.animations_enabled);
        }
        columns_moving |= self.step_selection(dt);
        if !self.animations_enabled {
            self.snap_all_strip_views();
            return direct_demand;
        }
        if self.mode != SessionMode::Scroll {
            self.snap_all_strip_views();
            return false;
        }
        let mut views_moving = false;
        for view in self.strip_views.values_mut() {
            views_moving |= view.step(&settings, dt);
        }
        views_moving || columns_moving || direct_demand
    }

    /// Move the strip view directly by `amount` pixels (positive toward
    /// later columns), without a spring and keeping focus: the offset
    /// clamps to the strip overflow. Only in scroll mode; false
    /// otherwise.
    pub fn scroll_strip_view(&mut self, state: &mut State, amount: f64) -> bool {
        if self.mode != SessionMode::Scroll {
            return false;
        }
        let max = self.strip_max_offset(state);
        let current = self.strip_offset();
        let next = (current + amount).clamp(0.0, max);
        if next == current {
            return true;
        }
        self.set_strip_offset(next);
        self.snap_strip_view();
        self.relayout_strip(state);
        true
    }

    /// A three-finger horizontal swipe began in scroll mode (niri's
    /// `view_offset_gesture_begin`, #1648): the view is held where it is
    /// drawn and follows the fingers from there. False, leaving the swipe
    /// unused, outside scroll mode, in the overview, under a pointer grab
    /// or with no column on the active workspace. The gesture keeps
    /// `tuning` until it ends. It is on the strip under the pointer.
    pub fn strip_swipe_begin(
        &mut self,
        state: &mut State,
        time: u32,
        tuning: crate::strip_swipe::SwipeTuning,
    ) -> bool {
        let under = self.output_name_at(self.pointer_pos());
        self.strip_swipe_begin_on(state, under, time, tuning)
    }

    /// [`Self::strip_swipe_begin`] for a finger dragging from the top bar:
    /// on the strip under the finger, whose output its touch-down focused.
    pub fn strip_touch_swipe_begin(
        &mut self,
        state: &mut State,
        time: u32,
        tuning: crate::strip_swipe::SwipeTuning,
    ) -> bool {
        let focused = self.focused_output().to_owned();
        self.strip_swipe_begin_on(state, Some(focused), time, tuning)
    }

    /// [`Self::strip_swipe_begin`] on the strip of `output`.
    fn strip_swipe_begin_on(
        &mut self,
        state: &mut State,
        output: Option<String>,
        time: u32,
        tuning: crate::strip_swipe::SwipeTuning,
    ) -> bool {
        // A finger that held the view lets go of it.
        self.strip_touch = None;
        let eligible = self.mode == SessionMode::Scroll && !self.overview_open;
        let Some(output) = output.filter(|_| eligible && self.grab.is_none()) else {
            return self.begin_strip_swipe(state, time, tuning);
        };
        let key = self.key_for(&output, self.model.active_workspace());
        if self.strip_columns_on(&key).is_empty() {
            // Nothing to hold there: refused, with nothing changed.
            self.strip_drift = None;
            self.strip_gesture = None;
            return false;
        }
        // A strip navigation ends first, as for a press: it focuses its
        // selection, which may be on another output.
        self.commit_strip_preview(state);
        self.focus_output_named(state, output);
        self.begin_strip_swipe(state, time, tuning)
    }

    /// [`Self::strip_swipe_begin`] on the active strip, which is that of the
    /// window a finger holds in `strip_touch`.
    fn begin_strip_swipe(
        &mut self,
        state: &mut State,
        time: u32,
        tuning: crate::strip_swipe::SwipeTuning,
    ) -> bool {
        // So does a held drift key.
        self.strip_drift = None;
        self.strip_gesture = None;
        if self.mode != SessionMode::Scroll
            || self.overview_open
            || self.grab.is_some()
            || self.strip_active_columns().is_empty()
        {
            return false;
        }
        self.commit_strip_preview(state);
        let max = self.strip_max_offset(state);
        let held = self.strip_view().clamp(0.0, max);
        self.strip_gesture_output = self.active_strip_output().to_owned();
        self.strip_gesture = Some(crate::strip_swipe::StripGesture::new(
            held,
            self.strip_view_size(state).w,
            time,
            tuning,
        ));
        self.scroll_strip_view(state, held - self.strip_offset());
        true
    }

    /// The top bar's position indicator used as a scrollbar: `Drag` moves
    /// the view with the pointer and the others hold, settle or give back
    /// what a drag moved. False outside scroll mode, in the overview, under
    /// a pointer grab and with no column on the active workspace.
    pub fn strip_scroll(
        &mut self,
        state: &mut State,
        scroll: tuna_shell_control::features::strip_scroll::StripScroll,
    ) -> bool {
        use tuna_shell_control::features::strip_scroll::StripScroll as S;
        if self.mode != SessionMode::Scroll
            || self.overview_open
            || self.grab.is_some()
            || self.strip_active_columns().is_empty()
        {
            self.strip_scrollbar_held = None;
            return false;
        }
        match scroll {
            S::Grab => self.grab_strip_view(state),
            S::Drag { start } => {
                if self.strip_scrollbar_held.is_some() {
                    self.drag_strip_view(state, start);
                }
            }
            S::Release => {
                if self.strip_scrollbar_held.take().is_some() {
                    let current = self.strip_view();
                    self.settle_strip_view(state, current, current, 0.0);
                }
            }
            S::Cancel => {
                if let Some(held) = self.strip_scrollbar_held.take() {
                    let current = self.strip_view();
                    self.set_strip_offset(held);
                    self.relayout_strip(state);
                    self.spring_strip_view(current, 0.0);
                }
            }
            S::Jump { start } => {
                self.grab_strip_view(state);
                self.drag_strip_view(state, start);
                self.strip_scrollbar_held = None;
                let current = self.strip_view();
                let columns = self.strip_active_columns().len() as i32;
                match start {
                    0 => {
                        self.focus_strip_column(state, -columns);
                        self.spring_strip_view(current, 0.0);
                    }
                    tuna_shell_control::STRIP_VIEW_SCALE => {
                        self.focus_strip_column(state, columns);
                        self.spring_strip_view(current, 0.0);
                    }
                    _ => self.settle_strip_view(state, current, current, 0.0),
                }
            }
        }
        true
    }

    fn grab_strip_view(&mut self, state: &mut State) {
        self.strip_drift = None;
        self.strip_gesture = None;
        self.commit_strip_preview(state);
        let max = self.strip_max_offset(state);
        let held = self.strip_view().clamp(0.0, max);
        self.strip_scrollbar_held = Some(held);
        self.scroll_strip_view(state, held - self.strip_offset());
    }

    /// Put the view's left edge at `start` thousandths of the strip.
    fn drag_strip_view(&mut self, state: &mut State, start: u32) {
        let columns = self.strip_active_columns();
        let view_w = self
            .strip_work_area_on(state, &self.active_strip_key().output)
            .size
            .w;
        let total = f64::from(self.strip_total(&columns, view_w) + 2 * self.strip_layout_gap());
        let offset = f64::from(start) / f64::from(tuna_shell_control::STRIP_VIEW_SCALE)
            * total.max(f64::from(view_w));
        let offset = offset.clamp(0.0, self.strip_max_offset(state));
        self.scroll_strip_view(state, offset - self.strip_offset());
    }

    /// Whether a three-finger swipe holds the strip view.
    pub fn strip_swiping(&self) -> bool {
        self.strip_gesture.is_some()
    }

    /// Let go of a swipe whose strip is no longer the active one: it must
    /// not move another output's view.
    fn drop_stray_strip_swipe(&mut self) {
        if self.strip_gesture_output != self.active_strip_output() {
            self.strip_gesture = None;
        }
    }

    /// The fingers of a strip swipe moved `delta` touchpad units
    /// (positive moves the view toward later columns, natural scrolling
    /// applied): the view follows directly, 1200 units per work-area
    /// width at the default sensitivity.
    pub fn strip_swipe_update(&mut self, state: &mut State, delta: f64, time: u32) {
        self.drop_stray_strip_swipe();
        let max = self.strip_max_offset(state);
        let Some(gesture) = self.strip_gesture.as_mut() else {
            return;
        };
        let offset = gesture.update(delta, time, max);
        self.note_strip_slide(&self.active_strip_key(), offset);
        self.scroll_strip_view(state, offset - self.strip_offset());
    }

    /// The fingers lifted (niri's `view_offset_gesture_end`): the view
    /// carries on with the fingers' momentum, settles on the column edge
    /// nearest where it would come to rest and focuses the furthest
    /// column wholly shown there in the swipe's direction. The view
    /// springs there from its drawn position with the fingers' velocity.
    pub fn strip_swipe_end(&mut self, state: &mut State, time: u32) {
        self.drop_stray_strip_swipe();
        let Some(mut gesture) = self.strip_gesture.take() else {
            return;
        };
        if self.mode != SessionMode::Scroll {
            return;
        }
        let max = self.strip_max_offset(state);
        let (current, projected, velocity) = gesture.release(time, max);
        self.settle_strip_view(state, current, projected, velocity);
    }

    /// Put the view on the column edge nearest `projected`, focus a column
    /// shown there, and spring the drawn view there from `current` with
    /// `velocity`.
    fn settle_strip_view(
        &mut self,
        state: &mut State,
        current: f64,
        projected: f64,
        velocity: f64,
    ) {
        let work_w = self
            .strip_work_area_on(state, &self.active_strip_key().output)
            .size
            .w;
        let max = self.strip_max_offset(state);
        let columns = self.strip_active_columns();
        let mut start = 0;
        let spans: Vec<(f64, f64)> = columns
            .iter()
            .map(|(_, members)| {
                let width = self.strip_column_pixels(members, work_w);
                let span = (f64::from(start), f64::from(width));
                start += width + self.strip_layout_gap();
                span
            })
            .collect();
        let Some((target, index)) = crate::strip_swipe::snap(
            &spans,
            f64::from(self.strip_layout_gap()),
            f64::from(work_w),
            max,
            current,
            projected,
            self.center_focused_column,
        ) else {
            return;
        };
        let members = &columns[index].1;
        let focus = self
            .focus_history
            .iter()
            .copied()
            .find(|id| members.contains(id))
            .unwrap_or(members[0]);
        if self.model.focused() != Some(focus) {
            self.apply_focus(state, Some(focus));
        }
        self.set_strip_offset(target);
        // A column wider than the view still shows its focused part.
        self.follow_focus(state);
        self.relayout_strip(state);
        self.spring_strip_view(current, velocity);
    }

    /// Draw the view from `current` to its target on the view-movement
    /// spring, or at once with animations off.
    fn spring_strip_view(&mut self, current: f64, velocity: f64) {
        let view = self.strip_view_mut(self.active_strip_key());
        view.shown = current;
        view.anim = None;
        if !self.animations_enabled || self.strip_view() == self.strip_offset() {
            self.snap_strip_view();
        } else {
            self.strip_view_mut(self.active_strip_key()).anim = Some((
                crate::animation_settings::Track::new(
                    self.animation_settings.view_movement,
                    current,
                    self.strip_offset(),
                    velocity,
                ),
                0.0,
            ));
        }
    }

    /// niri 26.04's default wheel binds in scroll mode
    /// (`resources/default-config.kdl`): Super+wheel down/up focuses the
    /// workspace below/above (`cooldown-ms=150`), Super+wheel right/left
    /// and Super+Shift+wheel down/up focus the column to the right/left.
    /// With Ctrl each moves the focused column there instead.
    /// Only a mouse wheel binds (niri's `WheelScroll*`, in value120 per
    /// detent; a high-resolution wheel fires once per whole detent), so
    /// touchpad and continuous scrolling always reach the client. True
    /// when consumed.
    fn strip_wheel_bind(
        &mut self,
        state: &mut State,
        horizontal: f64,
        vertical: f64,
        source: ScrollSource,
        time: u32,
    ) -> bool {
        use tuna_shell_control::scroll_chords::{
            scroll_wheel_action, ScrollWheelAction as W, WheelAxis,
        };
        use tuna_shell_control::{MOD_CTRL, MOD_SHIFT};
        if self.mode != SessionMode::Scroll
            || !self.modifiers.super_held()
            || source != ScrollSource::Wheel
            || self.overview_open
        {
            self.strip_wheel = (0.0, 0.0);
            return false;
        }
        let detents = |acc: &mut f64, amount: f64| {
            *acc += amount;
            let whole = (*acc / 120.0).trunc();
            *acc -= whole * 120.0;
            whole as i32
        };
        let right = detents(&mut self.strip_wheel.0, horizontal);
        let down = detents(&mut self.strip_wheel.1, vertical);
        let shift = self.modifiers.shift_held();
        let ctrl = self.modifiers.ctrl_held();
        let mods = if shift { MOD_SHIFT } else { 0 } | if ctrl { MOD_CTRL } else { 0 };
        for (axis, step) in [(WheelAxis::Vertical, down), (WheelAxis::Horizontal, right)] {
            // One wheel click is one column. A backend that reports a
            // Shift+wheel click on both axes (the nested X11 one does) must
            // not move two, so the vertical detent wins and the horizontal
            // one stands in only when the vertical is absent (a toolkit or
            // device that turns Shift+wheel into horizontal scrolling).
            if step == 0 || (shift && axis == WheelAxis::Horizontal && down != 0) {
                continue;
            }
            let Some(action) = scroll_wheel_action(mods, axis) else {
                continue;
            };
            match action {
                W::FocusWorkspace | W::MoveColumnToWorkspace => {
                    let cooling = self
                        .strip_wheel_workspace_at
                        .is_some_and(|at| time.wrapping_sub(at) < Self::STRIP_WHEEL_COOLDOWN_MS);
                    if cooling {
                        continue;
                    }
                    self.strip_wheel_workspace_at = Some(time);
                    self.commit_strip_preview(state);
                    if action == W::MoveColumnToWorkspace {
                        self.move_column_by_workspaces(state, step.signum());
                    } else {
                        self.switch_relative_key(state, step.signum());
                    }
                }
                W::MoveColumn => {
                    self.commit_strip_preview(state);
                    self.move_focused_in_strip(state, step);
                }
                W::FocusColumn => {
                    self.cancel_strip_pointer(state);
                    self.focus_neighbor_in_strip(state, step);
                }
            }
        }
        true
    }

    /// Super+F (niri `maximize-column`): the focused column takes the
    /// work area's full width, gaps kept, or goes back to the width it
    /// had. False with no focused strip column.
    fn toggle_full_width(&mut self, state: &mut State) -> bool {
        self.cancel_strip_pointer(state);
        let Some((focused, ..)) = self.strip_focus_columns() else {
            return false;
        };
        let full = !self.strip_column_width(focused).full;
        self.maximize_requested.remove(&focused);
        self.set_strip_column_full_width(state, focused, full)
    }

    fn set_strip_column_full_width(&mut self, state: &mut State, id: u64, full: bool) -> bool {
        let Some(column) = self.windows.get(&id).map(|window| window.strip_column) else {
            return false;
        };
        let mut width = self.strip_column_width(id);
        let opened = !self.opening.contains_key(&id);
        for (other, opening) in &mut self.opening {
            if self.windows.get(other).map(|window| window.strip_column) != Some(column) {
                continue;
            }
            opening.asked_full = full;
            if *other == id {
                opening.asked_itself = Some(full);
                if width.full != full && opening.full_before.is_none() {
                    opening.full_before = Some((column, width.full));
                }
            } else if opened {
                opening.asked_itself = opening.asked_itself.filter(|asked| *asked == full);
            }
        }
        if opened {
            self.forget_full_before(column);
        }
        if width.full == full {
            return false;
        }
        width.full = full;
        self.strip_widths.insert(column, width);
        self.follow_strip_column(state, id);
        self.relayout_strip(state);
        true
    }

    /// Super+C (niri `center-column`): scroll so the focused column sits
    /// in the middle of the work area, as far as the strip's ends allow
    /// (niri may show empty space past them). False with no focused
    /// strip column.
    fn center_focused_column(&mut self, state: &mut State) -> bool {
        self.cancel_strip_pointer(state);
        let Some((_, _, columns, index, _)) = self.strip_focus_columns() else {
            return false;
        };
        let work_w = self.strip_work_area_of(state, columns[index].1[0]).size.w;
        let start: i32 = columns[..index]
            .iter()
            .map(|(_, members)| self.strip_column_pixels(members, work_w) + self.strip_layout_gap())
            .sum();
        let width = self.strip_column_pixels(&columns[index].1, work_w);
        // Column `start` is drawn at gap + start - offset.
        let centered = self.center_strip_offset(start, width, work_w);
        self.set_strip_offset(centered.clamp(0.0, self.strip_max_offset(state)));
        self.relayout_strip(state);
        true
    }

    /// Step the focused column through the width presets (positive
    /// cycles forward, negative backward, wrapping). Only strip
    /// columns participate; other layouts and gnome mode are
    /// untouched. False with no focused strip column.
    fn cycle_preset(&mut self, state: &mut State, direction: i32) -> bool {
        self.cancel_strip_pointer(state);
        let Some(focused) = self.strip_focused() else {
            return false;
        };
        let focused = self.strip_anchor(focused);
        if self.mode != SessionMode::Scroll
            || self.window_layout(focused) != Some(WindowLayout::Strip)
        {
            return false;
        }
        let Some(column) = self.windows.get(&focused).map(|w| w.strip_column) else {
            return false;
        };
        let current = self.strip_column_width(focused);
        let next = if current.fixed.is_some() || current.full {
            let work_w = self.strip_work_area_of(state, focused).size.w;
            let members = self
                .strip_active_columns()
                .into_iter()
                .find(|(id, _)| *id == column)
                .map(|(_, members)| members)
                .unwrap_or_else(|| vec![focused]);
            let width = self.strip_column_pixels(&members, work_w);
            let presets: Vec<i32> = self
                .strip_presets
                .iter()
                .map(|proportion| Self::strip_width(work_w, self.strip_layout_gap(), *proportion))
                .collect();
            if presets.is_empty() {
                return false;
            }
            if direction >= 0 {
                presets
                    .iter()
                    .enumerate()
                    .filter(|(_, preset)| **preset > width)
                    .min_by_key(|(_, preset)| *preset)
                    .map(|(slot, _)| slot)
                    .unwrap_or(0)
            } else {
                presets
                    .iter()
                    .enumerate()
                    .filter(|(_, preset)| **preset < width)
                    .max_by_key(|(_, preset)| *preset)
                    .map(|(slot, _)| slot)
                    .unwrap_or(presets.len() - 1)
            }
        } else {
            let count = self.strip_presets.len() as i32;
            if count == 0 {
                return false;
            }
            let slot = current
                .preset
                .or_else(|| {
                    self.strip_presets
                        .iter()
                        .enumerate()
                        .min_by(|(_, a), (_, b)| {
                            (*a - current.proportion)
                                .abs()
                                .total_cmp(&(*b - current.proportion).abs())
                        })
                        .map(|(index, _)| index)
                })
                .unwrap_or(0) as i32;
            (slot + direction).rem_euclid(count) as usize
        };
        self.strip_widths.insert(
            column,
            ColumnWidth {
                preset: Some(next),
                fixed: None,
                full: false,
                awaits_client: false,
                ..current
            },
        );
        self.follow_focus(state);
        self.relayout_strip(state);
        true
    }

    /// The focused strip window with its workspace, that workspace's
    /// columns and its own column and tile index, when strip column
    /// commands may act on it.
    #[allow(clippy::type_complexity)]
    fn strip_focus_columns(&self) -> Option<(u64, u32, Vec<(u64, Vec<u64>)>, usize, usize)> {
        if self.mode != SessionMode::Scroll {
            return None;
        }
        let focused = self.strip_anchor(self.strip_target()?);
        if self.window_layout(focused) != Some(WindowLayout::Strip) {
            return None;
        }
        let workspace = self.model.window(focused)?.workspace;
        if workspace != self.model.active_workspace() {
            return None;
        }
        let columns = self.strip_columns_on(&self.strip_key(workspace));
        let (column, tile) = Self::strip_locate(&columns, focused)?;
        Some((focused, workspace, columns, column, tile))
    }

    /// Rewrite `workspace`'s strip as `columns` (id, members top to
    /// bottom): window membership plus the stacking slots that order the
    /// columns. The windows must be exactly the strip's current ones.
    fn write_strip_columns(&mut self, key: &StripKey, columns: Vec<(u64, Vec<u64>)>) -> bool {
        let members: HashSet<u64> = self
            .strip_columns_on(key)
            .into_iter()
            .flat_map(|(_, members)| members)
            .collect();
        let positions: Vec<usize> = self
            .stacking
            .iter()
            .enumerate()
            .filter(|(_, id)| members.contains(id))
            .map(|(index, _)| index)
            .collect();
        let flat: Vec<u64> = columns
            .iter()
            .flat_map(|(_, members)| members.iter().copied())
            .collect();
        let mut current: Vec<u64> = positions
            .iter()
            .map(|index| self.stacking[*index])
            .collect();
        let mut next = flat.clone();
        current.sort_unstable();
        next.sort_unstable();
        if current != next {
            return false;
        }
        for (index, id) in positions.into_iter().zip(flat) {
            self.stacking[index] = id;
        }
        for (column, members) in &columns {
            // A window that joins a column takes its home (ADR 0019).
            let home = members
                .iter()
                .filter_map(|id| self.windows.get(id))
                .filter(|window| window.strip_column == *column)
                .find_map(|window| window.preferred_output.clone());
            for id in members {
                if let Some(window) = self.windows.get_mut(id) {
                    if window.strip_column != *column && home.is_some() {
                        window.preferred_output.clone_from(&home);
                    }
                    window.strip_column = *column;
                    window.strip_output.clone_from(&key.output);
                }
            }
        }
        self.retain_strip_widths();
        true
    }

    /// Drop width and tab choices of columns no window belongs to any more.
    fn retain_strip_widths(&mut self) {
        let live: HashSet<u64> = self.windows.values().map(|w| w.strip_column).collect();
        self.strip_widths.retain(|column, _| live.contains(column));
        self.strip_tabbed.retain(|column| live.contains(column));
    }

    /// A new column for a window leaving column `source`, keeping that
    /// column's width (niri `RemovedTile::width`).
    fn split_strip_column(&mut self, source: u64) -> u64 {
        let column = self.alloc_strip_column();
        if let Some(width) = self.strip_widths.get(&source).copied() {
            self.strip_widths.insert(column, width);
        }
        column
    }

    /// Commit a column rewrite and settle the view on the focused column.
    fn finish_strip_change(
        &mut self,
        state: &mut State,
        workspace: u32,
        columns: Vec<(u64, Vec<u64>)>,
    ) -> bool {
        let key = self.strip_key(workspace);
        if !self.write_strip_columns(&key, columns) {
            return false;
        }
        self.follow_focus(state);
        self.relayout_strip(state);
        true
    }

    fn set_strip_height(&mut self, id: u64, height: TileHeight) {
        if let Some(window) = self.windows.get_mut(&id) {
            window.strip_height = height;
        }
    }

    /// niri `consume-or-expel-window-left/right`: a window alone in its
    /// column joins the bottom of the neighboring column on that side; a
    /// window sharing its column leaves it for a new column on that side,
    /// keeping the column's width. The window keeps focus. Nothing
    /// happens at the strip's end.
    fn consume_or_expel(&mut self, state: &mut State, right: bool) -> bool {
        self.cancel_strip_pointer(state);
        let Some((focused, workspace, mut columns, column, tile)) = self.strip_focus_columns()
        else {
            return false;
        };
        if columns[column].1.len() == 1 {
            let target = if right {
                column + 1
            } else {
                match column.checked_sub(1) {
                    Some(target) => target,
                    None => return true,
                }
            };
            if target >= columns.len() {
                return true;
            }
            columns.remove(column);
            let target = if target > column { target - 1 } else { target };
            columns[target].1.push(focused);
            self.set_strip_height(focused, TileHeight::AUTO);
        } else {
            let source = columns[column].0;
            columns[column].1.remove(tile);
            let new = self.split_strip_column(source);
            columns.insert(
                if right { column + 1 } else { column },
                (new, vec![focused]),
            );
        }
        self.finish_strip_change(state, workspace, columns)
    }

    /// PaperWM take mode. With nothing taken, or with `add`, the focused
    /// strip window is picked up; otherwise the taken windows drop.
    fn take_or_drop(&mut self, state: &mut State, add: bool) -> bool {
        self.cancel_strip_pointer(state);
        let Some((focused, workspace, mut columns, column, _)) = self.strip_focus_columns() else {
            return false;
        };
        if self.taken.is_empty() || add {
            if !self.taken.contains(&focused) {
                self.taken.push(focused);
            }
            eprintln!("tuna-compositor: take-mode taken {}", self.taken.len());
            return true;
        }
        let taken: Vec<u64> = std::mem::take(&mut self.taken)
            .into_iter()
            .filter(|id| Self::strip_locate(&columns, *id).is_some())
            .collect();
        eprintln!("tuna-compositor: take-mode dropped {}", taken.len());
        if taken.is_empty() {
            return true;
        }
        // Take each window out of its column, keeping that column's width
        // for the column it becomes.
        let mut moved = Vec::new();
        let before: Vec<u64> = columns[..column].iter().map(|c| c.0).collect();
        for id in &taken {
            let Some((c, t)) = Self::strip_locate(&columns, *id) else {
                continue;
            };
            moved.push((columns[c].0, *id));
            columns[c].1.remove(t);
            if columns[c].1.is_empty() {
                columns.remove(c);
            }
        }
        // Right of the focused column when it survives, else where it was.
        let index = match Self::strip_locate(&columns, focused) {
            Some((c, _)) => c + 1,
            None => columns.iter().filter(|c| before.contains(&c.0)).count(),
        };
        let mut block = Vec::new();
        for (source, id) in moved {
            let new = self.split_strip_column(source);
            self.set_strip_height(id, TileHeight::AUTO);
            block.push((new, vec![id]));
        }
        columns.splice(index..index, block);
        self.finish_strip_change(state, workspace, columns)
    }

    /// niri `consume-window-into-column`: the top window of the next
    /// column joins the bottom of the focused one.
    fn consume_into_column(&mut self, state: &mut State) -> bool {
        self.cancel_strip_pointer(state);
        let Some((_, workspace, mut columns, column, _)) = self.strip_focus_columns() else {
            return false;
        };
        if column + 1 >= columns.len() {
            return true;
        }
        let moved = columns[column + 1].1.remove(0);
        if columns[column + 1].1.is_empty() {
            columns.remove(column + 1);
        }
        columns[column].1.push(moved);
        self.set_strip_height(moved, TileHeight::AUTO);
        self.finish_strip_change(state, workspace, columns)
    }

    /// niri `expel-window-from-column`: the focused column's bottom window
    /// becomes a new column to its right with the same width. Focus stays
    /// in the source column, on its new bottom window if the expelled one
    /// had it.
    fn expel_from_column(&mut self, state: &mut State) -> bool {
        self.cancel_strip_pointer(state);
        let Some((focused, workspace, mut columns, column, _)) = self.strip_focus_columns() else {
            return false;
        };
        if columns[column].1.len() == 1 {
            return true;
        }
        let source = columns[column].0;
        let Some(moved) = columns[column].1.pop() else {
            return false;
        };
        let refocus = columns[column]
            .1
            .last()
            .copied()
            .filter(|_| moved == focused && self.model.focused() == Some(focused));
        let new = self.split_strip_column(source);
        columns.insert(column + 1, (new, vec![moved]));
        if !self.finish_strip_change(state, workspace, columns) {
            return false;
        }
        if refocus.is_some() {
            self.apply_focus(state, refocus);
        }
        true
    }

    /// niri `focus-window-up/down`: select the window above or below in the
    /// focused column; nothing past either end.
    fn focus_in_column(&mut self, state: &mut State, delta: i32) -> bool {
        let Some((_, _, columns, column, tile)) = self.strip_focus_columns() else {
            return false;
        };
        let members = &columns[column].1;
        let Some(next) = tile
            .checked_add_signed(delta as isize)
            .filter(|next| *next < members.len())
        else {
            return true;
        };
        let target = members[next];
        self.preview_strip_focus(state, target);
        true
    }

    /// niri `move-window-up/down`: swap the focused window with its
    /// neighbor inside the column; nothing past either end.
    fn move_in_column(&mut self, state: &mut State, delta: i32) -> bool {
        self.cancel_strip_pointer(state);
        let Some((_, workspace, mut columns, column, tile)) = self.strip_focus_columns() else {
            return false;
        };
        let Some(next) = tile
            .checked_add_signed(delta as isize)
            .filter(|next| *next < columns[column].1.len())
        else {
            return true;
        };
        columns[column].1.swap(tile, next);
        self.finish_strip_change(state, workspace, columns)
    }

    /// Move the strip selection one column left/right (negative/positive
    /// delta), clamped at the ends, to the window of that column focused
    /// last (niri's per-column active window). Focus never reorders the
    /// strip: column order is independent of focus. False with no windows.
    fn focus_neighbor_in_strip(&mut self, state: &mut State, delta: i32) -> bool {
        let columns = self.strip_active_columns();
        if columns.is_empty() {
            return false;
        }
        let focused = self.strip_target();
        // From the floating layer a step leads back to the strip.
        if delta.abs() == 1 && self.select_strip_home(state) {
            return true;
        }
        let anchor = focused.and_then(|id| self.strip_home(id));
        let pos = anchor
            .and_then(|anchor| Self::strip_locate(&columns, anchor))
            .map_or(0, |(column, _)| column) as i32;
        let next = pos.saturating_add(delta).clamp(0, columns.len() as i32 - 1) as usize;
        // At the strip's end a dialog keeps the focus.
        let floating = focused.is_some_and(|id| self.floats_over_strip(id));
        if next as i32 == pos && focused != anchor && !floating {
            return true;
        }
        self.select_strip_column(state, &columns[next].1);
        true
    }

    /// With the selection in the floating layer, select the strip window
    /// focused last. False when it is in the strip, or that is empty.
    fn select_strip_home(&mut self, state: &mut State) -> bool {
        let home = self
            .strip_target()
            .filter(|id| self.floats_over_strip(*id))
            .and_then(|id| self.strip_home(id));
        if let Some(home) = home {
            self.preview_strip_focus(state, home);
        }
        home.is_some()
    }

    /// Select, of a column's `members`, the window focused last. `members`
    /// must not be empty.
    fn select_strip_column(&mut self, state: &mut State, members: &[u64]) {
        let target = self
            .strip_recent()
            .find(|id| members.contains(id))
            .unwrap_or(members[0]);
        self.preview_strip_focus(state, target);
    }

    /// The selected window's column among `columns`, itself or through a
    /// dialog.
    fn strip_selected_column(&self, columns: &[(u64, Vec<u64>)]) -> Option<usize> {
        let anchor = self.strip_anchor(self.strip_target()?);
        Self::strip_locate(columns, anchor).map(|(column, _)| column)
    }

    /// niri `focus-column-left-or-last` / `focus-column-right-or-first`:
    /// [`Self::focus_neighbor_in_strip`], wrapping at the strip's ends.
    fn focus_column_looping(&mut self, state: &mut State, step: i32) {
        if self.select_strip_home(state) {
            return;
        }
        let columns = self.strip_active_columns();
        if columns.len() < 2 {
            return;
        }
        let pos = self.strip_selected_column(&columns).unwrap_or(0) as i32;
        let next = (pos + step).rem_euclid(columns.len() as i32) as usize;
        self.select_strip_column(state, &columns[next].1);
    }

    /// PaperWM `switch-second` to `switch-eleventh`: select the column at
    /// `index`; nothing when there is none, or it is selected already.
    fn focus_nth_column(&mut self, state: &mut State, index: usize) {
        let columns = self.strip_active_columns();
        let Some((_, members)) = columns.get(index) else {
            return;
        };
        if self.strip_selected_column(&columns) != Some(index) {
            self.select_strip_column(state, members);
        }
    }

    /// niri `focus-window-up-or-bottom` / `focus-window-down-or-top`:
    /// [`Self::focus_in_column`], wrapping at the column's ends.
    fn focus_window_looping(&mut self, state: &mut State, step: i32) {
        let Some((_, _, columns, column, tile)) = self.strip_focus_columns() else {
            return;
        };
        let members = &columns[column].1;
        if members.len() < 2 {
            return;
        }
        let next = (tile as i32 + step).rem_euclid(members.len() as i32) as usize;
        self.preview_strip_focus(state, members[next]);
    }

    /// niri `focus-window-or-workspace-up/down`: the window above or below
    /// in the column or, past its end or without a strip window focused,
    /// the workspace that way.
    fn focus_window_or_workspace(&mut self, state: &mut State, step: i32) {
        let inside = self
            .strip_focus_columns()
            .is_some_and(|(_, _, columns, column, tile)| {
                tile.checked_add_signed(step as isize)
                    .is_some_and(|next| next < columns[column].1.len())
            });
        if inside {
            self.focus_in_column(state, step);
        } else {
            self.commit_strip_preview(state);
            self.switch_relative_key(state, step);
        }
    }

    /// niri `swap-window-left/right`: the focused window and the active
    /// one of the neighbouring column take each other's place, focus
    /// staying on the moved window. The columns keep their widths, except
    /// that two windows alone in theirs trade places column and all.
    /// Nothing at the strip's end.
    fn swap_window(&mut self, state: &mut State, step: i32) -> bool {
        self.cancel_strip_pointer(state);
        let Some((focused, workspace, mut columns, column, tile)) = self.strip_focus_columns()
        else {
            return false;
        };
        let Some(other) = column
            .checked_add_signed(step as isize)
            .filter(|other| *other < columns.len())
        else {
            return true;
        };
        if columns[column].1.len() == 1 && columns[other].1.len() == 1 {
            return self.move_focused_in_strip(state, step);
        }
        let swapped = self.tab_active(&columns[other].1);
        let Some((_, slot)) = Self::strip_locate(&columns, swapped) else {
            return false;
        };
        columns[column].1[tile] = swapped;
        columns[other].1[slot] = focused;
        for id in [focused, swapped] {
            self.set_strip_height(id, TileHeight::AUTO);
        }
        self.finish_strip_change(state, workspace, columns)
    }

    /// The wheel over the top bar (#2010): focus the column `step` places
    /// to the right (negative: left) of the focused one, stopping at the
    /// strip's ends. No key is held whose release would commit a preview, so
    /// the focus moves at once. False outside scroll mode and in the
    /// overview.
    pub fn focus_strip_column(&mut self, state: &mut State, step: i32) -> bool {
        if self.mode != SessionMode::Scroll || self.overview_open {
            return false;
        }
        self.cancel_strip_pointer(state);
        self.focus_neighbor_in_strip(state, step);
        self.commit_strip_preview(state);
        true
    }

    /// Windows from the most recently selected or focused.
    fn strip_recent(&self) -> impl Iterator<Item = u64> + '_ {
        self.strip_preview
            .iter()
            .chain(&self.focus_history)
            .copied()
    }

    /// Select `id` and scroll to it, leaving focus where it is until
    /// [`Self::commit_strip_preview`] (PaperWM's navigation). An open
    /// switcher owns Super's release and Escape, so a wheel step under it
    /// focuses at once.
    fn preview_strip_focus(&mut self, state: &mut State, id: u64) {
        if self.switcher.is_open() {
            self.apply_focus(state, Some(id));
            return;
        }
        self.strip_preview.retain(|other| *other != id);
        self.strip_preview.insert(0, id);
        self.follow_focus(state);
        self.relayout_strip(state);
    }

    /// End a strip navigation on the window it selected, the view staying
    /// where the selection put it.
    fn commit_strip_preview(&mut self, state: &mut State) {
        let selected = self.strip_selected();
        if std::mem::take(&mut self.strip_preview).is_empty() {
            return;
        }
        if selected != self.model.focused() {
            self.apply_focus(state, selected);
        }
        // Tabs shown only in passing go back, also with focus unmoved.
        self.follow_focus(state);
        self.relayout_strip(state);
    }

    /// Drop the windows `keep` refuses from a strip navigation. Without
    /// its selected window it falls back to the one selected before, or
    /// the one it began on, and the view follows.
    fn retain_strip_preview(&mut self, state: &mut State, keep: impl Fn(&Self, u64) -> bool) {
        let mut kept = self.strip_preview.clone();
        kept.retain(|id| keep(self, *id));
        let moved = kept.first() != self.strip_preview.first();
        self.strip_preview = kept;
        if moved {
            self.follow_focus(state);
            self.relayout_strip(state);
        }
    }

    /// Whether `id` is on the active workspace, hidden or not.
    fn on_active_workspace(&self, id: u64) -> bool {
        self.on_all_workspaces(id)
            || self
                .model
                .window(id)
                .is_some_and(|entry| entry.workspace == self.model.active_workspace())
    }

    /// End a strip navigation on the window it began on, scrolling back
    /// to it. False when none is under way.
    fn cancel_strip_preview(&mut self, state: &mut State) -> bool {
        if self.strip_preview.is_empty() {
            return false;
        }
        self.strip_preview.clear();
        self.follow_focus(state);
        self.relayout_strip(state);
        true
    }

    /// Whether a press of `keycode` with Super alone held only moves the
    /// strip selection.
    fn is_strip_navigation(&self, state: &mut State, keycode: u32) -> bool {
        if self.held_mods() != tuna_shell_control::MOD_LOGO {
            return false;
        }
        match self.strip_action_for_keycode(state, keycode) {
            Some(StripAction::FocusWindow(_)) => self.strip_column_shared(),
            action => action.is_some_and(StripAction::navigates),
        }
    }

    /// A key while a strip navigation is under way: Escape cancels it,
    /// Super's release commits it, and any other chord commits it first,
    /// so that it acts on the selected window. True when the key was used
    /// up here.
    fn strip_preview_key(
        &mut self,
        state: &mut State,
        keycode: u32,
        pressed: bool,
        time: u32,
    ) -> bool {
        if pressed && keycode == ESCAPE_KEYCODE {
            self.cancel_strip_preview(state);
            self.discard_key_input(
                state,
                &ManagerInput::Key {
                    keycode,
                    pressed,
                    time,
                },
            );
            // Its release is the compositor's too.
            self.accelerators.hold(keycode, 0);
            return true;
        }
        if !pressed && !self.modifiers.super_held() {
            // The window that saw Super go down sees it come up.
            self.keyboard_key(state, keycode, pressed, time);
            self.commit_strip_preview(state);
            return true;
        }
        if pressed && !is_modifier(keycode) && !self.is_strip_navigation(state, keycode) {
            self.commit_strip_preview(state);
        }
        false
    }

    /// Move the focused column `delta` strip slots right (left when
    /// negative), clamped at the ends, following it with focus (niri
    /// `move-column-left/right`, `move-column-to-first/last`). The columns
    /// it passes keep their order. False with no movable window.
    fn move_focused_in_strip(&mut self, state: &mut State, delta: i32) -> bool {
        self.cancel_strip_pointer(state);
        let Some(focused) = self.strip_focused() else {
            return false;
        };
        let focused = self.strip_anchor(focused);
        let active = self.model.active_workspace();
        if self
            .model
            .window(focused)
            .is_none_or(|entry| entry.workspace != active)
        {
            return false;
        }
        let mut columns = self.strip_columns_on(&self.active_strip_key());
        let Some((column, _)) = Self::strip_locate(&columns, focused) else {
            return false;
        };
        let other = column
            .saturating_add_signed(delta as isize)
            .clamp(0, columns.len() - 1);
        if other == column {
            return true;
        }
        let moved = columns.remove(column);
        columns.insert(other, moved);
        self.finish_strip_change(state, active, columns)
    }

    /// Move the focused column, its windows and their dialogs together,
    /// to the workspace above/below (negative/positive delta) and follow
    /// it (niri `move-column-to-workspace-up/down`). It lands right of the
    /// column focused last there, itself or through a dialog. False with
    /// no column, or no workspace that way.
    fn move_column_by_workspaces(&mut self, state: &mut State, delta: i32) -> bool {
        // A floating window goes alone, as in GNOME mode.
        if self
            .strip_focused()
            .is_some_and(|id| self.strip_floated(id) == Some(true))
        {
            self.cancel_strip_pointer(state);
            return self.move_focused_relative(state, delta);
        }
        // Above the first is the first itself, where nothing moves.
        let target = self.model.active_workspace().saturating_add_signed(delta);
        self.move_column_to_workspace(state, target)
    }

    /// [`move_column_by_workspaces`](Self::move_column_by_workspaces) to
    /// the workspace `target`. False when it is the active one.
    fn move_column_to_workspace(&mut self, state: &mut State, target: u32) -> bool {
        self.cancel_strip_pointer(state);
        let current = self.model.active_workspace();
        if target == current {
            return false;
        }
        let Some(focused) = self.strip_focused() else {
            return false;
        };
        // A floating window goes alone.
        if self.strip_floated(focused) == Some(true) {
            return self.move_and_follow(state, focused, target);
        }
        // A strip shown on every workspace has no other to go to.
        if self.on_sticky_strip(focused) {
            return false;
        }
        let Some(column) = self.focused_column() else {
            return false;
        };
        if target > current && self.holds_all_of_last_workspace(&column.family) {
            return false;
        }
        for id in column.family.iter().copied() {
            // Refused only for a workspace past a fixed count, so for the
            // first window or for none.
            if !self.model.update(
                id,
                WindowUpdate {
                    workspace: Some(target),
                    ..Default::default()
                },
            ) {
                return false;
            }
            self.set_open_rule(id, OpenRule::Done);
        }
        self.arrive_with_column(state, column, target)
    }

    /// Whether `family` is all the active workspace holds and that is the
    /// last occupied one of dynamic workspaces: moved down, it would only
    /// leave an empty workspace for compaction to remove. The departed
    /// workspace's grace does not count, as it only delays the removal.
    fn holds_all_of_last_workspace(&mut self, family: &[u64]) -> bool {
        if self.model.fixed_workspace_count().is_some() {
            return false;
        }
        let current = self.model.active_workspace();
        let occupying = self.occupying_workspaces(std::time::Instant::now());
        !self
            .model
            .windows()
            .filter(|window| !window.on_all_workspaces && !family.contains(&window.id))
            .map(|window| window.workspace)
            .chain(occupying)
            .any(|workspace| workspace >= current)
    }

    /// Move the focused column, its windows and their dialogs together, to
    /// a new workspace right above/below (negative/positive `side`) the
    /// active one and follow it. False, with nothing changed, without a
    /// column, with a fixed workspace count, or when no other window
    /// belongs to the workspace: the new one would only replace it.
    fn move_column_to_new_workspace(&mut self, state: &mut State, side: i32) -> bool {
        if self.model.fixed_workspace_count().is_some() {
            return false;
        }
        let Some(column) = self.focused_column() else {
            return false;
        };
        if self.on_sticky_strip(column.focused) {
            return false;
        }
        let current = self.model.active_workspace();
        if !self.model.windows().any(|entry| {
            entry.workspace == current
                && !column.family.contains(&entry.id)
                && !self.on_all_workspaces(entry.id)
        }) {
            return false;
        }
        let Some(at) = current.checked_add(u32::from(side > 0)) else {
            return false;
        };
        self.cancel_strip_pointer(state);
        if !self.insert_workspace_holding(&column.family, at) {
            return false;
        }
        // Above, the insert shifted the active workspace: that is no switch,
        // and the one to the column, on its old index, is.
        let left = self.model.active_workspace();
        if left != current {
            self.workspace_slide.renumbered(left);
            self.last_active_workspace = Some(left);
        }
        self.arrive_with_column(state, column, at)
    }

    /// The active workspace's column with the focus, in a window of it or
    /// in a dialog of one.
    fn focused_column(&self) -> Option<FocusedColumn> {
        let focused = self.strip_focused()?;
        let current = self.model.active_workspace();
        let mut columns = self.strip_columns_on(&self.strip_key(current));
        let (index, _) = Self::strip_locate(&columns, self.strip_anchor(focused))?;
        let (column, members) = columns.swap_remove(index);
        let family = self
            .windows
            .keys()
            .copied()
            .filter(|id| {
                members.contains(&self.strip_anchor(*id))
                    && self
                        .model
                        .window(*id)
                        .is_some_and(|entry| entry.workspace == current)
            })
            .collect();
        Some(FocusedColumn {
            focused,
            column,
            members,
            family,
        })
    }

    /// Follow `moved`, whose windows are on the workspace `target` already:
    /// switch there, place the column right of the one focused last, and
    /// focus the window that had the focus.
    fn arrive_with_column(&mut self, state: &mut State, moved: FocusedColumn, target: u32) -> bool {
        let FocusedColumn {
            focused,
            column,
            members: mut moved,
            ..
        } = moved;
        if !self.activate_workspace(target) {
            return false;
        }
        // Read the target's columns only now: a dialog that was a column of
        // its own on either workspace floats once its parent is there too.
        moved.retain(|id| !self.scroll_attached(*id));
        let key = self.strip_key(target);
        let mut arranged = self.strip_columns_on(&key);
        for (_, members) in &mut arranged {
            members.retain(|id| !moved.contains(id));
        }
        arranged.retain(|(_, members)| !members.is_empty());
        // The moved windows and their dialogs have no column in `arranged`,
        // so this finds the column focused last before they came.
        let slot = self
            .focus_history
            .iter()
            .find_map(|id| Self::strip_locate(&arranged, self.strip_anchor(*id)))
            .map_or(arranged.len(), |(last, _)| last + 1);
        if !moved.is_empty() {
            arranged.insert(slot, (column, moved));
        }
        if !self.write_strip_columns(&key, arranged) {
            return false;
        }
        self.sync_scroll_dialogs(state);
        self.apply_focus(state, Some(focused));
        self.follow_focus(state);
        self.relayout_strip(state);
        true
    }

    /// Swap the active workspace with the one above/below (negative/positive
    /// delta) and stay on it (niri `move-workspace-up/down`). Focus and both
    /// workspaces' layouts stay, so nothing slides. With dynamic workspaces
    /// a swap with the empty tail does nothing: compaction would undo it.
    /// False when there is nowhere to go. Workspace names stay with their
    /// index.
    fn move_workspace(&mut self, state: &mut State, delta: i32) -> bool {
        self.cancel_strip_pointer(state);
        let now = std::time::Instant::now();
        let active = self.model.active_workspace();
        let Some(target) = active.checked_add_signed(delta) else {
            return false;
        };
        let occupying = self.occupying_workspaces(now);
        if self.model.fixed_workspace_count().is_none() {
            let last = self
                .model
                .windows()
                .filter(|window| !window.on_all_workspaces)
                .map(|window| window.workspace)
                .chain(occupying.iter().copied())
                .max();
            if last.is_none_or(|last| active.max(target) > last) {
                return false;
            }
        }
        // The remaps drop what they are not given, so name every workspace
        // that may hold state, listed in the model or not.
        let known: BTreeSet<u32> = self
            .model
            .workspaces()
            .iter()
            .copied()
            .chain(occupying)
            .chain(self.workspace_tracker.retained_workspaces(now))
            .chain(self.strip_views.keys().filter_map(|key| key.workspace))
            .chain(self.showing_desktop.keys().copied())
            .chain(self.departed_workspace)
            .chain([active, target])
            .collect();
        if !self.model.swap_active_workspace(target) {
            return false;
        }
        let swapped = |workspace| match workspace {
            w if w == active => target,
            w if w == target => active,
            w => w,
        };
        let indices: Vec<_> = known.into_iter().map(|w| (w, swapped(w))).collect();
        self.remap_strip_offsets(&indices);
        self.remap_departed_workspace(&indices);
        self.remap_mosaic(&indices);
        self.remap_mosaic_homes(&indices);
        self.workspace_tracker.remap(&indices);
        self.showing_desktop = std::mem::take(&mut self.showing_desktop)
            .into_iter()
            .map(|(workspace, hidden)| (swapped(workspace), hidden))
            .collect();
        self.follow_sticky_strips();
        self.workspace_slide.renumbered(target);
        self.last_active_workspace = Some(target);
        true
    }

    /// Re-resolve every strip column (after slot moves, preset
    /// steps, unmaps). Windows in other managed layouts keep theirs.
    /// The view offset clamps to the new overflow first so a shrink
    /// never strands blank space at the strip end.
    fn relayout_strip(&mut self, state: &mut State) {
        for key in self.strips_on(self.model.active_workspace()) {
            let max = self.strip_max_offset_of(state, &key);
            let view = self.strip_view_mut(key);
            view.offset = view.offset.clamp(0.0, max);
        }
        let dragged = self
            .grab
            .and_then(Self::strip_grab_owner)
            .and_then(|owner| Some((owner.id, self.geometry(owner.id)?.loc)));
        let ids: Vec<u64> = self.windows.keys().copied().collect();
        for id in ids {
            if self.window_layout(id) == Some(WindowLayout::Strip) {
                self.apply_layout_with(state, id, WindowLayout::Strip, true);
            }
        }
        // A dragged window's dialogs move exactly as its slot does.
        if let Some((owner, before)) = dragged {
            if let Some(now) = self.geometry(owner).map(|g| g.loc) {
                for id in self.scroll_dialogs_by_depth() {
                    if self.strip_anchor(id) != owner {
                        continue;
                    }
                    if let Some(window) = self.windows.get_mut(&id) {
                        window.geometry.loc += now - before;
                    }
                }
            }
        }
        self.center_scroll_dialogs(state);
        self.strip_hints = self.current_strip_hints();
    }

    fn current_strip_hints(&self) -> HashMap<u64, SizeHints> {
        self.windows
            .keys()
            .copied()
            .filter(|id| self.window_layout(*id) == Some(WindowLayout::Strip))
            .map(|id| (id, self.size_hints(id)))
            .collect()
    }

    /// Re-lay out the strip when a client changed the size limits its
    /// column or height was resolved with.
    fn refresh_strip_hints(&mut self, state: &mut State) {
        let hints = self.current_strip_hints();
        if hints == self.strip_hints {
            return;
        }
        let changed = hints
            .iter()
            .any(|(id, now)| self.strip_hints.get(id).is_some_and(|old| old != now));
        self.strip_hints = hints;
        if changed && self.mode == SessionMode::Scroll {
            self.relayout_strip(state);
        }
    }

    /// Flip the whole session between floating and strip modes,
    /// re-laying out every window in place. Entering the strip stashes
    /// floating geometry through the existing stash-once path;
    /// leaving restores every strip column. Windows in other managed
    /// layouts keep their layout (forced membership is later work).
    /// Dialogs stay floating, centered on their parent's column, and
    /// get their previous place back on leaving.
    pub fn set_scroll(&mut self, state: &mut State, scroll: bool) -> bool {
        self.refresh_strip_primary(state);
        self.cancel_strip_pointer(state);
        // A toplevel drag does not carry over into the other mode.
        self.toplevel_drag = None;
        self.strip_gesture = None;
        // The selection appears on the focused column, never springs in.
        self.selection = None;
        self.taken.clear();
        // The output each window stands on, a dialog's being its column's,
        // read before leaving scroll mode forgets it.
        let strip_owners: HashMap<u64, String> = self
            .windows
            .keys()
            .filter(|id| !scroll && self.mode == SessionMode::Scroll && !self.is_launcher(**id))
            .map(|id| (*id, self.strip_owner(*id).to_owned()))
            .collect();
        self.mode = if scroll {
            SessionMode::Scroll
        } else {
            SessionMode::Gnome
        };
        if scroll {
            // The columns come back in the order they had when the strip
            // was left; windows opened since keep their stacking order
            // after them.
            self.restore_strip_stacking();
            let outputs = state.output_slices();
            self.assign_strip_outputs(|window| {
                Self::output_of(floating_rect(window), &outputs).map(|(name, _)| name.clone())
            });
            for id in self.stacking.clone() {
                if self.takes_column(id) {
                    self.open_strip_column(state, id);
                }
            }
            self.follow_sticky_strips();
            // The strip opens on the focused window's output.
            self.focused_output.clear();
            self.focused_output_window = self.model.focused();
            self.strip_views.clear();
            for workspace in self.model.workspaces().to_vec() {
                for key in self.strips_on(workspace) {
                    let offset = self.strip_resting_offset(state, &key);
                    let view = StripViewState {
                        offset: f64::from(offset),
                        shown: f64::from(offset),
                        anim: None,
                    };
                    self.strip_views.insert(key, view);
                }
            }
            self.set_strip_offset(0.0);
            self.follow_focus(state);
            // Entering the strip lays it out in place: nothing to
            // animate from.
            self.snap_strip_view();
            let ids: Vec<u64> = self.windows.keys().copied().collect();
            for id in ids {
                if self.is_launcher(id) || self.is_scratch_overlay(id) {
                    continue;
                }
                if self.takes_column(id) {
                    self.apply_layout(state, id, WindowLayout::Strip);
                } else if self.scroll_attached(id) && self.scroll_dialogs.insert(id) {
                    if let Some(window) = self.windows.get_mut(&id) {
                        if window.layout == WindowLayout::Floating {
                            window.restore = Some(window.geometry);
                        }
                    }
                }
            }
            self.center_scroll_dialogs(state);
            self.strip_hints = self.current_strip_hints();
        } else {
            for window in self.windows.values_mut() {
                window.float_hidden = false;
            }
            let ids: Vec<u64> = self.windows.keys().copied().collect();
            for id in ids {
                if self.window_layout(id) == Some(WindowLayout::Strip) {
                    self.restore_window(id);
                }
            }
            // Columns first: a dialog opened mid-scroll is centered on its
            // parent's final place, and each parent moves before its dialogs.
            for (id, owner) in &strip_owners {
                if !self.scroll_dialogs.contains(id) {
                    self.move_to_strip_owner(state, *id, owner);
                }
            }
            for id in self.scroll_dialogs_by_depth() {
                let work = self.strip_owner_work_area(state, id);
                let Some(window) = self.windows.get_mut(&id) else {
                    continue;
                };
                if window.layout == WindowLayout::Floating {
                    match window.restore.take() {
                        Some(restore) => window.geometry = restore,
                        // Opened mid-scroll: back over its parent.
                        None => self.center_on_parent(id, work),
                    }
                }
                if let Some(owner) = strip_owners.get(&id) {
                    self.move_to_strip_owner(state, id, owner);
                }
                // Its parent's home, that of a floating one too.
                let parent = self.application_window(id);
                let home = parent.and_then(|parent| self.preferred_output(parent));
                let home = home.map(str::to_owned);
                if let Some(window) = self.windows.get_mut(&id) {
                    window.preferred_output = home;
                }
            }
            self.scroll_dialogs.clear();
            // The strip's order is its stacking order and focus never
            // reorders it; back in floating, the focused window goes on
            // top as any GNOME activation raises it (#1675).
            self.strip_stacking = self.stacking.clone();
            if let Some(focused) = self.model.focused() {
                self.raise_family(focused);
            }
        }
        self.sync_focused_output(state);
        // Greppable end-to-end signal for the CI proof: the mode
        // flipped (strip and floating can look alike with one narrow
        // window, so pixels alone cannot prove it).
        eprintln!(
            "tuna-compositor: session mode now {}",
            if scroll { "scroll" } else { "gnome" }
        );
        true
    }

    /// Move the floating or restore rectangle of `id` to `owner`, the
    /// output it stood on in scroll mode, if it lies on another connected
    /// one (ADR 0019). Its home stays, connected or not.
    fn move_to_strip_owner(&mut self, state: &State, id: u64, owner: &str) {
        let outputs = state.output_slices();
        let Some(window) = self.windows.get(&id) else {
            return;
        };
        let elsewhere =
            Self::output_of(floating_rect(window), &outputs).is_some_and(|(name, _)| name != owner);
        if !elsewhere || !outputs.iter().any(|(name, _)| name == owner) {
            return;
        }
        let home = window.preferred_output.clone();
        self.move_to_output(state, id, owner);
        if let Some(window) = self.windows.get_mut(&id) {
            window.preferred_output = home;
        }
        self.configure(id, self.model.focused() == Some(id));
    }

    /// Put the stacking order saved when scroll mode was left back, so
    /// the strip's columns return in their order. Windows it does not
    /// list (opened since) follow, in their own stacking order; Always
    /// on Top windows stay above.
    fn restore_strip_stacking(&mut self) {
        let saved = std::mem::take(&mut self.strip_stacking);
        if saved.is_empty() {
            return;
        }
        let rank: HashMap<u64, usize> = saved
            .iter()
            .enumerate()
            .map(|(index, id)| (*id, index))
            .collect();
        // A stable sort: unknown windows share the last rank.
        self.stacking
            .sort_by_key(|id| rank.get(id).copied().unwrap_or(usize::MAX));
        self.keep_above_on_top();
    }

    /// Maximize a window into the work area, stashing its floating
    /// geometry for restore. Idempotent; false for unknown ids.
    pub fn set_maximized(&mut self, state: &mut State, id: u64, maximized: bool) -> bool {
        if self.is_launcher(id) {
            return false;
        }
        // A scroll column uses full width as its maximized state, over
        // its existing width choice so unmaximize restores that width.
        let scroll_column = self.takes_column(id);
        if scroll_column {
            let already_strip = self.window_layout(id) == Some(WindowLayout::Strip);
            if maximized {
                self.maximize_requested.insert(id);
            } else {
                self.maximize_requested.remove(&id);
            }
            if !already_strip {
                self.apply_layout(state, id, WindowLayout::Strip);
            }
            if !self.set_strip_column_full_width(state, id, maximized) && already_strip {
                self.configure(id, self.model.focused() == Some(id));
            }
            return true;
        }
        if maximized {
            self.apply_layout(state, id, WindowLayout::Maximized)
        } else {
            self.restore_window(id)
        }
    }

    /// Cover the window's output (the one its floating rectangle is on)
    /// with it, stashing its floating geometry. Idempotent; false for
    /// unknown ids.
    pub fn set_fullscreen(&mut self, state: &mut State, id: u64, fullscreen: bool) -> bool {
        if self.is_launcher(id) {
            return false;
        }
        // Real fullscreen replaces the windowed one, and a client leaving
        // fullscreen leaves whichever it was told.
        if let Some(window) = self.windows.get_mut(&id) {
            window.windowed_fullscreen = false;
        }
        // A scroll column keeps its identity and width while fullscreen;
        // only its presented geometry changes.
        let scroll_column = self.takes_column(id);
        if scroll_column && self.window_layout(id) != Some(WindowLayout::StripFullscreen) {
            if self.window_layout(id) != Some(WindowLayout::Strip) {
                self.apply_layout(state, id, WindowLayout::Strip);
            }
            if !fullscreen {
                return self.apply_layout(state, id, WindowLayout::Strip);
            }
        }
        if fullscreen {
            let layout = if scroll_column {
                WindowLayout::StripFullscreen
            } else {
                WindowLayout::Fullscreen
            };
            self.apply_layout(state, id, layout)
        } else if scroll_column && self.window_layout(id) == Some(WindowLayout::StripFullscreen) {
            self.apply_layout(state, id, WindowLayout::Strip)
        } else {
            self.restore_window(id)
        }
    }

    /// niri's windowed fullscreen: tell `id`'s client it is fullscreen
    /// (or no longer) while the window stays the scroll-mode column it is,
    /// for sharing a presentation or video in a window. A column covering
    /// its output returns to the strip first. Leaving the strip (scroll
    /// mode ending, the column becoming a dialog), real fullscreen and the
    /// client's own unfullscreen request end it. False for a window that
    /// is no strip column.
    pub fn set_windowed_fullscreen(&mut self, state: &mut State, id: u64, on: bool) -> bool {
        let Some(window) = self.windows.get_mut(&id).filter(|window| {
            matches!(
                window.layout,
                WindowLayout::Strip | WindowLayout::StripFullscreen
            )
        }) else {
            return false;
        };
        window.windowed_fullscreen = on;
        self.apply_layout(state, id, WindowLayout::Strip)
    }

    /// Fullscreen a window on the output `xdg_toplevel.set_fullscreen`
    /// named, as Mutter's `xdg_toplevel_set_fullscreen` does: the window
    /// first moves to that monitor (`meta_window_move_to_monitor`), then
    /// covers it. No output, or one that is gone, fullscreens the window
    /// where it is. False for unknown ids.
    fn set_fullscreen_on(&mut self, state: &mut State, id: u64, output: Option<&str>) -> bool {
        if self.is_launcher(id) {
            return false;
        }
        if let Some(name) = output {
            if self.strip_rules(id) {
                self.move_to_strip(state, id, name);
            } else {
                self.move_to_output(state, id, name);
            }
        }
        self.set_fullscreen(state, id, true)
    }

    /// Mutter's `meta_window_move_to_monitor`: the window's floating
    /// rectangle (its geometry, or the restore rectangle of a managed
    /// layout) moves from its output to `name` as an output change moves
    /// it, and `name` becomes the output it prefers. Unknown outputs and
    /// ids are ignored.
    fn move_to_output(&mut self, state: &State, id: u64, name: &str) {
        let outputs = state.output_slices();
        let Some((_, new_rect)) = outputs.iter().find(|(output, _)| output == name) else {
            return;
        };
        let primary = state.primary_output_name();
        let Some(window) = self.windows.get_mut(&id) else {
            return;
        };
        window.preferred_output = Some(name.to_owned());
        let floating = window.layout == WindowLayout::Floating;
        let shown = floating_rect(window);
        let Some((_, old_rect)) = Self::output_of(shown, &outputs).or_else(|| {
            let primary = primary.as_deref()?;
            outputs.iter().find(|(output, _)| output == primary)
        }) else {
            return;
        };
        if old_rect == new_rect {
            return;
        }
        if floating {
            let free = match window.unconstrained {
                Some((free, at)) if at == shown => free,
                _ => shown,
            };
            let (free, geo) = move_between_outputs(shown, free, *old_rect, *new_rect);
            window.unconstrained = (free != geo).then_some((free, geo));
            window.geometry = geo;
        } else {
            window.restore = Some(move_between_outputs(shown, shown, *old_rect, *new_rect).1);
        }
    }

    /// Tile a window into one work-area half or quarter, stashing its floating
    /// geometry. Idempotent; false for unknown ids.
    pub fn set_tiled(&mut self, state: &mut State, id: u64, side: TileSide) -> bool {
        if self.is_launcher(id) {
            return false;
        }
        // Forced strip membership: tiling mid-scroll is already a
        // column, so re-resolve instead of splitting the work area.
        if self.takes_column(id) {
            return self.apply_layout(state, id, WindowLayout::Strip);
        }
        self.apply_layout(state, id, WindowLayout::Tiled(side))
    }

    /// Return a window to floating and re-advertise its geometry.
    /// False for unknown ids.
    pub fn restore_window(&mut self, id: u64) -> bool {
        let changed = self
            .window_layout(id)
            .is_some_and(|layout| layout != WindowLayout::Floating);
        let old = self.geometry(id);
        if !self.restore_layout(id) {
            return false;
        }
        self.configure(id, self.model.focused() == Some(id));
        if changed {
            eprintln!("tuna-compositor: window {id} Floating");
            if let Some(old) = old {
                self.note_size_change(id, old);
            }
        }
        true
    }

    /// Apply one managed layout: stash the floating geometry once
    /// (moving between managed layouts keeps the original restore),
    /// set the computed geometry, and advertise the new state.
    fn apply_layout(&mut self, state: &mut State, id: u64, layout: WindowLayout) -> bool {
        self.apply_layout_with(state, id, layout, false)
    }

    /// [`apply_layout`](Self::apply_layout); `only_changes` sends a
    /// configure only when the window's size or states differ from what
    /// it was last told. Client requests are always answered (xdg-shell
    /// expects a configure for each), but re-laying out the strip touches
    /// every column on each column operation, and Mutter configures a
    /// window only when its state changes (#1494).
    fn apply_layout_with(
        &mut self,
        state: &mut State,
        id: u64,
        layout: WindowLayout,
        only_changes: bool,
    ) -> bool {
        if self.is_launcher(id) && layout != WindowLayout::Floating {
            return false;
        }
        // A floating window still waiting on its first commit has no
        // rectangle of its own yet: remember that with the stash when it
        // becomes a strip column, or leaves the floating layer above the
        // strip (a window rule's fullscreen). Only scroll mode: a window born
        // maximized and unmaximized keeps the stashed rectangle (the
        // blur proof's maximized stripes window relies on it).
        let unplaced_floating = self
            .windows
            .get(&id)
            .is_some_and(|w| w.unplaced && w.layout == WindowLayout::Floating)
            && (layout == WindowLayout::Strip || self.strip_floated(id) == Some(true));
        if layout == WindowLayout::Strip {
            self.open_strip_column(state, id);
            if let Some(workspace) = self.model.window(id).map(|entry| entry.workspace) {
                self.settle_strip_heights(workspace);
            }
        }
        self.settle(id);
        // No output, no work area to fit: the window keeps its geometry
        // and takes the layout, fitted once an output returns
        // (reapply_derived_layouts), as Mutter's constraints need a
        // logical monitor (`meta_window_update_for_monitors_changed`).
        let unplugged = state.outputs.is_empty() && layout != WindowLayout::Floating;
        let area = match layout {
            WindowLayout::Floating => return self.restore_window(id),
            _ if unplugged => match self.windows.get(&id) {
                Some(window) => window.geometry,
                None => return false,
            },
            // The window's own monitor, as mutter maximizes and tiles
            // in `meta_window_get_work_area_current_monitor`.
            WindowLayout::Maximized => self
                .window_work_area(state, id)
                .unwrap_or_else(|| Self::work_area(state)),
            WindowLayout::Tiled(side) => half_of(
                self.window_work_area(state, id)
                    .unwrap_or_else(|| Self::work_area(state)),
                side,
            ),
            WindowLayout::Fullscreen => match self.windows.get(&id) {
                Some(window) => self
                    .on_strip_owner_rect(id)
                    .unwrap_or_else(|| Self::fullscreen_area(state, floating_rect(window))),
                None => return false,
            },
            // A column is on the primary wherever the view has scrolled
            // it. One left fullscreen after scroll mode keeps its output.
            WindowLayout::StripFullscreen => match self.windows.get(&id) {
                Some(window) => (self.mode == SessionMode::Scroll)
                    .then(|| self.strip_owner_rect(id))
                    .flatten()
                    .unwrap_or_else(|| Self::fullscreen_area(state, window.geometry)),
                None => return false,
            },
            // Out of the layout, under the pointer: it stays as it is.
            WindowLayout::Strip if self.strip_left_window() == Some(id) => {
                match self.windows.get(&id) {
                    Some(window) => window.geometry,
                    None => return false,
                }
            }
            WindowLayout::Strip => self.strip_column_area(state, id),
        };
        let Some(window) = self.windows.get_mut(&id) else {
            return false;
        };
        if window.layout == WindowLayout::Floating {
            window.restore = Some(window.geometry);
            window.restore_unplaced = unplaced_floating;
        }
        let old = window.geometry;
        let only_changes = only_changes && window.layout == layout;
        window.set_layout(layout);
        window.geometry = area;
        self.configure_with(id, self.model.focused() == Some(id), only_changes);
        if !only_changes || old.size != area.size {
            eprintln!("tuna-compositor: window {id} {layout:?}");
        }
        if layout != WindowLayout::Strip {
            self.note_size_change(id, old);
        }
        true
    }

    /// The output a window is on in `outputs`: the one it overlaps
    /// most, as Mutter's `meta_window_update_monitor` picks it
    /// (`meta_monitor_manager_get_logical_monitor_from_rect`).
    fn output_of(
        geo: Rectangle<i32, Logical>,
        outputs: &[(String, Rectangle<i32, Logical>)],
    ) -> Option<&(String, Rectangle<i32, Logical>)> {
        outputs
            .iter()
            .filter_map(|entry| {
                let overlap = entry.1.intersection(geo)?;
                Some((i64::from(overlap.size.w) * i64::from(overlap.size.h), entry))
            })
            .filter(|(area, _)| *area > 0)
            .max_by_key(|(area, _)| *area)
            .map(|(_, entry)| entry)
    }

    /// Remember the output a window is on as the one it prefers, as
    /// Mutter does when it places a window and when the user moves it to
    /// another monitor (`preferred_logical_monitor`).
    fn note_preferred_output(&mut self, state: &State, id: u64) {
        let outputs = state.output_slices();
        // A window in a column takes that column's home (ADR 0019).
        let strip = self
            .strip_home_output(id)
            .map(|owner| self.column_mate_home(id).unwrap_or(owner));
        let Some(window) = self.windows.get_mut(&id) else {
            return;
        };
        let name = strip
            .or_else(|| Self::output_of(window.geometry, &outputs).map(|(name, _)| name.clone()));
        if name.is_some() {
            window.preferred_output = name;
        }
    }

    /// The home of the other windows of `id`'s column.
    fn column_mate_home(&self, id: u64) -> Option<String> {
        let column = self.windows.get(&id)?.strip_column;
        self.windows
            .iter()
            .filter(|(other, window)| **other != id && window.strip_column == column)
            .find_map(|(_, window)| window.preferred_output.clone())
    }

    /// The owning output of a column or its dialog, which is on it
    /// wherever its rectangle is.
    fn strip_home_output(&self, id: u64) -> Option<String> {
        self.on_strip(id)
            .then(|| self.strip_owner(id))
            .filter(|owner| !owner.is_empty())
            .map(str::to_owned)
    }

    /// The outputs, connected or not, that a strip view is kept for.
    pub fn strip_view_outputs(&self) -> BTreeSet<&str> {
        self.strip_views
            .keys()
            .map(|key| key.output.as_str())
            .collect()
    }

    /// The output a window last placed or moved by the user preferred
    /// (`None` before its first placement).
    pub fn preferred_output(&self, id: u64) -> Option<&str> {
        self.windows.get(&id)?.preferred_output.as_deref()
    }

    /// After the outputs changed (hotplug, a new arrangement, mode or
    /// scale), re-home the floating windows as Mutter's
    /// `meta_window_update_for_monitors_changed` does: a window goes to
    /// the output it prefers when that is connected (so it returns to a
    /// monitor plugged back in), else stays on its output, else moves to
    /// the primary; it keeps its relative place there
    /// (`move_rect_between_rects`) and, wholly visible before, stays
    /// wholly inside that output's workarea (`constrain_fully_onscreen`).
    /// `before` is each output's rectangle before the change
    /// ([`State::output_slices`]). Restore rects follow the same way.
    /// Derived layouts (maximized, tiled, fullscreen, strip) are
    /// re-resolved by
    /// [`reapply_derived_layouts`](Self::reapply_derived_layouts).
    /// Focus and workspaces never change: no window is lost. Returns
    /// how many windows moved.
    pub fn relocate_for_monitors_changed(
        &mut self,
        state: &State,
        before: &[(String, Rectangle<i32, Logical>)],
    ) -> usize {
        let after = state.output_slices();
        // meta_window_update_for_monitors_changed with no logical
        // monitor left: meta_window_find_monitor_from_id finds no target,
        // so nothing moves and every window keeps its geometry, layout
        // and preferred monitor. The rectangles of the monitors they were
        // on are kept: the first outputs after the full unplug re-home
        // the windows from there.
        let unplugged = if after.is_empty() {
            if !before.is_empty() {
                self.unplugged_outputs = before.to_vec();
            }
            Vec::new()
        } else {
            std::mem::take(&mut self.unplugged_outputs)
        };
        let before = if before.is_empty() {
            unplugged.as_slice()
        } else {
            before
        };
        let primary = state.primary_output_name();
        let find = |name: &str| after.iter().find(|(n, _)| n == name);
        // meta_window_find_monitor_from_id: the preferred output, else
        // the window's own, else the primary.
        let target = |preferred: Option<&str>, old: &str| {
            preferred
                .and_then(find)
                .or_else(|| find(old))
                .or_else(|| primary.as_deref().and_then(find))
        };
        // meta_window_move_between_rects on the new layout.
        // `min` is the client's minimum size where the move may resize it.
        let relocate = |shown: Rectangle<i32, Logical>,
                        free: Rectangle<i32, Logical>,
                        preferred: Option<&str>,
                        min: Option<Size<i32, Logical>>| {
            let (old_name, old_rect) = Self::output_of(shown, before)?;
            let (new_name, new_rect) = target(preferred, old_name)?;
            if new_rect == old_rect {
                return None;
            }
            let (moved, mut constrained) = move_between_outputs(shown, free, *old_rect, *new_rect);
            if new_name == old_name {
                // The output stayed and changed its scale or mode.
                if let Some((x, y, w, h)) = min.and_then(|min| {
                    crate::output_constraints::shrink_to_fit(
                        rect_tuple(shown),
                        floating_workarea((old_rect.loc.x, old_rect.loc.y), old_rect.size),
                        rect_tuple(constrained),
                        (min.w, min.h),
                        floating_workarea((new_rect.loc.x, new_rect.loc.y), new_rect.size),
                    )
                }) {
                    constrained = Rectangle::new((x, y).into(), (w, h).into());
                }
                if let Some((x, y, _, _)) = crate::output_constraints::keep_visible_on_same_output(
                    rect_tuple(shown),
                    floating_workarea((old_rect.loc.x, old_rect.loc.y), old_rect.size),
                    rect_tuple(constrained),
                    floating_workarea((new_rect.loc.x, new_rect.loc.y), new_rect.size),
                ) {
                    constrained.loc = (x, y).into();
                }
            }
            Some((new_name, moved, constrained))
        };
        let mut moved = 0;
        let mut configure = Vec::new();
        let mut ids: Vec<u64> = self.windows.keys().copied().collect();
        ids.sort_unstable();
        for id in ids {
            let strip = self.strip_home_output(id);
            let min = self.size_hints(id).0;
            let Some(window) = self.windows.get_mut(&id) else {
                continue;
            };
            if window.preferred_output.is_none() {
                window.preferred_output = strip.or_else(|| {
                    Self::output_of(window.geometry, before).map(|(name, _)| name.clone())
                });
            }
            let preferred = window.preferred_output.clone();
            let mut shifted = false;
            if window.layout == WindowLayout::Floating {
                let free = match window.unconstrained {
                    Some((free, shown)) if shown == window.geometry => free,
                    _ => window.geometry,
                };
                // An unplaced window has no size of its own to shrink yet.
                let min = (!window.unplaced).then_some(min);
                if let Some((output, free, geo)) =
                    relocate(window.geometry, free, preferred.as_deref(), min)
                {
                    eprintln!(
                        "tuna-compositor: window {id} re-homed to {output} from {:?} to {:?}",
                        window.geometry, geo
                    );
                    window.unconstrained = (free != geo).then_some((free, geo));
                    window.geometry = geo;
                    configure.push(id);
                    shifted = true;
                }
            }
            if let Some(restore) = window.restore {
                if let Some((_, _, geo)) = relocate(restore, restore, preferred.as_deref(), None) {
                    window.restore = Some(geo);
                    shifted = true;
                }
            }
            moved += usize::from(shifted);
        }
        // This change is handled: the tick's workarea pass must not take
        // it for a fresh one and clamp the re-homed windows into whichever
        // output held their new place in the old layout (Mutter re-queues
        // the constraints, which only see the new layout).
        self.floating_workareas = output_workareas(state);
        for id in configure {
            self.configure(id, self.model.focused() == Some(id));
        }
        moved
    }

    /// Re-resolve every derived-layout window (maximized, tiled,
    /// fullscreen, strip) against the current primary areas: call
    /// after [`State::remove_output`](crate::State::remove_output)
    /// when the primary changed, so no window keeps the dead
    /// primary's geometry. Floating windows are untouched (migration
    /// already placed them). Returns how many windows re-applied.
    /// With no output connected nothing is re-applied: maximized, tiled
    /// and strip windows keep their geometry and layout until an output
    /// returns (Mutter keeps the tile mode and maximized state through
    /// `meta_window_update_for_monitors_changed` without a monitor).
    pub fn reapply_derived_layouts(&mut self, state: &mut State) -> usize {
        if state.outputs.is_empty() {
            return 0;
        }
        self.refresh_strip_primary(state);
        self.cancel_strip_pointer(state);
        let mut ids: Vec<u64> = self.windows.keys().copied().collect();
        ids.sort_unstable();
        let mut applied = 0;
        for id in ids {
            let Some(layout) = self.windows.get(&id).map(|window| window.layout) else {
                continue;
            };
            if layout != WindowLayout::Floating && self.apply_layout(state, id, layout) {
                applied += 1;
            }
        }
        // An unplugged output's columns moved: keep a focused one in view.
        if !self.workspace_policy.only_on_primary && self.mode == SessionMode::Scroll {
            self.follow_focus(state);
            self.relayout_strip(state);
        }
        applied
    }

    /// Move a window to another workspace (registered if new). Focus
    /// follows the window when it leaves the active workspace.
    pub fn move_to_workspace(&mut self, state: &mut State, id: u64, workspace: u32) -> bool {
        self.cancel_strip_pointer(state);
        // A strip shown on every workspace has no other to go to.
        if !self.windows.contains_key(&id) || self.on_sticky_strip(id) {
            return false;
        }
        let from = self.model.window(id).map(|entry| entry.workspace);
        if !self.model.update(
            id,
            WindowUpdate {
                workspace: Some(workspace),
                ..Default::default()
            },
        ) {
            return false;
        }
        self.set_open_rule(id, OpenRule::Done);
        if from != Some(workspace) {
            self.detach_strip_column(id);
        }
        if Some(id) == self.model.focused()
            && !self.on_all_workspaces(id)
            && self
                .model
                .window(id)
                .is_some_and(|entry| entry.workspace != self.model.active_workspace())
        {
            self.focus_topmost(state, self.model.active_workspace());
        }
        true
    }

    /// Create the workspace represented by an overview drop placeholder.
    pub fn insert_workspace_and_move(&mut self, state: &mut State, id: u64, at: u32) -> bool {
        if !self.insert_workspace_with(id, at) {
            return false;
        }
        self.focus_topmost(state, self.model.active_workspace());
        true
    }

    /// Insert a workspace before `at` holding window `id`, leaving focus
    /// to the caller.
    fn insert_workspace_with(&mut self, id: u64, at: u32) -> bool {
        if !self.windows.contains_key(&id)
            || self.on_sticky_strip(id)
            || !self.insert_workspace_holding(&[id], at)
        {
            return false;
        }
        self.detach_strip_column(id);
        true
    }

    /// Insert a workspace before `at` holding the windows `ids`, which keep
    /// their strip columns, and renumber the state of the later ones.
    fn insert_workspace_holding(&mut self, ids: &[u64], at: u32) -> bool {
        let shifted = |workspace: u32| match workspace >= at {
            true => workspace.saturating_add(1),
            false => workspace,
        };
        // The model refuses a list that cannot shift.
        let indices: Vec<_> = self
            .model
            .workspaces()
            .iter()
            .map(|&workspace| (workspace, shifted(workspace)))
            .collect();
        // An empty workspace kept only by a lease may not be listed.
        let leases: Vec<_> = self
            .workspace_tracker
            .protected_workspaces(std::time::Instant::now())
            .into_iter()
            .map(|workspace| (workspace, shifted(workspace)))
            .collect();
        if !self.model.insert_workspace_and_move_all(ids, at) {
            return false;
        }
        let indices: Vec<_> = indices
            .into_iter()
            .filter(|(_, workspace)| self.model.workspaces().contains(workspace))
            .collect();
        self.remap_strip_offsets(&indices);
        self.remap_departed_workspace(&indices);
        self.remap_mosaic(&indices);
        self.remap_mosaic_homes(&indices);
        self.workspace_tracker.remap(&leases);
        self.showing_desktop = std::mem::take(&mut self.showing_desktop)
            .into_iter()
            .map(|(workspace, hidden)| (shifted(workspace), hidden))
            .collect();
        for id in ids {
            self.set_open_rule(*id, OpenRule::Done);
        }
        true
    }

    /// A window leaving its workspace leaves its strip column too, as a
    /// column of its own with the same width (niri moves the window, not
    /// the column).
    fn detach_strip_column(&mut self, id: u64) {
        let Some(own) = self.windows.get(&id).map(|window| window.strip_column) else {
            return;
        };
        if self
            .windows
            .iter()
            .any(|(other, window)| *other != id && window.strip_column == own)
        {
            let column = self.split_strip_column(own);
            if let Some(window) = self.windows.get_mut(&id) {
                window.strip_column = column;
            }
            self.settle_strip_columns();
        }
    }

    /// After a window left its column: settle the heights of those that
    /// remain, and forget the width of a column nobody belongs to.
    fn settle_strip_columns(&mut self) {
        for workspace in self.model.workspaces().to_vec() {
            self.settle_strip_heights(workspace);
        }
        self.retain_strip_widths();
    }

    /// A window's height is automatic again once it goes from sharing its
    /// column to being alone in it, or back, whatever moved, closed or
    /// floated the others: a height chosen among others leaves no hole
    /// under a lone window, and one chosen alone no sliver for a window
    /// that joins. Only scroll mode knows which windows are in a column,
    /// so GNOME mode leaves this to the next strip layout.
    fn settle_strip_heights(&mut self, workspace: u32) {
        if self.mode != SessionMode::Scroll {
            return;
        }
        let strips = self.strips_on(workspace);
        let columns: Vec<_> = strips
            .iter()
            .flat_map(|key| self.strip_columns_on(key))
            .collect();
        for (_, members) in columns {
            let shared = members.len() > 1;
            for id in members {
                let Some(window) = self.windows.get_mut(&id) else {
                    continue;
                };
                if window.strip_shared == shared {
                    continue;
                }
                window.strip_shared = shared;
                window.strip_height = TileHeight::AUTO;
                // Nor does canceling a resize bring the old height back.
                for (resized, height) in &mut self.strip_resize_heights {
                    if *resized == id {
                        *height = TileHeight::AUTO;
                    }
                }
            }
        }
    }

    /// Grace lease for a workspace the user just switched away from:
    /// one second, matching GNOME 51's dialog-removal grace in
    /// [`crate::workspace_tracker`]. The shell converges in
    /// milliseconds; the lease only has to survive the first post-
    /// switch compaction tick, after which the kept pair is a stable
    /// fixed point (see `single_trailing_pair_with_active_trailing`).
    const DEPARTED_WORKSPACE_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

    /// Switch the model's active workspace, granting the departed
    /// workspace a grace lease so the tick's dynamic compaction keeps
    /// it (and the switch) instead of pruning it and renumbering
    /// active back onto the slot the user just left (J-WS-NEXT). No
    /// lease on a no-op reselect: leasing the active workspace itself
    /// would pad a phantom trailing slot.
    fn activate_workspace(&mut self, workspace: u32) -> bool {
        let previous = self.model.active_workspace();
        let previous_offset = self.strip_offset();
        if !self.model.set_active_workspace(workspace) {
            return false;
        }
        if previous != workspace {
            self.strip_views
                .entry(self.strip_key(previous))
                .or_default()
                .offset = previous_offset;
            self.keep_departed_workspace_alive(previous);
        }
        self.follow_sticky_strips();
        true
    }

    /// Preserve a workspace which a model-level shell command just left.
    /// This shares the transition policy with keyboard and move/follow paths,
    /// so it also records the previous workspace.
    pub fn keep_departed_workspace_alive(&mut self, workspace: u32) {
        self.departed_workspace = Some(workspace);
        self.workspace_tracker.keep_alive(
            workspace,
            Self::DEPARTED_WORKSPACE_GRACE,
            std::time::Instant::now(),
        );
    }

    /// The workspace last switched away from, while it is there and not the
    /// active one.
    fn previous_workspace(&self) -> Option<u32> {
        self.departed_workspace.filter(|workspace| {
            *workspace != self.model.active_workspace()
                && self.model.workspaces().contains(workspace)
        })
    }

    /// Switch the active workspace, focusing its topmost window (or
    /// nothing when empty). Returns false for unknown ids.
    pub fn switch_workspace(&mut self, state: &mut State, workspace: u32) -> bool {
        if !self.model.workspaces().contains(&workspace) {
            return false;
        }
        self.cancel_strip_pointer(state);
        if !self.activate_workspace(workspace) {
            return false;
        }
        self.focus_workspace(state, workspace);
        true
    }

    /// Switch relative to the active workspace (-1 previous, +1 next)
    /// over the sorted known ids. Unknown target ids are created,
    /// matching dynamic-workspace policy.
    pub fn switch_relative(&mut self, state: &mut State, delta: i32) -> bool {
        let known = self.model.workspaces();
        let active = self.model.active_workspace();
        let pos = known.iter().position(|id| *id == active);
        let target = match (pos, delta) {
            (Some(i), _) => {
                let next = i as i32 + delta;
                if next < 0 {
                    return false;
                }
                known.get(next as usize).copied().or_else(|| {
                    // Past the last workspace: create the next id.
                    (delta > 0).then(|| known.iter().max().copied().unwrap_or(0) + 1)
                })
            }
            // Active unknown cannot happen (always registered), but a
            // first workspace still needs creation on +1.
            (None, _) if delta > 0 => Some(active + 1),
            (None, _) => None,
        };
        let Some(target) = target else {
            return false;
        };
        self.cancel_strip_pointer(state);
        if !self.activate_workspace(target) {
            return false;
        }
        self.focus_workspace(state, target);
        true
    }

    fn focus_workspace(&mut self, state: &mut State, workspace: u32) {
        let saved: Vec<(StripKey, f64)> = self
            .strips_on(workspace)
            .into_iter()
            .filter_map(|key| {
                let offset = self.strip_views.get(&key)?.offset;
                Some((key, offset))
            })
            .collect();
        self.focus_topmost(state, workspace);
        if self.mode == SessionMode::Scroll {
            let active = self.active_strip_key();
            if let Some((_, offset)) = saved.into_iter().find(|(key, _)| *key == active) {
                self.scroll_strip_view(state, offset - self.strip_offset());
            }
        }
    }

    /// [`switch_relative`](Self::switch_relative) for a key or wheel step:
    /// one that cannot leave the first or last workspace is noted for the
    /// edge bump.
    fn switch_relative_key(&mut self, state: &mut State, delta: i32) -> bool {
        let switched = self.switch_relative(state, delta);
        if !switched && delta != 0 {
            self.edge_bump = Some(delta.signum());
        }
        switched
    }

    /// GNOME 51 windowManager.js:1824-1829: moving a window up from the
    /// first workspace prepends a new one (dynamic workspaces only; a
    /// lone window still triggers it). The window lands on the new index 0
    /// and the view follows. `None` when the conditions do not hold (the
    /// caller keeps its ordinary behaviour); `Some(ok)` once it applied.
    fn prepend_workspace_with(&mut self, state: &mut State, id: u64) -> Option<bool> {
        let on_first = self.model.window(id).is_some_and(|e| e.workspace == 0);
        if !on_first
            || self.model.active_workspace() != 0
            || self.model.fixed_workspace_count().is_some()
            || !self.insert_workspace_and_move(state, id, 0)
        {
            return None;
        }
        // The insert shifted the active workspace to 1; follow the window
        // to 0, leasing the departed slot for the slide.
        if !self.activate_workspace(0) {
            return Some(false);
        }
        self.apply_focus(state, Some(id));
        eprintln!("tuna-compositor: workspace prepended");
        Some(true)
    }

    /// Move the focused window one workspace over and follow it.
    /// Returns false with no focused window.
    pub fn move_focused_relative(&mut self, state: &mut State, delta: i32) -> bool {
        let Some(id) = self.strip_focused() else {
            return false;
        };
        let Some(entry) = self.model.window(id) else {
            return false;
        };
        let current = entry.workspace;
        if delta < 0 && current == 0 {
            if let Some(done) = self.prepend_workspace_with(state, id) {
                return done;
            }
        }
        let target = if delta < 0 {
            current.saturating_sub(delta.unsigned_abs())
        } else {
            current.saturating_add(delta.unsigned_abs())
        };
        self.move_and_follow(state, id, target)
    }

    /// Move `id` to the workspace `target` and follow it with focus.
    fn move_and_follow(&mut self, state: &mut State, id: u64, target: u32) -> bool {
        if !self.move_to_workspace(state, id, target) {
            return false;
        }
        if !self.activate_workspace(target) {
            return false;
        }
        self.apply_focus(state, Some(id));
        true
    }

    /// Accessibility intercepts before ordinary shortcuts and real seat XKB.
    pub fn accessibility_input(
        &mut self,
        state: &mut State,
        monitor: &crate::a11y_keyboard::Monitor,
        input: &ManagerInput,
    ) -> bool {
        let (
            Some(keyboard),
            ManagerInput::Key {
                keycode, pressed, ..
            },
        ) = (self.keyboard.clone(), input)
        else {
            return false;
        };
        // A client that grabs the keyboard mid-hold takes the release.
        self.note_drift_key(*keycode, *pressed);
        let grabbed = self.a11y_shadow.key(
            &keyboard,
            state,
            self.keymap_generation,
            monitor,
            (*keycode, *pressed),
            self.repeat.1,
        );
        if grabbed {
            // AT grants can change while an ordinary lock-origin hold is
            // quarantined. Still retire that seat hold on its genuine keyup.
            self.discard_quarantined_key_input(state, input);
        }
        grabbed
    }

    /// Keep physical modifier holds current even when a lock, blanking shield
    /// or recovery overlay consumes the event. This never delivers client input.
    /// The modifiers held now, as `MOD_*` bits.
    pub fn modifier_bits(&self) -> u32 {
        self.held_mods()
    }

    pub fn note_modifiers(&mut self, input: &ManagerInput) {
        if let ManagerInput::Key {
            keycode, pressed, ..
        } = input
        {
            self.note_drift_key(*keycode, *pressed);
            self.modifiers.track_workspace(*keycode, *pressed);
            self.modifiers.track_switcher(*keycode, *pressed);
        }
    }

    /// Account for a consumed key without sending it to any client.
    pub fn discard_key_input(&mut self, state: &mut State, input: &ManagerInput) {
        self.note_modifiers(input);
        if let (
            Some(keyboard),
            ManagerInput::Key {
                keycode, pressed, ..
            },
        ) = (self.keyboard.clone(), input)
        {
            if !*pressed {
                self.unlock_quarantined
                    .remove(&keycode.saturating_add(XKB_X11_OFFSET).into());
                self.accelerators.forget(*keycode);
            }
            keyboard.input_discard(
                state,
                keycode.saturating_add(XKB_X11_OFFSET).into(),
                if *pressed {
                    KeyState::Pressed
                } else {
                    KeyState::Released
                },
            );
        }
    }

    /// Focus the topmost window on `workspace`, or unfocus when empty. A
    /// strip navigation under way there ends on its selected window. Focus
    /// never restacks the strip, so scroll mode takes the window focused
    /// last instead.
    fn focus_topmost(&mut self, state: &mut State, workspace: u32) {
        let topmost = self.topmost_on(workspace, &self.hidden_windows());
        // In the overview a workspace switch moves the activated look
        // and the window restored on close; the keys stay with the
        // overview.
        if self.overview_held.is_some() {
            self.focus_parked(topmost);
            if let Some(id) = topmost {
                self.focus_output_of(id);
            }
            self.sync_focused_output(state);
            return;
        }
        self.apply_focus(state, topmost);
    }

    /// The window [`Self::focus_topmost`] picks on `workspace`, passing
    /// over the `hidden` ones.
    fn topmost_on(&self, workspace: u32, hidden: &HashSet<u64>) -> Option<u64> {
        let on_ws = |id: &u64| {
            (self
                .model
                .window(*id)
                .is_some_and(|entry| entry.workspace == workspace)
                || self.on_all_workspaces(*id))
                && self.windows.contains_key(id)
                && !hidden.contains(id)
        };
        self.strip_preview
            .iter()
            .copied()
            .find(on_ws)
            .or_else(|| {
                (self.mode == SessionMode::Scroll)
                    .then(|| self.focus_history.iter().copied().find(on_ws))
                    .flatten()
            })
            .or_else(|| {
                self.stacking
                    .iter()
                    .rev()
                    .copied()
                    .find(|id| on_ws(id) && !self.is_launcher(*id))
            })
            .or_else(|| self.stacking.iter().rev().copied().find(on_ws))
    }

    /// Geometry of one window, for frame production and tests.
    pub fn geometry(&self, id: u64) -> Option<Rectangle<i32, Logical>> {
        self.windows.get(&id).map(|w| w.geometry)
    }
}

/// Take the keyboard from whoever has it. Smithay reports no
/// `focus_changed` for this, so the focus trace is written here.
fn clear_keyboard_focus(
    state: &mut State,
    keyboard: &KeyboardHandle<State>,
    serial: smithay::utils::Serial,
) {
    if keyboard.current_focus().is_some() {
        crate::osk::trace_keyboard_focus(None);
    }
    keyboard.set_focus(state, None, serial);
}

/// Read the client's current title from the toplevel role data.
fn read_title(surface: &ToplevelSurface) -> Option<String> {
    with_states(surface.wl_surface(), |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .and_then(|data| data.lock().unwrap().title.clone())
    })
}

/// Read the client's current app id from the toplevel role data.
fn read_app_id(surface: &ToplevelSurface) -> Option<String> {
    with_states(surface.wl_surface(), |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .and_then(|data| data.lock().unwrap().app_id.clone())
    })
}

/// Whether the client marked this toplevel a modal dialog (xdg-dialog).
fn read_modal(surface: &ToplevelSurface) -> bool {
    with_states(surface.wl_surface(), |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .is_some_and(|data| data.lock().unwrap().modal)
    })
}

/// Read the client's transient parent from the toplevel role data.
fn read_parent(surface: &ToplevelSurface) -> Option<WlSurface> {
    with_states(surface.wl_surface(), |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .and_then(|data| data.lock().unwrap().parent.clone())
    })
}

fn contains(geometry: Rectangle<i32, Logical>, pos: Point<f64, Logical>) -> bool {
    let x = geometry.loc.x as f64;
    let y = geometry.loc.y as f64;
    pos.x >= x
        && pos.y >= y
        && pos.x < x + geometry.size.w as f64
        && pos.y < y + geometry.size.h as f64
}

/// The axes a finger or continuous scroll reported finished: libinput's
/// terminating zero, which Mutter turns into `ClutterScrollFinishFlags`
/// (`meta-seat-impl.c:2254-2277` `notify_continuous_axis`) and sends as
/// `wl_pointer.axis_stop` (`meta-wayland-pointer.c:927-967`). Clients
/// such as GTK end their scroll there (kinetic scrolling, the unlock
/// dialog's `ScrollGesture`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AxisStop {
    pub horizontal: bool,
    pub vertical: bool,
}

impl AxisStop {
    /// No axis stopped.
    pub const NONE: Self = Self {
        horizontal: false,
        vertical: false,
    };

    pub fn any(self) -> bool {
        self.horizontal || self.vertical
    }
}

/// Where a scroll came from: libinput's `LIBINPUT_EVENT_POINTER_SCROLL_*`
/// kind, which Mutter keeps as the `ClutterScrollSource` it sends as
/// `wl_pointer.axis_source` (`meta-wayland-pointer.c`
/// `handle_scroll_event`). The kind, not the size of a value, says
/// whether an amount is value120 or pixels: a high-resolution wheel's
/// fractions of a detent are wheel scrolling too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollSource {
    Wheel,
    Finger,
    Continuous,
}

impl ScrollSource {
    fn wl(self) -> smithay::backend::input::AxisSource {
        match self {
            Self::Wheel => smithay::backend::input::AxisSource::Wheel,
            Self::Finger => smithay::backend::input::AxisSource::Finger,
            Self::Continuous => smithay::backend::input::AxisSource::Continuous,
        }
    }
}

/// One scroll for [`WindowManager::pointer_axis`]: the fields of
/// [`ManagerInput::Axis`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scroll {
    pub horizontal: f64,
    pub vertical: f64,
    pub source: ScrollSource,
    pub inverted: bool,
    pub stop: AxisStop,
    pub time: u32,
}

/// Backend input event kinds this manager consumes from the runtime.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ManagerInput {
    Key {
        keycode: u32,
        pressed: bool,
        time: u32,
    },
    Motion {
        pos: Point<f64, Logical>,
        time: u32,
    },
    Button {
        button: u32,
        pressed: bool,
        time: u32,
    },
    /// A native relative device crossed the pressure threshold. Never
    /// constructed from absolute motion or accepted from remote clients.
    CornerPressure {
        pos: Point<f64, Logical>,
        time: u32,
    },
    /// Pointer axis (wheel / scroll) motion: value120 units for a
    /// [`ScrollSource::Wheel`] (120 per detent, fractions from
    /// high-resolution wheels), pixels for finger and continuous
    /// scrolling; whether the device scrolls naturally (`inverted`,
    /// `wl_pointer.axis_relative_direction`), and the axes a finger
    /// scroll finished on (`stop`).
    Axis {
        horizontal: f64,
        vertical: f64,
        source: ScrollSource,
        inverted: bool,
        stop: AxisStop,
        time: u32,
    },
    /// Raw pointer motion for relative-pointer clients (games, remote
    /// desktop); comes alongside `Motion` from devices that have it.
    RelativeMotion {
        delta: Point<f64, Logical>,
        delta_unaccel: Point<f64, Logical>,
        /// Microseconds, the protocol's precision.
        utime: u64,
    },
    /// Touchpad swipe gesture phases (#60). Swipes of three or more
    /// fingers are the shell's (overview, workspaces; see
    /// [`crate::touchpad_swipe`]); others reach the client.
    SwipeBegin {
        fingers: u32,
        time: u32,
    },
    SwipeUpdate {
        /// Accelerated, as clients receive it (pointer-gestures).
        delta: Point<f64, Logical>,
        /// Unaccelerated, as GNOME's swipe trackers read it
        /// (swipeTracker.js:142).
        delta_unaccel: Point<f64, Logical>,
        time: u32,
    },
    SwipeEnd {
        cancelled: bool,
        time: u32,
    },
    /// Touchpad pinch gesture phases, any finger count. GNOME 51's shell
    /// takes no pinch (its swipe trackers read only TOUCHPAD_SWIPE), so
    /// Mutter hands every pinch to the client under the pointer through
    /// pointer-gestures (meta-wayland-pointer.c:999-1001,
    /// meta-wayland-pointer-gesture-pinch.c).
    PinchBegin {
        fingers: u32,
        time: u32,
    },
    PinchUpdate {
        /// Motion of the fingers' centre since the last update.
        delta: Point<f64, Logical>,
        /// Scale against the begin (1.0 = unchanged).
        scale: f64,
        /// Degrees clockwise since the last update.
        rotation: f64,
        time: u32,
    },
    PinchEnd {
        cancelled: bool,
        time: u32,
    },
    /// Touchpad hold gesture phases (fingers resting without motion).
    /// The client under the pointer receives them, as from Mutter
    /// (meta-wayland-pointer-gesture-hold.c); GTK stops kinetic
    /// scrolling on a hold begin.
    HoldBegin {
        fingers: u32,
        time: u32,
    },
    HoldEnd {
        cancelled: bool,
        time: u32,
    },
    /// Touchscreen contacts (P-DS-04, #345), in logical coordinates:
    /// delivered as `wl_touch` to the surface under each point when it
    /// began, never as pointer events (Mutter emulates no pointer for
    /// Wayland clients). `slot` is the device's touch slot.
    TouchDown {
        slot: u32,
        pos: Point<f64, Logical>,
        time: u32,
    },
    TouchMotion {
        slot: u32,
        pos: Point<f64, Logical>,
        time: u32,
    },
    TouchUp {
        slot: u32,
        time: u32,
    },
    /// The end of one hardware frame of touch events (`wl_touch.frame`).
    TouchFrame {
        time: u32,
    },
    /// The device cancelled every contact (`wl_touch.cancel`).
    TouchCancel {
        time: u32,
    },
}

/// X11 keycodes are kernel evdev numbers plus 8; the winit backend
/// normalizes back to evdev in [`translate_input`] so every table in
/// this file stays in evdev keycodes on all backends.
pub const XKB_X11_OFFSET: u32 = 8;

/// Per-keypress modifier tracing is a proof aid, not a session log line:
/// stderr reaches the journal at warning priority through
/// gdm-wayland-session, where himachal's journal had every Super and
/// Shift press and release twice. Proofs that count Super releases set `TUNA_MODIFIER_TRACE`.
/// It also covers Alt, Ctrl and the cycle-chord near-miss.
static MODIFIER_TRACE: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| std::env::var_os("TUNA_MODIFIER_TRACE").is_some());

/// Per-window and per-overview focus transitions (`window N unmapped`,
/// `overview focus parked`/`restored`) are proof aids too: every
/// overview open and window close was a warning-priority journal line.
/// Proofs that read them set `TUNA_WINDOW_TRACE`.
static WINDOW_TRACE: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| std::env::var_os("TUNA_WINDOW_TRACE").is_some());

/// Overview trigger keycodes (evdev, 002 R1).
pub const SUPER_LEFT_KEYCODE: u32 = 125;
/// Space (evdev): Super+Space switches input source.
pub const SPACE_KEYCODE: u32 = 57;
pub const SUPER_RIGHT_KEYCODE: u32 = 126;
pub const ESCAPE_KEYCODE: u32 = 1;
/// Workspace keybindings (evdev): Super+PageUp/PageDown switches the
/// active workspace, holding Shift as well moves the focused window
/// and follows it.
pub const PAGE_UP_KEYCODE: u32 = 104;
pub const PAGE_DOWN_KEYCODE: u32 = 109;
pub const SHIFT_LEFT_KEYCODE: u32 = 42;
pub const SHIFT_RIGHT_KEYCODE: u32 = 54;
/// Alt-Tab switcher keybindings (evdev): Tab while Alt is held steps
/// the shell switcher (Shift+Tab steps back), Alt release commits,
/// Escape cancels. The Tab press is consumed; Alt press/release still
/// reach clients so app modifiers never stick.
pub const TAB_KEYCODE: u32 = 15;
pub const ALT_LEFT_KEYCODE: u32 = 56;
pub const ALT_RIGHT_KEYCODE: u32 = 100;
/// Window-action keybindings (evdev, GNOME shape): Super+Up maximizes,
/// Super+Down restores, Super+Left/Right tiles that half (repeat
/// toggles back to floating). Presses are consumed.
pub const ARROW_UP_KEYCODE: u32 = 103;
pub const ARROW_DOWN_KEYCODE: u32 = 108;
pub const ARROW_LEFT_KEYCODE: u32 = 105;
pub const ARROW_RIGHT_KEYCODE: u32 = 106;
/// Close-window keybinding (evdev, GNOME shape): Alt+F4 asks the
/// focused client to close (polite `close` request; the client unmaps
/// itself). The press is consumed; releases still reach clients.
pub const F4_KEYCODE: u32 = 62;
/// Session-mode toggle key (evdev): Super+Shift+T flips the whole
/// session between floating and strip modes. The press is consumed;
/// the release still reaches clients.
pub const T_KEYCODE: u32 = 20;
/// GNOME's `switch-group` key (Above_Tab: the key above Tab, evdev
/// KEY_GRAVE) and the keys the open switcher acts on.
pub const GRAVE_KEYCODE: u32 = 41;
pub const Q_KEYCODE: u32 = 16;
pub const W_KEYCODE: u32 = 17;
pub const CTRL_LEFT_KEYCODE: u32 = 29;
pub const CTRL_RIGHT_KEYCODE: u32 = 97;

/// Strip preset-cycle key (evdev): Super+R steps the focused column
/// forward through the width presets, Super+Alt+R backward; with Shift
/// the focused window through the height presets. Only consumed in scroll
/// mode; in gnome mode the press reaches clients exactly as before (no R
/// binding exists today).
pub const R_KEYCODE: u32 = 19;
/// evdev KEY_H: Super+H hides the focused window (GNOME's minimize).
pub const H_KEYCODE: u32 = 35;
/// evdev KEY_F / KEY_C: in strip mode Super+F toggles the focused
/// column's full width (niri `maximize-column`) and Super+C centers it
/// (niri `center-column`). GNOME 51 binds neither.
pub const F_KEYCODE: u32 = 33;
/// Scroll mode's other PaperWM chord keys (evdev).
pub const MINUS_KEYCODE: u32 = 12;
pub const EQUAL_KEYCODE: u32 = 13;
pub const BACKSPACE_KEYCODE: u32 = 14;
pub const I_KEYCODE: u32 = 23;
pub const O_KEYCODE: u32 = 24;
pub const HOME_KEYCODE: u32 = 102;
pub const END_KEYCODE: u32 = 107;
pub const C_KEYCODE: u32 = 46;
/// evdev KEY_B: in strip mode Super+Ctrl+B hides or shows the top bar
/// (PaperWM's `toggle-top-and-position-bar`). GNOME 51 does not bind it.
pub const B_KEYCODE: u32 = 48;
/// evdev KEY_LEFTBRACE / KEY_RIGHTBRACE: in strip mode Super+[ and Super+]
/// drift the view (PaperWM `drift-left/right`); with Shift they consume or
/// expel (niri `consume-or-expel-window-left/right`).
pub const LEFT_BRACE_KEYCODE: u32 = 26;
pub const RIGHT_BRACE_KEYCODE: u32 = 27;
/// evdev KEY_COMMA / KEY_DOT: in strip mode Super+, and Super+. focus the
/// column on that side (PaperWM `switch-previous/next`); with Shift or Ctrl
/// they move it.
pub const COMMA_KEYCODE: u32 = 51;
pub const DOT_KEYCODE: u32 = 52;
/// Top inset of the maximized/tiled work area: the shell panel strip.
/// Derived from [`PANEL_HEIGHT`] (the compositor↔shell contract).
pub const WORK_AREA_TOP: i32 = PANEL_HEIGHT as i32;
/// Hot-corner trigger region in logical pixels from the top-left.
pub const HOT_CORNER_PX: f64 = 8.0;
/// Activities-strip trigger height: the top strip the panel owns.
/// Derived from [`PANEL_HEIGHT`] (the compositor↔shell contract).
pub const ACTIVITIES_STRIP_PX: f64 = PANEL_HEIGHT as f64;
/// Activities-strip trigger width: only presses on the Activities
/// control at the strip's left end toggle the overview, as in GNOME.
/// Clicks on the clock, indicators, or tray belong to the shell. A shell
/// that reports where it drew Activities (`SetActivitiesBounds`, control
/// 0.78) replaces this span with the button's own.
pub const ACTIVITIES_WIDTH_PX: f64 = 96.0;

/// What an input event means for the overview (002 R1), decided purely
/// from the event plus the current intent and pointer height. The
/// runtime applies the action to the hub and still forwards the event,
/// except Escape-closes which it consumes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerAction {
    /// No overview meaning; normal routing.
    None,
    /// Flip the overview intent.
    Toggle,
    /// Open the overview.
    Open,
    /// Start the launcher a lone Super tap was set to (`super_tap_action`).
    Launcher,
}

/// Read-only queries on the seat keymap. smithay's `Xkb::keymap` is
/// unsafe because a ref-count of the keymap must not outlive the `Xkb`;
/// the view borrows it no longer than the `Xkb` and hands out queries
/// only, never the keymap or a clone of it.
struct KeymapView<'a>(&'a xkb::Keymap);

impl<'a> KeymapView<'a> {
    fn of(xkb: &'a smithay::input::keyboard::Xkb) -> Self {
        // SAFETY: the reference lives no longer than `xkb`, and nothing
        // in this view can clone the keymap or let it escape.
        Self(unsafe { xkb.keymap() })
    }

    /// The keymap as XKB_TEXT_V1: an owned copy of its text.
    fn text(&self) -> String {
        self.0.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1)
    }

    /// The keymap's lowest and highest raw keycodes.
    fn keycode_range(&self) -> (u32, u32) {
        (self.0.min_keycode().raw(), self.0.max_keycode().raw())
    }

    fn syms_by_level(&self, key: Keycode, layout: u32, level: u32) -> &'a [xkb::Keysym] {
        self.0.key_get_syms_by_level(key, layout, level)
    }

    fn num_levels(&self, key: Keycode, layout: u32) -> u32 {
        self.0.num_levels_for_key(key, layout)
    }

    /// The keysym `key` gives on `layout` under `mods`, as the seat's own
    /// state would: asked of a state that lives for this query only, so
    /// its ref-count of the keymap does not escape the view either.
    fn modified_sym(&self, key: Keycode, layout: u32, mods: &SerializedMods) -> xkb::Keysym {
        let mut state = xkb::State::new(self.0);
        state.update_mask(mods.depressed, mods.latched, mods.locked, 0, 0, layout);
        state.key_get_one_sym(key)
    }

    /// Whether `layout` types every letter from a to z unmodified.
    fn has_latin_letters(&self, layout: u32) -> bool {
        let (min, max) = self.keycode_range();
        let mut letters = 0u32;
        for key in min..=max {
            for sym in self.syms_by_level(key.into(), layout, 0) {
                if let Some(c @ 'a'..='z') = sym.key_char() {
                    letters |= 1 << (c as u32 - 'a' as u32);
                }
            }
        }
        letters.count_ones() == 26
    }
}

/// Every evdev keycode of the seat's keymap with the level-one keysyms it
/// produces in any layout, for resolving the overlay key. Empty without a
/// seat keyboard.
pub fn keymap_keysyms(state: &mut State) -> Vec<(u32, Vec<u32>)> {
    let Some(keyboard) = state.seat.get_keyboard() else {
        return Vec::new();
    };
    keyboard.with_xkb_state(state, |context| {
        let Ok(xkb) = context.xkb().lock() else {
            return Vec::new();
        };
        let (min, max) = KeymapView::of(&xkb).keycode_range();
        (min.max(XKB_X11_OFFSET)..=max)
            .filter_map(|code| {
                let syms: Vec<u32> = xkb
                    .layouts()
                    .flat_map(|layout| {
                        xkb.raw_syms_for_key_in_layout(code.into(), layout)
                            .iter()
                            .map(|sym| sym.raw())
                    })
                    .collect();
                (!syms.is_empty()).then(|| (code - XKB_X11_OFFSET, syms))
            })
            .collect()
    })
}

/// Tap-detecting overview trigger state: a lone overlay-key press+release
/// toggles, while any other input in between cancels the tap so client
/// Super-combos keep working. Hot corner and Activities strip open.
#[derive(Debug)]
pub struct TriggerState {
    super_armed: bool,
    /// GNOME's `enable-hot-corners` off (default on, as in GNOME).
    hot_corner_off: bool,
    right_to_left: bool,
    pressure_only: bool,
    client_drag: bool,
    /// The Activities button's span on the primary panel, in logical
    /// pixels from its leading edge.
    activities_start: f64,
    activities_width: f64,
    /// `org.gnome.mutter overlay-key`, as last parsed.
    overlay: OverlayKey,
    /// The evdev keycodes producing it in the current keymap.
    overlay_keycodes: Vec<u32>,
    /// What a lone tap of it does.
    tap: SuperTapChoice,
}

impl Default for TriggerState {
    fn default() -> Self {
        Self {
            super_armed: false,
            hot_corner_off: false,
            right_to_left: false,
            pressure_only: false,
            client_drag: false,
            activities_start: 0.0,
            activities_width: ACTIVITIES_WIDTH_PX,
            overlay: OverlayKey::default(),
            // Super_L and Super_R in every evdev keymap.
            overlay_keycodes: vec![SUPER_LEFT_KEYCODE, SUPER_RIGHT_KEYCODE],
            tap: SuperTapChoice::default(),
        }
    }
}

/// `org.gnome.mutter overlay-key` parsed as mutter 51's
/// `parse_special_key` does (`src/core/prefs.c:1474-1526`): the value as
/// one accelerator, else `<value>_L` and `<value>_R` (so `Super` is both
/// Super keys); an empty value or `disabled` binds nothing. Modifiers are
/// dropped (`combos[i].modifiers = 0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayKey {
    /// Keysyms that trigger.
    keysyms: Vec<u32>,
    /// Raw `0x..` X keycodes that trigger, as evdev codes.
    keycodes: Vec<u32>,
}

impl Default for OverlayKey {
    /// Mutter 51's default `Super`.
    fn default() -> Self {
        Self {
            keysyms: vec![xkb::keysyms::KEY_Super_L, xkb::keysyms::KEY_Super_R],
            keycodes: Vec::new(),
        }
    }
}

impl OverlayKey {
    /// `parse_special_key`; `None` when the value does not parse, which
    /// mutter answers by keeping the previous key.
    pub fn parse(value: &str) -> Option<Self> {
        let mut key = Self {
            keysyms: Vec::new(),
            keycodes: Vec::new(),
        };
        if let Some(combo) = parse_accelerator(value) {
            key.push(combo);
            return Some(key);
        }
        key.push(parse_accelerator(&format!("{value}_L"))?);
        key.push(parse_accelerator(&format!("{value}_R"))?);
        Some(key)
    }

    fn push(&mut self, (keysym, keycode): (u32, u32)) {
        if keysym != 0 {
            self.keysyms.push(keysym);
        }
        // X keycodes are evdev + 8.
        if keycode >= 8 {
            self.keycodes.push(keycode - 8);
        }
    }
}

/// mutter 51 `meta_parse_accelerator` (`src/core/meta-accel-parse.c:177-338`)
/// reduced to what the overlay key keeps: `(keysym, X keycode)`, `(0, 0)`
/// for an empty or `disabled` value, `None` when it does not parse.
/// `<...>` modifier groups are skipped; the key name is a `0x..` keycode
/// or a keysym name matched without case, with mutter's `XF86` retry.
fn parse_accelerator(accel: &str) -> Option<(u32, u32)> {
    if accel.is_empty() || accel == "disabled" {
        return Some((0, 0));
    }
    // xkbcommon's helper panics on embedded NUL.
    if accel.contains('\0') {
        return None;
    }
    let mut rest = accel;
    while let Some(group) = rest.strip_prefix('<') {
        rest = match group.find('>') {
            Some(end) => &group[end + 1..],
            None => "",
        };
    }
    if rest.is_empty() {
        return Some((0, 0));
    }
    let bytes = rest.as_bytes();
    if bytes.len() >= 4
        && bytes[0] == b'0'
        && bytes[1] == b'x'
        && bytes[2].is_ascii_hexdigit()
        && bytes[3].is_ascii_hexdigit()
    {
        let digits: String = rest[2..]
            .chars()
            .take_while(char::is_ascii_hexdigit)
            .collect();
        return Some((0, u32::from_str_radix(&digits, 16).unwrap_or(0)));
    }
    let lookup = |name: &str| xkb::keysym_from_name(name, xkb::KEYSYM_CASE_INSENSITIVE).raw();
    match lookup(rest) {
        0 => match lookup(&format!("XF86{rest}")) {
            0 => None,
            keysym => Some((keysym, 0)),
        },
        keysym => Some((keysym, 0)),
    }
}

impl TriggerState {
    /// Drop a pending Super tap when a modal owner or inhibitor takes input.
    pub fn cancel(&mut self) {
        self.super_armed = false;
    }

    /// Native seats use physical relative barrier pressure, not hover.
    pub fn set_pressure_only(&mut self, enabled: bool) {
        self.pressure_only = enabled;
    }

    /// Whether a client's drag-and-drop is under way. The drag holds the
    /// pointer, which presses against no barrier, so GNOME's hot corner
    /// answers the hover itself (layout.js `HotCorner.handleDragOver`):
    /// it opens on hover even where physical pressure is required
    /// otherwise.
    pub fn set_client_drag(&mut self, active: bool) {
        self.client_drag = active;
    }

    /// Follow GNOME's `enable-hot-corners`.
    pub fn set_hot_corner(&mut self, enabled: bool) {
        self.hot_corner_off = !enabled;
    }

    /// Follow the shell's default text direction, including live updates.
    pub fn set_right_to_left(&mut self, right_to_left: bool) {
        self.right_to_left = right_to_left;
    }

    /// Where the shell drew Activities (`SetActivitiesBounds`): an
    /// extension's menu may sit ahead of it, and presses on that menu are
    /// the shell's, not the overview's.
    pub fn set_activities_bounds(&mut self, start: u32, width: u32) {
        self.activities_start = f64::from(start);
        self.activities_width = f64::from(width);
    }

    /// Follow `org.gnome.mutter overlay-key` live and resolve it against
    /// `keymap`, each evdev keycode with the keysyms it produces in any
    /// layout (mutter re-resolves its overlay combo on every keymap
    /// change). A value that does not parse keeps the previous key, as in
    /// mutter; an empty `keymap` (no seat keyboard yet) keeps the
    /// resolved keycodes.
    pub fn set_overlay_key(
        &mut self,
        value: &str,
        keymap: impl IntoIterator<Item = (u32, Vec<u32>)>,
    ) {
        if let Some(key) = OverlayKey::parse(value) {
            self.overlay = key;
        }
        let mut codes = self.overlay.keycodes.clone();
        let mut seen_keymap = false;
        for (code, syms) in keymap {
            seen_keymap = true;
            if syms.iter().any(|sym| self.overlay.keysyms.contains(sym)) && !codes.contains(&code) {
                codes.push(code);
            }
        }
        if seen_keymap {
            codes.sort_unstable();
            if codes != self.overlay_keycodes {
                self.super_armed = false;
            }
            self.overlay_keycodes = codes;
        }
    }

    /// Choose what a lone tap of the overlay key does; a tap in progress
    /// is dropped so the change is not half applied.
    pub fn set_tap_action(&mut self, tap: SuperTapChoice) {
        if tap != self.tap {
            self.super_armed = false;
        }
        self.tap = tap;
    }

    /// What a lone tap of the overlay key does now.
    pub fn tap_action(&self) -> SuperTapChoice {
        self.tap
    }

    /// The evdev keycodes that toggle the overview on a lone tap.
    pub fn overlay_keycodes(&self) -> &[u32] {
        &self.overlay_keycodes
    }

    /// Decide the overview action for one input event. `overview_open`
    /// is the hub intent; `pointer` is the last known pointer position
    /// for strip clicks (buttons carry no position).
    pub fn feed(
        &mut self,
        input: &ManagerInput,
        overview_open: bool,
        pointer: Point<f64, Logical>,
    ) -> TriggerAction {
        let corner = match input {
            ManagerInput::Motion { pos, .. } => Some(*pos),
            ManagerInput::TouchMotion { pos, .. } if self.client_drag => Some(*pos),
            _ => None,
        }
        .is_some_and(|pos| {
            (0.0..HOT_CORNER_PX).contains(&pos.x) && (0.0..HOT_CORNER_PX).contains(&pos.y)
        });
        let pointer = match *input {
            ManagerInput::TouchDown { pos, .. } => pos,
            _ => pointer,
        };
        let strip = (0.0..ACTIVITIES_STRIP_PX).contains(&pointer.y)
            && (self.activities_start..self.activities_start + self.activities_width)
                .contains(&pointer.x);
        self.feed_regions(input, overview_open, corner, strip)
    }

    /// Decide against the current logical output layout. GNOME 51 always
    /// offers the primary corner; a secondary corner is eligible only when
    /// no other output contains GNOME's direction-dependent approach probes.
    /// The Activities strip belongs to the primary panel. Geometry is borrowed, never cached.
    pub fn feed_on_outputs(
        &mut self,
        input: &ManagerInput,
        overview_open: bool,
        pointer: Point<f64, Logical>,
        outputs: impl Iterator<Item = (Rectangle<i32, Logical>, bool)> + Clone,
    ) -> TriggerAction {
        // A touch begins where it lands, not where the pointer is.
        let pointer = match *input {
            ManagerInput::TouchDown { pos, .. } => pos,
            _ => pointer,
        };
        let outputs = outputs
            .filter(|(rect, _)| rect.size.w > 0 && rect.size.h > 0)
            .enumerate();
        let in_region = |pos: Point<f64, Logical>,
                         rect: Rectangle<i32, Logical>,
                         w: f64,
                         h: f64| { self.in_region(pos, rect, w, h) };
        let corner_pos = match input {
            ManagerInput::Motion { pos, .. } => Some(*pos),
            ManagerInput::TouchMotion { pos, .. } if self.client_drag => Some(*pos),
            _ => None,
        };
        let corner = corner_pos.is_some_and(|pos| {
            outputs.clone().any(|(index, (rect, primary))| {
                if !in_region(pos, rect, HOT_CORNER_PX, HOT_CORNER_PX) {
                    return false;
                }
                // GNOME Shell 51 layout.js's exact secondary approach probes.
                let corner_x = f64::from(rect.loc.x)
                    + if self.right_to_left {
                        f64::from(rect.size.w)
                    } else {
                        0.0
                    };
                let beside_x = f64::from(rect.loc.x) + if self.right_to_left { 1.0 } else { -1.0 };
                let beside: Point<f64, Logical> = (beside_x, f64::from(rect.loc.y)).into();
                let above: Point<f64, Logical> = (corner_x, f64::from(rect.loc.y) - 1.0).into();
                primary
                    || !outputs.clone().any(|(other_index, (other, _))| {
                        other_index != index
                            && (other.to_f64().contains(beside) || other.to_f64().contains(above))
                    })
            })
        });
        let strip = outputs
            .clone()
            .any(|(_, (rect, primary))| primary && self.in_activities(pointer, rect));
        self.feed_regions(input, overview_open, corner, strip)
    }

    /// Whether `pointer` is on the primary output's Activities control
    /// (the strip's left end, mirrored in right-to-left): where a client
    /// drag held for a moment opens the overview (panel.js
    /// `ActivitiesButton.handleDragOver`).
    pub fn activities_at(
        &self,
        pointer: Point<f64, Logical>,
        outputs: impl Iterator<Item = (Rectangle<i32, Logical>, bool)>,
    ) -> bool {
        outputs
            .filter(|(rect, _)| rect.size.w > 0 && rect.size.h > 0)
            .any(|(rect, primary)| {
                // The hot corner sits above the button: a drag in it opens
                // the overview there and is not a rest on the button, which
                // would close what the corner just opened.
                let corner = !self.hot_corner_off
                    && self.in_region(pointer, rect, HOT_CORNER_PX, HOT_CORNER_PX);
                primary && !corner && self.in_activities(pointer, rect)
            })
    }

    /// `pos` within the `w` x `h` region at `rect`'s top-left corner
    /// (top-right in right-to-left).
    fn in_region(
        &self,
        pos: Point<f64, Logical>,
        rect: Rectangle<i32, Logical>,
        w: f64,
        h: f64,
    ) -> bool {
        self.in_span(pos, rect, 0.0, w, h)
    }

    /// `pos` on the Activities button of the panel along `rect`'s top.
    fn in_activities(&self, pos: Point<f64, Logical>, rect: Rectangle<i32, Logical>) -> bool {
        self.in_span(
            pos,
            rect,
            self.activities_start,
            self.activities_width,
            ACTIVITIES_STRIP_PX,
        )
    }

    /// `pos` within the `w` x `h` region `start` pixels in from `rect`'s
    /// top-left corner (top-right in right-to-left).
    fn in_span(
        &self,
        pos: Point<f64, Logical>,
        rect: Rectangle<i32, Logical>,
        start: f64,
        w: f64,
        h: f64,
    ) -> bool {
        let x = if self.right_to_left {
            f64::from(rect.loc.x) + f64::from(rect.size.w) - pos.x
        } else {
            pos.x - f64::from(rect.loc.x)
        };
        let y = pos.y - f64::from(rect.loc.y);
        let end = (start + w).min(f64::from(rect.size.w));
        let within_x = if self.right_to_left {
            x > start && x <= end
        } else {
            (start..end).contains(&x)
        };
        within_x && (0.0..h.min(f64::from(rect.size.h))).contains(&y)
    }

    fn feed_regions(
        &mut self,
        input: &ManagerInput,
        overview_open: bool,
        corner: bool,
        strip: bool,
    ) -> TriggerAction {
        match *input {
            ManagerInput::Key {
                keycode, pressed, ..
            } if self.overlay_keycodes.contains(&keycode) => {
                if pressed {
                    self.super_armed = true;
                    TriggerAction::None
                } else if self.super_armed {
                    self.super_armed = false;
                    match self.tap {
                        SuperTapChoice::Overview => TriggerAction::Toggle,
                        SuperTapChoice::Switchblade => TriggerAction::Launcher,
                    }
                } else {
                    TriggerAction::None
                }
            }
            ManagerInput::Motion { .. } => {
                self.super_armed = false;
                let hover_opens = !self.pressure_only || self.client_drag;
                if hover_opens && !self.hot_corner_off && !overview_open && corner {
                    TriggerAction::Open
                } else {
                    TriggerAction::None
                }
            }
            ManagerInput::Button { pressed, .. } => {
                self.super_armed = false;
                if pressed && strip {
                    TriggerAction::Toggle
                } else {
                    TriggerAction::None
                }
            }
            ManagerInput::Key { .. } => {
                self.super_armed = false;
                TriggerAction::None
            }
            ManagerInput::Axis { .. } => {
                self.super_armed = false;
                TriggerAction::None
            }
            ManagerInput::CornerPressure { .. } => {
                self.super_armed = false;
                // A client drag's hover already opened the overview as the
                // pointer reached the corner; the pressure that follows it
                // must not toggle it shut (GNOME's `shouldToggleByCornerOrButton`
                // holds the same corner's second activation off).
                if self.hot_corner_off || (self.client_drag && overview_open) {
                    TriggerAction::None
                } else {
                    TriggerAction::Toggle
                }
            }
            // A touch begin acts as the primary press it is for focus.
            ManagerInput::TouchDown { .. } => {
                self.super_armed = false;
                if strip {
                    TriggerAction::Toggle
                } else {
                    TriggerAction::None
                }
            }
            ManagerInput::TouchMotion { .. } => {
                if self.client_drag && !self.hot_corner_off && !overview_open && corner {
                    self.super_armed = false;
                    TriggerAction::Open
                } else {
                    TriggerAction::None
                }
            }
            ManagerInput::RelativeMotion { .. }
            | ManagerInput::SwipeBegin { .. }
            | ManagerInput::SwipeUpdate { .. }
            | ManagerInput::SwipeEnd { .. }
            | ManagerInput::PinchBegin { .. }
            | ManagerInput::PinchUpdate { .. }
            | ManagerInput::PinchEnd { .. }
            | ManagerInput::HoldBegin { .. }
            | ManagerInput::HoldEnd { .. }
            | ManagerInput::TouchUp { .. }
            | ManagerInput::TouchFrame { .. }
            | ManagerInput::TouchCancel { .. } => TriggerAction::None,
        }
    }
}

impl WindowManager {
    /// GNOME's keyboard settings on the seat (#60): the input sources as
    /// one xkb keymap (layouts in order, cycled with Super+Space) and the
    /// repeat delay and rate. A keymap xkb cannot compile is refused and
    /// the current one stays.
    pub fn apply_keyboard_settings(
        &mut self,
        state: &mut State,
        settings: &tuna_shell_control::InputSettings,
    ) {
        let Some(keyboard) = self.keyboard.clone() else {
            return;
        };
        self.remote_keymap.user = Some(settings.clone());
        // A remote session's `lock-keymap` holds the seat: the settings
        // wait for it to be released.
        if self
            .remote_keymap
            .held
            .as_ref()
            .is_some_and(|held| held.locked)
        {
            self.apply_keyboard_repeat(settings);
            return;
        }
        let remote_layout = self.remote_keymap.held.as_ref().map(|held| held.layout);
        let config = XkbConfig {
            layout: &settings.xkb_layout,
            variant: &settings.xkb_variant,
            model: &settings.xkb_model,
            options: (!settings.xkb_options.is_empty()).then(|| settings.xkb_options.clone()),
            ..XkbConfig::default()
        };
        // A toggle the shell has not heard of stays to be reported.
        let toggled = remote_layout.is_none()
            && self
                .locked_layout(state)
                .is_some_and(|(locked, _)| locked != self.shell_layout);
        // Num Lock, Caps Lock and the active input source survive the new
        // keymap, as mutter keeps them; the shell's input-source manager
        // relies on the layout staying put (#346).
        // A model the installed rules lack must not cost the user their
        // layouts: retry with xkbcommon's default model.
        let mut result = keyboard.set_xkb_config_keeping_locks(state, config.clone());
        if result.is_err() && !settings.xkb_model.is_empty() {
            eprintln!(
                "tuna-compositor: keyboard model {} refused, using the default",
                settings.xkb_model
            );
            result = keyboard.set_xkb_config_keeping_locks(
                state,
                XkbConfig {
                    model: "",
                    ..config
                },
            );
        }
        if let Err(e) = result {
            eprintln!(
                "tuna-compositor: keymap {}({}) refused: {e:?}",
                settings.xkb_layout, settings.xkb_variant
            );
        } else {
            self.keymap_generation = self.keymap_generation.wrapping_add(1);
            // An unlocked remote keymap gives way to the user's settings.
            self.remote_keymap.held = None;
            if let Some(layout) = remote_layout {
                self.restore_keymap_layout(state, layout);
            } else if !toggled {
                if let Some((locked, _)) = self.locked_layout(state) {
                    self.shell_layout = locked;
                }
            }
        }
        self.apply_keyboard_repeat(settings);
    }

    /// Repeat preferences can change without replacing the active keymap.
    pub fn apply_keyboard_repeat(&mut self, settings: &tuna_shell_control::InputSettings) {
        let Some(keyboard) = self.keyboard.clone() else {
            return;
        };
        let rate = if settings.repeat && settings.repeat_interval_ms > 0 {
            (1000 / settings.repeat_interval_ms).max(1) as i32
        } else {
            0
        };
        keyboard.change_repeat_info(rate, settings.repeat_delay_ms as i32);
        self.repeat = (rate, settings.repeat_delay_ms as i32);
    }

    /// Lock or unlock Num Lock, telling the focused client (mutter's
    /// `meta_seat_impl_set_keyboard_numlock_in_impl`).
    pub fn set_num_lock(&mut self, state: &mut State, on: bool) {
        if let Some(keyboard) = self.keyboard.clone() {
            keyboard.with_xkb_state(state, |mut context| {
                context.set_modifier_locked(smithay::input::keyboard::xkb::MOD_NAME_NUM, on);
            });
        }
    }

    pub fn take_input_source_switches(&mut self) -> Vec<bool> {
        std::mem::take(&mut self.input_source_switches)
    }

    /// The next (or previous) input source, as the shell's rebindable
    /// `switch-input-source` keys ask.
    pub fn switch_input_source(&mut self, state: &mut State, backward: bool) {
        // The user takes the keymap back from a remote session, unless it
        // holds `lock-keymap`.
        if let Some(held) = &self.remote_keymap.held {
            if held.locked {
                return;
            }
            self.release_remote_keymap(state, None);
        }
        if let Some(keyboard) = self.keyboard.clone() {
            keyboard.with_xkb_state(state, |mut context| {
                if backward {
                    context.cycle_prev_layout();
                } else {
                    context.cycle_next_layout();
                }
            });
        }
    }

    /// The seat keymap's locked layout and how many layouts it has. Locked,
    /// not effective: a group held or latched for a moment does not count.
    fn locked_layout(&self, state: &mut State) -> Option<(u32, u32)> {
        let keyboard = self.keyboard.clone()?;
        keyboard.with_xkb_state(state, |context| {
            let xkb = context.xkb().lock().ok()?;
            Some((xkb.locked_layout().0, xkb.layouts().count() as u32))
        })
    }

    /// Whether [`Self::set_input_source`] would lock another layout.
    pub fn input_source_differs(&self, state: &mut State, index: u32) -> bool {
        if let Some(held) = &self.remote_keymap.held {
            return !held.locked && index != held.layout;
        }
        self.locked_layout(state)
            .is_some_and(|(locked, layouts)| index < layouts && index != locked)
    }

    /// Lock layout `index`, as the shell's `SetInputSource` asks. One the
    /// keymap does not have changes nothing.
    pub fn set_input_source(&mut self, state: &mut State, index: u32) {
        // Under a remote keymap this names one of the user's sources. The
        // shell repeats its current one freely; another takes the keymap
        // back, or waits for `lock-keymap` to be released.
        if let Some(held) = &mut self.remote_keymap.held {
            if index != held.layout {
                held.layout = index;
                if !held.locked {
                    self.release_remote_keymap(state, None);
                }
            }
            return;
        }
        let Some((_, layouts)) = self.locked_layout(state) else {
            return;
        };
        if index >= layouts {
            return;
        }
        if let Some(keyboard) = self.keyboard.clone() {
            keyboard.with_xkb_state(state, |mut context| {
                context.set_layout(smithay::input::keyboard::Layout(index));
            });
        }
        self.shell_layout = index;
    }

    /// The locked layout, once, when something other than a shell command
    /// or a keymap reload changed it: an XKB group toggle such as
    /// `grp:caps_toggle`, or the built-in Super+Space.
    pub fn take_input_source_change(&mut self, state: &mut State) -> Option<u32> {
        // A remote keymap's layouts are not the user's input sources.
        if self.remote_keymap.held.is_some() {
            return None;
        }
        let (locked, _) = self.locked_layout(state)?;
        (std::mem::replace(&mut self.shell_layout, locked) != locked).then_some(locked)
    }

    /// Whether a shell has taken GNOME's window-manager keys
    /// (org.gnome.desktop.wm.keybindings) by grabbing accelerators: the
    /// compositor's built-in defaults for them then stand aside, so
    /// rebound keys win and unbound ones reach clients.
    fn shell_owns_wm_keys(&self) -> bool {
        !self.accelerators.installed().is_empty()
    }

    /// Active layout and repeat, for the state file.
    pub fn keyboard_summary(&self, state: &mut State) -> serde_json::Value {
        let Some(keyboard) = self.keyboard.clone() else {
            return serde_json::Value::Null;
        };
        let (layout, layouts) = keyboard.with_xkb_state(state, |context| {
            let xkb = context.xkb().lock().expect("xkb lock");
            let names: Vec<String> = xkb
                .layouts()
                .map(|l| xkb.layout_name(l).to_owned())
                .collect();
            (xkb.layout_name(xkb.active_layout()).to_owned(), names)
        });
        serde_json::json!({
            "layout": layout,
            "layouts": layouts,
            "repeat_rate": self.repeat.0,
            "repeat_delay": self.repeat.1,
            "num_lock": keyboard.modifier_state().num_lock,
            // Bumped per applied keymap, so a proof can wait for a reload
            // before pressing a lock key (a reload between a lock key's
            // press and release keeps the lock, as in mutter).
            "keymap_generation": self.keymap_generation,
        })
    }

    /// Dispatch one backend input event into focus and delivery.
    /// Super+PageUp/PageDown switches workspace (with Shift: moves the
    /// focused window and follows it); those presses are consumed, all
    /// other keys — modifiers included — still reach clients.
    /// Alt-Tab drives the shell switcher: Tab events while Alt is held
    /// never reach clients (taps queue `Step`, Shift reverses,
    /// releases are swallowed), Alt release queues `Commit`, Escape
    /// queues `Cancel`; the Alt/Escape releases still reach clients.
    /// Alt+F4 asks the focused client to close (an open switcher takes
    /// the F4 for itself); its press is consumed too.
    pub fn on_input(&mut self, state: &mut State, input: ManagerInput) {
        if self.discard_quarantined_key_input(state, &input) {
            return;
        }
        // A press acts on the window the strip navigation selected.
        if matches!(
            input,
            ManagerInput::Button { pressed: true, .. } | ManagerInput::TouchDown { .. }
        ) {
            self.strip_drift = None;
            self.commit_strip_preview(state);
        }
        match input {
            ManagerInput::Key {
                keycode,
                pressed,
                time,
            } => {
                self.note_modifiers(&input);
                // Exclusive shell overlays own their navigation chords. Normal
                // workspace/window/switcher shortcuts must not steal Alt arrows.
                // Explicit popup-mode system accelerators still run below.
                if crate::layer::exclusive_popup_keyboard_layer(state).is_some() {
                    if pressed || !self.switcher.take_swallowed(keycode) {
                        self.keyboard_key(state, keycode, pressed, time);
                    }
                    return;
                }
                if !self.strip_preview.is_empty()
                    && self.strip_preview_key(state, keycode, pressed, time)
                {
                    return;
                }
                if !self.switcher.is_open() && state.shortcuts_inhibited() {
                    self.inhibited_key(state, keycode, pressed, time);
                    return;
                }
                let modifier = is_modifier(keycode);
                if !pressed && self.switcher.take_swallowed(keycode) {
                    // The switcher took the press: the release too.
                } else if let Some((kind, opener)) = self.switcher_chord(state, keycode, pressed) {
                    // One of the shell's switcher chords. The press and
                    // its release stay invisible to apps. One bound to a
                    // strip navigation key ends the navigation.
                    self.commit_strip_preview(state);
                    self.switcher.press_chord(keycode, kind, opener);
                } else if pressed
                    && keycode == GRAVE_KEYCODE
                    && !self.switcher.has_shell_keys()
                    && (self.switcher.is_open()
                        || self.modifiers.alt_held()
                        || self.modifiers.super_held())
                {
                    // GNOME's switch-group (Alt+Above_Tab): the selected
                    // app's windows, opening the switcher when closed.
                    self.switcher.swallow(keycode);
                    self.switcher.step_group(
                        builtin_opener(self.modifiers.alt_held()),
                        !self.modifiers.shift_held(),
                    );
                } else if pressed
                    && self.switcher.is_open()
                    && !modifier
                    && (keycode != TAB_KEYCODE || self.switcher.has_shell_keys())
                    && keycode != ESCAPE_KEYCODE
                {
                    // GNOME's switcher holds the keyboard: arrows, Q, W
                    // and F4 act on it, every other key goes nowhere.
                    self.switcher.press_key(keycode);
                } else if keycode == SPACE_KEYCODE
                    && self.modifiers.super_held()
                    && !self.shell_owns_wm_keys()
                {
                    // GNOME's next input source; press and release stay
                    // with the compositor.
                    if pressed {
                        self.switcher.swallow(keycode);
                        self.input_source_switches.push(false);
                    }
                } else if keycode == TAB_KEYCODE
                    && !self.switcher.has_shell_keys()
                    && (self.modifiers.alt_held() || self.modifiers.super_held())
                {
                    // Alt+Tab and Super+Tab (GNOME's switch-applications
                    // defaults). The whole chord stays invisible to apps:
                    // taps queue steps, releases are swallowed (an app
                    // that never saw the press must not see the release
                    // either).
                    if pressed {
                        // Released, the opening modifier commits.
                        self.switcher.step(
                            builtin_opener(self.modifiers.alt_held()),
                            !self.modifiers.shift_held(),
                        );
                    }
                } else if keycode == F4_KEYCODE
                    && self.modifiers.alt_held()
                    && !self.shell_owns_wm_keys()
                {
                    // Alt+F4 closes the focused window politely. An open
                    // switcher cancels with it: committing onto a window
                    // the user just closed would surprise. Press and
                    // release both stay invisible: a client that never
                    // saw the press must not see the release either.
                    if pressed {
                        self.switcher.cancel();
                        self.close_focused();
                    }
                } else if pressed && keycode == ESCAPE_KEYCODE && self.switcher.is_open() {
                    self.switcher.cancel();
                } else {
                    if !pressed && modifier && self.switcher.is_open() {
                        self.switcher.modifiers_released(self.held_mods());
                    }
                    self.on_workspace_key(state, keycode, pressed, time);
                }
            }
            ManagerInput::Motion { pos, time } => self.pointer_motion(state, pos, time),
            ManagerInput::Button {
                button,
                pressed,
                time,
            } => self.pointer_button(state, button, pressed, time),
            ManagerInput::Axis {
                horizontal,
                vertical,
                source,
                inverted,
                stop,
                time,
            } => {
                // Scrolling reaches the client under the pointer in
                // every mode, as in GNOME and niri. Only Super+wheel in
                // scroll mode is the compositor's (niri's default wheel
                // binds); the strip view itself moves with Super+arrows
                // and focus.
                if !self.strip_wheel_bind(state, horizontal, vertical, source, time) {
                    self.pointer_axis(
                        state,
                        Scroll {
                            horizontal,
                            vertical,
                            source,
                            inverted,
                            stop,
                            time,
                        },
                    );
                }
            }
            ManagerInput::CornerPressure { .. } => {}
            ManagerInput::RelativeMotion {
                delta,
                delta_unaccel,
                utime,
            } => self.relative_motion(state, delta, delta_unaccel, utime),
            ManagerInput::SwipeBegin { fingers, time } => {
                if let Some(pointer) = self.pointer.clone() {
                    pointer.gesture_swipe_begin(
                        state,
                        &smithay::input::pointer::GestureSwipeBeginEvent {
                            serial: SERIAL_COUNTER.next_serial(),
                            time,
                            fingers,
                        },
                    );
                    pointer.frame(state);
                }
            }
            ManagerInput::SwipeUpdate { delta, time, .. } => {
                if let Some(pointer) = self.pointer.clone() {
                    pointer.gesture_swipe_update(
                        state,
                        &smithay::input::pointer::GestureSwipeUpdateEvent { time, delta },
                    );
                    pointer.frame(state);
                }
            }
            ManagerInput::SwipeEnd { cancelled, time } => {
                if let Some(pointer) = self.pointer.clone() {
                    pointer.gesture_swipe_end(
                        state,
                        &smithay::input::pointer::GestureSwipeEndEvent {
                            serial: SERIAL_COUNTER.next_serial(),
                            time,
                            cancelled,
                        },
                    );
                    pointer.frame(state);
                }
            }
            ManagerInput::PinchBegin { .. }
            | ManagerInput::PinchUpdate { .. }
            | ManagerInput::PinchEnd { .. }
            | ManagerInput::HoldBegin { .. }
            | ManagerInput::HoldEnd { .. } => self.pointer_gesture(state, input),
            ManagerInput::TouchDown { slot, pos, time } => self.touch_down(state, slot, pos, time),
            ManagerInput::TouchMotion { slot, pos, time } => {
                self.touch_motion(state, slot, pos, time)
            }
            ManagerInput::TouchUp { slot, time } => self.touch_up(state, slot, time),
            ManagerInput::TouchFrame { .. } => self.touch_frame(state),
            ManagerInput::TouchCancel { .. } => self.cancel_touch(state),
        }
    }

    /// A touchpad pinch or hold phase for the client under the pointer
    /// (pointer-gestures), as Mutter forwards them
    /// (meta-wayland-pointer.c:999-1005). Smithay sends the active
    /// gesture's cancelled end when the pointer leaves the surface, as
    /// Mutter's `meta_wayland_pointer_client_maybe_cancel_gesture` does.
    fn pointer_gesture(&mut self, state: &mut State, input: ManagerInput) {
        use smithay::input::pointer::{
            GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
            GesturePinchEndEvent, GesturePinchUpdateEvent,
        };
        let Some(pointer) = self.pointer.clone() else {
            return;
        };
        match input {
            ManagerInput::PinchBegin { fingers, time } => pointer.gesture_pinch_begin(
                state,
                &GesturePinchBeginEvent {
                    serial: SERIAL_COUNTER.next_serial(),
                    time,
                    fingers,
                },
            ),
            ManagerInput::PinchUpdate {
                delta,
                scale,
                rotation,
                time,
            } => pointer.gesture_pinch_update(
                state,
                &GesturePinchUpdateEvent {
                    time,
                    delta,
                    scale,
                    rotation,
                },
            ),
            ManagerInput::PinchEnd { cancelled, time } => pointer.gesture_pinch_end(
                state,
                &GesturePinchEndEvent {
                    serial: SERIAL_COUNTER.next_serial(),
                    time,
                    cancelled,
                },
            ),
            ManagerInput::HoldBegin { fingers, time } => pointer.gesture_hold_begin(
                state,
                &GestureHoldBeginEvent {
                    serial: SERIAL_COUNTER.next_serial(),
                    time,
                    fingers,
                },
            ),
            ManagerInput::HoldEnd { cancelled, time } => pointer.gesture_hold_end(
                state,
                &GestureHoldEndEvent {
                    serial: SERIAL_COUNTER.next_serial(),
                    time,
                    cancelled,
                },
            ),
            _ => return,
        }
        pointer.frame(state);
    }

    /// A key while the focused window inhibits shortcuts
    /// (keyboard-shortcuts-inhibit): every chord reaches the window,
    /// except Super+Escape, Mutter's restore-shortcuts, which hands the
    /// shortcuts back (press and release stay with the compositor).
    fn inhibited_key(&mut self, state: &mut State, keycode: u32, pressed: bool, time: u32) {
        if !pressed && self.switcher.take_swallowed(keycode) {
            return;
        }
        if pressed
            && keycode == ESCAPE_KEYCODE
            && self.modifiers.super_held()
            && state.restore_shortcuts()
        {
            eprintln!("tuna-compositor: shortcuts restored");
            self.switcher.swallow(keycode);
            return;
        }
        self.keyboard_key(state, keycode, pressed, time);
    }

    /// Pointer warps clients asked for (pointer-warp): honoured when
    /// the surface still has pointer focus from the enter they name,
    /// and lands inside a window or layer surface Tuna Desktop placed.
    fn drain_pointer_warps(&mut self, state: &mut State) {
        for (surface, local, serial) in state.take_pointer_warps() {
            let Some(pointer) = self.pointer.clone() else {
                continue;
            };
            if pointer.current_focus().as_ref() != Some(&surface)
                || pointer.last_enter().map(u32::from) != Some(serial)
            {
                continue;
            }
            let window = self
                .windows
                .iter()
                .find(|(_, w)| w.surface.wl_surface().is_some_and(|s| *s == surface))
                .map(|(id, _)| *id);
            let pos = match window {
                Some(id) => self.surface_point(id, &surface, local),
                None => crate::layer::layer_layout(state)
                    .into_iter()
                    .find(|(s, _, _)| *s == surface)
                    .map(|(_, (x, y), _)| Point::from((f64::from(x), f64::from(y))) + local),
            };
            let Some(pos) = pos else {
                continue;
            };
            let time = state.input_time_ms();
            self.pointer_motion(state, pos, time);
        }
    }

    /// Raw motion to the client under the pointer (relative-pointer).
    fn relative_motion(
        &mut self,
        state: &mut State,
        delta: Point<f64, Logical>,
        delta_unaccel: Point<f64, Logical>,
        utime: u64,
    ) {
        let Some(pointer) = self.pointer.clone() else {
            return;
        };
        let pos = self.pointer_pos;
        let focus = pointer.current_focus().map(|surface| {
            let placement = self.placed_surface(state, &surface);
            let origin = placement.map(|placement| placement.focus(pos));
            (surface, origin.unwrap_or_default())
        });
        pointer.relative_motion(
            state,
            focus,
            &smithay::input::pointer::RelativeMotionEvent {
                delta,
                delta_unaccel,
                utime,
            },
        );
        pointer.frame(state);
    }

    /// Resolve where the compositor actually draws `surface`, including
    /// layers on outputs whose logical origin is not the global origin,
    /// and the surface-local rectangle its window or popup covers.
    fn constrained_surface_geometry(
        &self,
        state: &State,
        surface: &WlSurface,
    ) -> Option<(SurfacePlacement, Rectangle<i32, Logical>)> {
        if let Some((id, window)) = self
            .windows
            .iter()
            .find(|(_, window)| window.surface.wl_surface().as_deref() == Some(surface))
        {
            let placement = self.drawn_placement(*id, surface)?;
            // Scaled, all that the client last drew is on screen.
            let size = committed_size(surface)
                .filter(|_| placement.is_scaled())
                .unwrap_or(window.geometry.size);
            let shadow = crate::popup::window_geometry_loc(surface);
            return Some((placement, Rectangle::new(shadow, size)));
        }
        if let Some(id) = state.close_dialog_window(surface) {
            let dialog = self.close_dialog_drawn(state, id)?;
            return Some((dialog.placement, Rectangle::from_size(dialog.size)));
        }
        if let Some((_, (x, y), _)) = crate::layer::layer_layout(state)
            .into_iter()
            .find(|(placed, _, _)| placed == surface)
        {
            let size = crate::layer::placed_size(state, surface)?;
            return Some((
                SurfacePlacement::at((f64::from(x), f64::from(y)).into()),
                Rectangle::from_size(size),
            ));
        }
        self.placed_popups(state)
            .into_iter()
            .find(|popup| &popup.surface == surface)
            .map(|popup| {
                (
                    SurfacePlacement::at(popup.origin.to_f64()),
                    Rectangle::new(popup.rect.loc - popup.origin, popup.rect.size),
                )
            })
    }

    /// Where `surface` is drawn: that of a window, layer or popup, or a
    /// mapped subsurface of one.
    fn placed_surface(&self, state: &State, surface: &WlSurface) -> Option<SurfacePlacement> {
        use smithay::backend::renderer::utils::with_renderer_surface_state;
        let mut root = surface.clone();
        let mut offset = Point::<i32, Logical>::default();
        while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
            offset += with_renderer_surface_state(&root, |state| state.view())??.offset;
            root = parent;
        }
        let (placement, _) = self.constrained_surface_geometry(state, &root)?;
        Some(SurfacePlacement {
            origin: placement.to_global(offset.to_f64()),
            ..placement
        })
    }

    /// `surface`, which a button, finger or pen is held on, with the origin
    /// to report for it at `pos`: where it is by now, not at the press.
    /// `None` keeps to the press: the surface is gone, or it is the scroll
    /// mode's, whose windows spring by their targets.
    pub(super) fn held_focus(
        &self,
        state: &State,
        surface: &WlSurface,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        if self.mode == SessionMode::Scroll {
            return None;
        }
        let placement = self.placed_surface(state, surface)?;
        Some((surface.clone(), placement.focus(pos)))
    }

    fn effective_constraint_region(
        &self,
        state: &State,
        surface: &WlSurface,
    ) -> Option<(SurfacePlacement, crate::constraint_motion::EffectiveRegion)> {
        let (placement, extent) = self.constrained_surface_geometry(state, surface)?;
        let (input, over_budget) = smithay::wayland::compositor::with_states(surface, |states| {
            let mut attributes = states
                .cached_state
                .get::<smithay::wayland::compositor::SurfaceAttributes>();
            let current = attributes.current();
            let total = 1usize.saturating_add(
                current
                    .input_region
                    .as_ref()
                    .map_or(0, |region| region.rects.len()),
            );
            let over_budget = total > crate::constraint_motion::MAX_RECTANGLES;
            (
                if over_budget {
                    None
                } else {
                    current.input_region.clone()
                },
                over_budget,
            )
        });
        Some((
            placement,
            crate::constraint_motion::EffectiveRegion {
                extent,
                input,
                over_budget,
                constraint: None,
            },
        ))
    }

    /// Active constraints and eligible pending constraints own the next
    /// motion before native barriers. Ineligible persistent registrations
    /// can later reactivate; they do not permanently swallow corner input.
    /// A miniature in Mosaic's stash holds none (see `constrain`).
    pub fn pointer_constraint_owns_motion(&self, state: &State) -> bool {
        use smithay::wayland::pointer_constraints::with_pointer_constraint;
        let Some(pointer) = self.pointer.as_ref() else {
            return false;
        };
        let Some(surface) = pointer.current_focus() else {
            return false;
        };
        if !with_pointer_constraint(&surface, pointer, |constraint| constraint.is_some())
            || self.mosaic_stashed_surface(&surface)
        {
            return false;
        }
        let mut owns_motion = false;
        // with_pointer_constraint also holds the surface-state mutex. Take
        // geometry/input snapshots first; its closure must not re-enter it.
        let snapshot = self.effective_constraint_region(state, &surface);
        with_pointer_constraint(&surface, pointer, |constraint| {
            if let Some(constraint) = constraint {
                owns_motion = constraint.is_active()
                    || snapshot.is_none_or(|(placement, region)| {
                        let region = region.with_constraint(constraint.region());
                        !region.bounded() || region.contains(placement.to_local(self.pointer_pos))
                    });
            }
        });
        owns_motion
    }

    /// Apply actual committed constraint/input regions in surface-local
    /// space. Region changes may explicitly deactivate rather than warp;
    /// no synthetic relative motion is introduced.
    fn constrain(&self, state: &State, pos: Point<f64, Logical>) -> Option<Point<f64, Logical>> {
        use smithay::wayland::pointer_constraints::{with_pointer_constraint, PointerConstraint};
        let pointer = self.pointer.as_ref()?;
        let Some(surface) = pointer.current_focus() else {
            return Some(pos);
        };
        if !with_pointer_constraint(&surface, pointer, |constraint| constraint.is_some()) {
            return Some(pos);
        }
        // Mutter gives a constraint to the focused window alone, which is
        // never in Mosaic's stash; the regions are full size there, and
        // would hold the pointer somewhere the miniature is not.
        if self.mosaic_stashed_surface(&surface) {
            with_pointer_constraint(&surface, pointer, |constraint| {
                if let Some(constraint) = constraint.filter(|constraint| constraint.is_active()) {
                    constraint.deactivate();
                }
            });
            return Some(pos);
        }
        let mut position = Some(pos);
        let snapshot = self.effective_constraint_region(state, &surface);
        with_pointer_constraint(&surface, pointer, |constraint| {
            let Some(constraint) = constraint else { return };
            let Some((placement, region)) = snapshot else {
                // A constraint on unresolved geometry cannot broaden motion.
                position = None;
                return;
            };
            let region = region.with_constraint(constraint.region());
            if !region.bounded() {
                position = None;
                return;
            }
            let current = placement.to_local(self.pointer_pos);
            if !region.contains(current) {
                if constraint.is_active() {
                    constraint.deactivate();
                }
                return;
            }
            if !constraint.is_active() {
                constraint.activate();
            }
            position = match &*constraint {
                PointerConstraint::Locked(_) => None,
                PointerConstraint::Confined(_) => {
                    Some(if placement.is_scaled() {
                        // Confined on the surface, then put where that is
                        // drawn; a rounding over the edge stays put.
                        let zero = Point::default();
                        let end = placement.to_local(pos);
                        let to = placement.to_global(region.confine_global(zero, current, end));
                        if region.contains(placement.to_local(to)) {
                            to
                        } else {
                            self.pointer_pos
                        }
                    } else {
                        region.confine_global(placement.origin, self.pointer_pos, pos)
                    })
                }
            };
        });
        position
    }

    /// Queued switcher drive events, drained by the runtime into the
    /// hub broadcast after each input event.
    pub fn take_switcher_queue(&mut self) -> Vec<SwitcherAction> {
        self.switcher.take_queue()
    }

    /// Super-chord window actions (002 workspaces and window actions).
    /// PageUp/PageDown switches workspace (Shift: moves the focused
    /// window and follows it); arrows drive managed layouts on the
    /// focused window (Up maximizes, Down restores, Left/Right tiles
    /// that half, repeat toggles back). Those presses are consumed,
    /// everything else — modifiers included — still reaches clients.
    fn on_workspace_key(&mut self, state: &mut State, keycode: u32, pressed: bool, time: u32) {
        let builtin = !self.shell_owns_wm_keys();
        if builtin
            && pressed
            && self.modifiers.super_held()
            && !self.modifiers.shift_held()
            && keycode == H_KEYCODE
            && !self.is_strip_chord(state, keycode)
        {
            // GNOME's minimize binding: Super+H hides the focused window.
            if let Some(id) = self.strip_focused() {
                self.minimize(state, id);
            }
        } else if pressed
            && self.modifiers.super_held()
            && self.modifiers.shift_held()
            && keycode == T_KEYCODE
        {
            // Whole-session mode toggle (scrollable-tiling spec):
            // Super+Shift+T enters scroll mode, or goes back to the layout
            // before it, and re-lays out every window in place. Consumed
            // like the other Super chords; the release still reaches
            // clients.
            let mode = self.toggle_scrolling(state);
            // Persist the choice (`layout-mode`, #1492, #2039).
            self.mode_writes.push(mode);
        } else if pressed && self.mode == SessionMode::Scroll && self.strip_chord(state, keycode) {
            // Consumed by a scroll-mode chord.
        } else if pressed && self.modifiers.super_held() && self.mosaic_key(state, keycode) {
            // Consumed by Mosaic's Super+Ctrl+arrows.
        } else if builtin
            && pressed
            && self.modifiers.super_held()
            && (keycode == PAGE_UP_KEYCODE || keycode == PAGE_DOWN_KEYCODE)
        {
            let delta = if keycode == PAGE_UP_KEYCODE { -1 } else { 1 };
            let switched = if self.modifiers.shift_held() {
                self.move_focused_relative(state, delta)
            } else {
                self.switch_relative_key(state, delta)
            };
            // Greppable end-to-end signal for the CI journey: the
            // switch happened (empty workspaces look identical on
            // screen, so pixels alone cannot prove it).
            if switched {
                eprintln!(
                    "tuna-compositor: workspace now {}",
                    self.model.active_workspace()
                );
            }
            // GNOME's switcher popup, outside the overview, even when the
            // key cannot leave the first or last workspace
            // (windowManager.js:1869-1880).
            if !self.overview_open {
                self.workspace_popups.push(self.workspace_popup());
            }
        } else if pressed
            && self.modifiers.super_held()
            && Self::is_arrow(keycode)
            && (builtin || self.strip_leaves_arrow(keycode))
        {
            if let Some(id) = self.strip_focused() {
                match keycode {
                    ARROW_UP_KEYCODE => {
                        self.set_maximized(state, id, true);
                    }
                    ARROW_DOWN_KEYCODE => {
                        // Forced strip membership: Down never restores
                        // floating mid-scroll; it clears maximize on
                        // the column instead.
                        if self.takes_column(id) {
                            self.set_maximized(state, id, false);
                        } else {
                            self.restore_window(id);
                        }
                    }
                    ARROW_LEFT_KEYCODE => {
                        self.toggle_tiled(state, id, TileSide::Left);
                    }
                    ARROW_RIGHT_KEYCODE => {
                        self.toggle_tiled(state, id, TileSide::Right);
                    }
                    _ => {}
                }
            }
        } else {
            self.keyboard_key(state, keycode, pressed, time);
        }
    }

    /// Mosaic's Super+Ctrl(+Shift)+arrows (#2034), which GNOME 51 leaves
    /// free. One the shell grabbed (the user bound it) stays the shell's.
    /// False when the key is not one of them, or Mosaic is not on.
    fn mosaic_key(&mut self, state: &mut State, keycode: u32) -> bool {
        use tuna_shell_control::{Direction, MODE_NORMAL, MOD_CTRL, MOD_LOGO, MOD_SHIFT};
        let direction = match keycode {
            ARROW_LEFT_KEYCODE => Direction::Left,
            ARROW_RIGHT_KEYCODE => Direction::Right,
            ARROW_UP_KEYCODE => Direction::Up,
            ARROW_DOWN_KEYCODE => Direction::Down,
            _ => return false,
        };
        let mods = self.held_mods();
        if mods & !MOD_SHIFT != MOD_LOGO | MOD_CTRL {
            return false;
        }
        let keysym = self.base_keysym(state, keycode);
        if self.accelerators.installed().iter().any(|grab| {
            Some(grab.keysym) == keysym && grab.mods == mods && grab.modes & MODE_NORMAL != 0
        }) {
            return false;
        }
        self.mosaic_chord(state, direction, mods & MOD_SHIFT != 0)
    }

    /// Whether scroll mode leaves an arrow with Super to its GNOME meaning,
    /// maximize or restore: Up or Down, unless with Ctrl alone or Ctrl and
    /// Shift, which GNOME does not bind.
    fn strip_leaves_arrow(&self, keycode: u32) -> bool {
        self.mode == SessionMode::Scroll
            && matches!(keycode, ARROW_UP_KEYCODE | ARROW_DOWN_KEYCODE)
            && (!self.modifiers.ctrl_held() || self.modifiers.alt_held())
    }

    /// The keysyms `keycode` gives in the live keymap, for the strip's
    /// bindings.
    fn pressed_key(&self, state: &mut State, keycode: u32) -> Option<PressedKey> {
        let keyboard = self.keyboard.clone()?;
        let mods = keyboard.modifier_state().serialized;
        keyboard.with_xkb_state(state, |context| {
            let xkb = context.xkb().lock().ok()?;
            let code = keycode.saturating_add(XKB_X11_OFFSET).into();
            let active = xkb.active_layout();
            let keymap = KeymapView::of(&xkb);
            let raw = keymap.syms_by_level(code, active.0, 0);
            let modified = keymap.modified_sym(code, active.0, &mods).raw();
            let ascii = raw
                .iter()
                .all(|sym| sym.key_char().is_none_or(|c| c.is_ascii()));
            let latin = if ascii || keymap.has_latin_letters(active.0) {
                None
            } else {
                xkb.layouts()
                    .find(|layout| keymap.has_latin_letters(layout.0))
                    .and_then(|layout| keymap.syms_by_level(code, layout.0, 0).first())
                    .map(|sym| sym.raw())
                    .or_else(|| strip_keys::us_keysym(keycode))
            };
            Some(PressedKey {
                raw: raw.iter().map(|sym| sym.raw()).collect(),
                modified,
                latin,
            })
        })
    }

    /// The strip action a press of `keycode` makes with the seat's
    /// modifiers, which the shell's grabs match too: they follow a keymap
    /// that swaps Alt and Super.
    fn strip_action_for_keycode(&self, state: &mut State, keycode: u32) -> Option<StripAction> {
        let (key, mods) = self.strip_key_press(state, keycode)?;
        self.strip_keys.action(&key, mods)
    }

    /// What a press of `keycode` is matched by: its keysyms and the seat's
    /// modifiers. `None` for a modifier's own key.
    fn strip_key_press(&self, state: &mut State, keycode: u32) -> Option<(PressedKey, u32)> {
        if is_modifier(keycode) {
            return None;
        }
        let key = self.pressed_key(state, keycode)?;
        let mods = accelerator_mods(&self.keyboard.as_ref()?.modifier_state());
        Some((key, mods))
    }

    /// Whether a press of `keycode` is one of scroll mode's bindings now.
    fn is_strip_chord(&self, state: &mut State, keycode: u32) -> bool {
        self.mode == SessionMode::Scroll && self.strip_action_for_keycode(state, keycode).is_some()
    }

    /// Scroll mode's bindings (`org.tuna.shell.strip.keybindings`), by
    /// default PaperWM's plus niri's Super+Shift+[ ] neighbours. They win
    /// over the shell's grabs; outside scroll mode none of these is taken.
    /// False when the chord is not one of them, so it goes on as usual.
    fn strip_chord(&mut self, state: &mut State, keycode: u32) -> bool {
        use StripAction as A;
        let Some(mut action) = self.strip_action_for_keycode(state, keycode) else {
            return false;
        };
        self.strip_drift = None;
        if let A::FocusMonitor(direction) = action {
            if self.focus_monitor(state, direction) {
                return true;
            }
            let Some(below) = self
                .strip_key_press(state, keycode)
                .and_then(|(key, mods)| self.strip_keys.action_below(&key, mods))
            else {
                return false;
            };
            action = below;
        }
        // A lone window leaves the arrows their GNOME meaning, which
        // forced membership turns back into its column.
        if matches!(action, A::FocusWindow(_) | A::MoveWindow(_))
            && self.modifiers.super_held()
            && self.strip_leaves_arrow(keycode)
            && !self.strip_column_shared()
        {
            return false;
        }
        self.run_strip_action(state, action, Some(keycode));
        true
    }

    /// Carry out the binding named `key` of
    /// `org.tuna.shell.strip.keybindings` as its chord would, whatever the
    /// chord is now (`org.tuna.Shell.Strip1.RunAction`). `None` when no
    /// binding has that name; `Some(false)` outside scroll mode, where the
    /// bindings are not taken.
    pub fn run_strip_binding(&mut self, state: &mut State, key: &str) -> Option<bool> {
        let action = strip_keys::action_named(key)?;
        if self.mode != SessionMode::Scroll {
            return Some(false);
        }
        self.commit_strip_preview(state);
        self.cancel_strip_pointer(state);
        self.strip_drift = None;
        // No key is held to keep a drift sliding.
        self.run_strip_action(state, action, None);
        self.commit_strip_preview(state);
        Some(true)
    }

    /// Carry out Mosaic's fixed chord named `key` of
    /// `org.tuna.shell.mosaic.actions`, as pressing it would
    /// (`org.tuna.Shell.Strip1.RunAction`). `None` when no chord has that
    /// name; `Some(false)` outside mosaic layout. In mosaic layout with the
    /// overview open or the session locked the chord does nothing, and the
    /// answer is still `Some(true)`: the layout is the right one.
    pub fn run_mosaic_action(&mut self, state: &mut State, key: &str) -> Option<bool> {
        let &(_, direction, swap) = MOSAIC_ACTIONS.iter().find(|(name, ..)| *name == key)?;
        if !self.mosaic_active() {
            return Some(false);
        }
        self.mosaic_chord(state, direction, swap);
        Some(true)
    }

    /// Carry out the window and layer bindings of
    /// `org.tuna.shell.keybindings` named `key`, as their chords would
    /// (`org.tuna.Shell.Strip1.RunAction`). `None` when `key` is not one
    /// of them; `Some(false)` in a layout the binding is not for. With no
    /// window to act on, or none to hide or recall, the answer is still
    /// `Some(true)`: the layout is the right one.
    pub fn run_shell_binding(&mut self, state: &mut State, key: &str) -> Option<bool> {
        use tuna_shell_control::features::floating_layer::FloatingLayer;
        use tuna_shell_control::WindowAction;
        let action = match key {
            "toggle-tiled-top-left" => WindowAction::ToggleTiledTopLeft,
            "toggle-tiled-top-right" => WindowAction::ToggleTiledTopRight,
            "toggle-tiled-bottom-left" => WindowAction::ToggleTiledBottomLeft,
            "toggle-tiled-bottom-right" => WindowAction::ToggleTiledBottomRight,
            "toggle-mosaic-float" => WindowAction::ToggleMosaicFloat,
            "toggle-floating-layer" | "toggle-recent-floating-window" => {
                if self.mode != SessionMode::Scroll {
                    return Some(false);
                }
                let toggle = if key == "toggle-floating-layer" {
                    FloatingLayer::ToggleLayer
                } else {
                    FloatingLayer::ToggleRecent
                };
                self.floating_layer(state, toggle);
                return Some(true);
            }
            _ => return None,
        };
        debug_assert!(SHELL_WINDOW_BINDINGS.contains(&key));
        if action == WindowAction::ToggleMosaicFloat && !self.mosaic_active() {
            return Some(false);
        }
        if let Some(id) = self.model.focused() {
            self.window_action(state, id, action);
        }
        Some(true)
    }

    /// Switch layout as the action `key` of `org.tuna.shell.wm.actions`
    /// says, persisting the choice as Super+Shift+T does. `None` when no
    /// action has that name.
    pub fn run_layout_action(&mut self, state: &mut State, key: &str) -> Option<()> {
        let mode = match key {
            "set-layout-windowed" => LayoutMode::Windowed,
            "set-layout-scrolling" => LayoutMode::Scrolling,
            "set-layout-mosaic" => LayoutMode::Mosaic,
            "toggle-scrolling" => self.toggle_scrolling(state),
            _ => return None,
        };
        debug_assert!(LAYOUT_ACTIONS.contains(&key));
        if key != "toggle-scrolling" {
            self.set_layout_mode(state, mode);
        }
        self.mode_writes.push(mode);
        Some(())
    }

    /// What a strip binding does. `keycode` is the key pressed for it, if
    /// any: a drift slides on while that key is held.
    fn run_strip_action(&mut self, state: &mut State, action: StripAction, keycode: Option<u32>) {
        use StripAction as A;
        match action {
            A::FocusMonitor(direction) => {
                self.focus_monitor(state, direction);
            }
            A::FocusWindow(step) => {
                self.focus_in_column(state, step);
            }
            A::MoveWindow(step) => {
                self.move_in_column(state, step);
            }
            A::FocusColumn(step) => {
                self.focus_neighbor_in_strip(state, step);
            }
            A::FocusWindowOrWorkspace(step) => {
                self.focus_window_or_workspace(state, step);
            }
            A::FocusColumnLoop(step) => {
                self.focus_column_looping(state, step);
            }
            A::FocusWindowLoop(step) => {
                self.focus_window_looping(state, step);
            }
            A::FocusNthColumn(index) => {
                self.focus_nth_column(state, index);
            }
            A::SwapWindow(step) => {
                self.swap_window(state, step);
            }
            // The focus step clamps.
            A::FocusColumnEnd(step) => {
                self.focus_neighbor_in_strip(state, step * i32::from(u16::MAX));
            }
            A::MoveColumn(step) => {
                self.move_focused_in_strip(state, step);
            }
            // niri `move-column-to-monitor-*`.
            A::MoveColumnToMonitor(direction) => {
                if let Some(id) = self.strip_focused() {
                    self.move_to_monitor(state, id, direction);
                }
            }
            // niri `move-column-to-first` / `move-column-to-last`.
            A::MoveColumnEnd(step) => {
                self.move_focused_in_strip(state, step * i32::from(u16::MAX));
            }
            // niri `move-column-to-workspace-up` / `-down`.
            A::MoveColumnToWorkspace(step) => {
                self.move_column_by_workspaces(state, step);
            }
            A::MoveColumnToPreviousWorkspace => {
                if let Some(previous) = self.previous_workspace() {
                    self.move_column_to_workspace(state, previous);
                }
            }
            // niri `move-column-to-workspace` with an index.
            A::MoveColumnToNthWorkspace(index) => {
                let listed = self.model.workspaces();
                if let Some(target) = listed.get(index).or(listed.last()).copied() {
                    self.move_column_to_workspace(state, target);
                }
            }
            A::MoveColumnToNewWorkspace(side) => {
                self.move_column_to_new_workspace(state, side);
            }
            // The popup shows with nowhere to go too, as below.
            A::FocusPreviousWorkspace => {
                if let Some(previous) = self.previous_workspace() {
                    self.switch_workspace(state, previous);
                }
                if !self.overview_open {
                    self.workspace_popups.push(self.workspace_popup());
                }
            }
            // niri `move-workspace-up` / `-down`. The popup shows at an end
            // too, as for the keys that switch workspace.
            A::MoveWorkspace(step) => {
                self.move_workspace(state, step);
                if !self.overview_open {
                    self.workspace_popups.push(self.workspace_popup());
                }
            }
            A::ResizeColumn(step) => {
                self.resize_column_width(state, step);
            }
            A::ResizeWindow(step) => {
                self.resize_tile_height(state, step);
            }
            // PaperWM's `switch-open-window-position`.
            A::SwitchOpenPosition => {
                self.open_position = self.open_position.next();
                self.position_writes.push(self.open_position);
                // Greppable end-to-end signal for the CI proof.
                eprintln!(
                    "tuna-compositor: open-window-position now {:?}",
                    self.open_position
                );
            }
            A::ToggleTabbed => {
                self.toggle_column_tabbed(state);
            }
            // PaperWM's `toggle-top-and-position-bar`: the bar only, its
            // place in the work area stays so nothing moves.
            A::ToggleTopBar => self.toggle_top_bar(),
            // PaperWM's take mode: take-window picks the focused window up,
            // take-another-window adds one, and take-window again drops
            // them all as columns right of the focused column.
            A::TakeWindow => {
                self.take_or_drop(state, false);
            }
            A::TakeAnotherWindow => {
                self.take_or_drop(state, true);
            }
            // niri `switch-preset-window-height`.
            A::CycleWindowHeight(step) => {
                self.cycle_tile_height(state, step);
            }
            A::ResetWindowHeight => {
                self.reset_tile_height(state);
            }
            A::CycleColumnWidth(step) => {
                self.cycle_preset(state, step);
            }
            A::ExpandColumn => {
                self.expand_column_to_available_width(state);
            }
            A::ToggleFullWidth => {
                self.toggle_full_width(state);
            }
            A::ToggleFullscreen => {
                if let Some(id) = self.strip_focused() {
                    let fullscreen = self.is_fullscreen(id);
                    self.set_fullscreen(state, id, !fullscreen);
                }
            }
            // niri's `toggle-windowed-fullscreen`.
            A::ToggleWindowedFullscreen => {
                if let Some(id) = self.strip_focused() {
                    let on = !self.is_windowed_fullscreen(id);
                    self.set_windowed_fullscreen(state, id, on);
                }
            }
            // niri's `toggle-window-floating`.
            A::ToggleFloating => {
                if let Some(id) = self.strip_focused() {
                    self.toggle_strip_float(state, id);
                }
            }
            // niri's `switch-focus-between-floating-and-tiling`.
            A::SwitchLayer => {
                self.switch_strip_layer(state);
            }
            A::CenterVisibleColumns => {
                self.center_visible_columns(state);
            }
            A::CenterColumn => {
                self.center_focused_column(state);
            }
            // PaperWM's `switch-focus-mode`, over niri's centering modes.
            A::SwitchFocusMode => {
                self.center_focused_column = self.center_focused_column.next();
                self.centering_writes.push(self.center_focused_column);
                self.apply_strip_setting(state);
                // Greppable end-to-end signal for the CI proof.
                eprintln!(
                    "tuna-compositor: center-focused-column now {:?}",
                    self.center_focused_column
                );
            }
            A::CloseWindow => {
                self.close_focused();
            }
            A::ConsumeIntoColumn => {
                self.consume_into_column(state);
            }
            A::ExpelFromColumn => {
                self.expel_from_column(state);
            }
            A::ExpelFocused => {
                self.expel_focused(state);
            }
            // PaperWM's drift.
            A::Drift(step) => {
                self.drift_strip(state, step, keycode.unwrap_or_default());
                if keycode.is_none() {
                    self.strip_drift = None;
                }
            }
            // niri's consume-or-expel.
            A::ConsumeOrExpel(step) => {
                self.consume_or_expel(state, step > 0);
            }
        }
        // Only Super's release commits a selection: without it held there
        // is none to wait for.
        if action.navigates() && !self.modifiers.super_held() {
            self.commit_strip_preview(state);
        }
    }

    /// Carry out a strip action of the control protocol or of
    /// `org.tuna.Shell.Strip` (#2014). A navigation or a pointer drag
    /// under way ends first, as with any other chord. Whether the action
    /// changed the focus, the order of the columns or a width: false at
    /// the strip's end, for the width a column has already, and when no
    /// strip column has the focus.
    pub fn strip_action(
        &mut self,
        state: &mut State,
        action: tuna_shell_control::StripAction,
    ) -> bool {
        use tuna_shell_control::StripAction;
        self.commit_strip_preview(state);
        if self
            .strip_layout_info(state)
            .is_none_or(|strip| strip.focused_column.is_none())
        {
            return false;
        }
        self.cancel_strip_pointer(state);
        let before = (self.strip_layout_info(state), self.model.focused());
        // These also answer true where they had nothing to do.
        match action {
            StripAction::FocusColumnLeft => self.focus_neighbor_in_strip(state, -1),
            StripAction::FocusColumnRight => self.focus_neighbor_in_strip(state, 1),
            StripAction::MoveColumnLeft => self.move_focused_in_strip(state, -1),
            StripAction::MoveColumnRight => self.move_focused_in_strip(state, 1),
            StripAction::SetColumnWidth { width } => {
                let width = i32::try_from(width).unwrap_or(i32::MAX);
                self.set_column_width(state, |_| width)
            }
        };
        // No Super release follows to focus the selection.
        self.commit_strip_preview(state);
        (self.strip_layout_info(state), self.model.focused()) != before
    }

    /// The active workspace's strip for the control protocol: `None`
    /// outside scroll mode, and past the protocol's window limit.
    pub fn strip_layout_info(&self, state: &State) -> Option<tuna_shell_control::StripLayout> {
        if self.mode != SessionMode::Scroll {
            return None;
        }
        let workspace = self.model.active_workspace();
        let focused = self.strip_focused().map(|id| self.strip_anchor(id));
        let columns: Vec<_> = self
            .strip_layout(state, &self.strip_key(workspace))
            .into_iter()
            .map(|column| tuna_shell_control::StripColumn {
                windows: column.tiles.into_iter().map(|(id, ..)| id).collect(),
                width: u32::try_from(column.width).unwrap_or(0),
            })
            .collect();
        let focused_column = focused
            .and_then(|id| columns.iter().position(|c| c.windows.contains(&id)))
            .and_then(|index| u32::try_from(index).ok());
        let strip = tuna_shell_control::StripLayout {
            workspace: u64::from(workspace),
            columns,
            focused_column,
        };
        strip.is_valid().then_some(strip)
    }

    /// PaperWM's `resize-w-inc` / `resize-w-dec`: a tenth of the work
    /// area at a time, up to the full width.
    fn resize_column_width(&mut self, state: &mut State, step: i32) -> bool {
        let by = step * self.strip_view_size(state).w / 10;
        self.set_column_width(state, |width| width + by)
    }

    /// Give the focused column the width `pick` returns from its current
    /// one, up to the full width.
    fn set_column_width(&mut self, state: &mut State, pick: impl Fn(i32) -> i32) -> bool {
        self.cancel_strip_pointer(state);
        let Some((focused, _, columns, index, _)) = self.strip_focus_columns() else {
            return false;
        };
        let Some(column) = self.windows.get(&focused).map(|w| w.strip_column) else {
            return false;
        };
        let work_w = self.strip_work_area_of(state, focused).size.w;
        let width = self.strip_column_pixels(&columns[index].1, work_w);
        let max = Self::strip_width(work_w, self.strip_layout_gap(), 1.0).max(MIN_WINDOW_SIZE.0);
        let next = pick(width).clamp(MIN_WINDOW_SIZE.0, max);
        let current = self.strip_column_width(focused);
        self.strip_widths.insert(
            column,
            ColumnWidth {
                preset: None,
                fixed: Some(next),
                full: false,
                awaits_client: false,
                own_sets: current.own_sets.wrapping_add(1),
                ..current
            },
        );
        self.follow_focus(state);
        self.relayout_strip(state);
        true
    }

    /// Give the focused window the height `pick` returns from its current
    /// one and the work area's; the others in its column share the rest.
    fn set_tile_height(&mut self, state: &mut State, pick: impl Fn(i32, i32) -> i32) -> bool {
        self.cancel_strip_pointer(state);
        let Some((focused, _, columns, index, _)) = self.strip_focus_columns() else {
            return false;
        };
        let work_h = self.strip_work_area_of(state, focused).size.h;
        let Some(height) = self.windows.get(&focused).map(|w| w.geometry.size.h) else {
            return false;
        };
        for id in &columns[index].1 {
            self.set_strip_height(*id, TileHeight::AUTO);
        }
        let next = pick(height, work_h).clamp(MIN_WINDOW_SIZE.1, work_h.max(MIN_WINDOW_SIZE.1));
        let next = if columns[index].1.len() == 1 {
            Self::lone_tile_height(next, work_h - 2 * self.strip_layout_gap())
        } else {
            TileHeight::Fixed(next)
        };
        self.set_strip_height(focused, next);
        self.relayout_strip(state);
        true
    }

    /// niri `reset-window-height` on the focused window.
    fn reset_tile_height(&mut self, state: &mut State) -> bool {
        self.cancel_strip_pointer(state);
        let Some((focused, ..)) = self.strip_focus_columns() else {
            return false;
        };
        self.reset_window_height(state, focused)
    }

    /// Window `id` goes back to an automatic height, the full one when it
    /// is alone in its column; in a tabbed column every window does, since
    /// the one with the fixed height may be hidden.
    fn reset_window_height(&mut self, state: &mut State, id: u64) -> bool {
        let Some(workspace) = self.model.window(id).map(|entry| entry.workspace) else {
            return false;
        };
        let columns = self.strip_columns_on(&self.strip_key_on(id, workspace));
        let Some((index, _)) = Self::strip_locate(&columns, id) else {
            return false;
        };
        let (column, members) = &columns[index];
        if self.strip_tabbed.contains(column) {
            for id in members {
                self.set_strip_height(*id, TileHeight::AUTO);
            }
        } else {
            self.set_strip_height(id, TileHeight::AUTO);
        }
        self.relayout_strip(state);
        true
    }

    /// The run of columns whole in the view, a gap from each edge or
    /// more, when the focused one (at `focused` in `columns`) is among
    /// them. niri's column actions do nothing when it is not.
    fn strip_whole_columns(
        &self,
        columns: &[(u64, Vec<u64>)],
        focused: usize,
        work_w: i32,
    ) -> Option<WholeColumns> {
        let offset = self.strip_offset();
        let mut start = 0;
        let mut whole: Option<WholeColumns> = None;
        let mut has_focused = false;
        for (index, (_, members)) in columns.iter().enumerate() {
            let width = self.strip_column_pixels(members, work_w);
            // The same bounds `follow_strip_column` scrolls to.
            let right = f64::from(start + width + 2 * self.strip_layout_gap() - work_w);
            if f64::from(start) >= offset && right <= offset {
                has_focused |= index == focused;
                let run = whole.get_or_insert(WholeColumns {
                    start,
                    span: 0,
                    count: 0,
                });
                run.span = start + width - run.start;
                run.count += 1;
            }
            start += width + self.strip_layout_gap();
        }
        whole.filter(|_| has_focused)
    }

    /// niri `expand-column-to-available-width`: the focused column takes
    /// the width the other whole columns leave, and the view moves to the
    /// leftmost of them so that all stay whole. With no other whole
    /// column, or with the focused column always centered, it becomes full
    /// width, which Super+F undoes.
    fn expand_column_to_available_width(&mut self, state: &mut State) -> bool {
        self.cancel_strip_pointer(state);
        let Some((focused, _, columns, index, _)) = self.strip_focus_columns() else {
            return false;
        };
        let current = self.strip_column_width(focused);
        if current.full {
            return false;
        }
        if self.center_focused_column == CenterFocusedColumn::Always {
            return self.set_strip_column_full_width(state, focused, true);
        }
        let work_w = self.strip_work_area_of(state, focused).size.w;
        let Some(whole) = self.strip_whole_columns(&columns, index, work_w) else {
            return false;
        };
        let available = work_w - 2 * self.strip_layout_gap() - whole.span;
        if available <= 0 {
            return false;
        }
        if whole.count == 1 {
            return self.set_strip_column_full_width(state, focused, true);
        }
        let (column, members) = &columns[index];
        let next = self.strip_column_pixels(members, work_w) + available;
        self.strip_widths.insert(
            *column,
            ColumnWidth {
                preset: None,
                fixed: Some(next),
                full: false,
                awaits_client: false,
                own_sets: current.own_sets.wrapping_add(1),
                ..current
            },
        );
        self.set_strip_offset(f64::from(whole.start));
        // The client's maximum width can leave the strip shorter.
        self.follow_focus(state);
        self.relayout_strip(state);
        true
    }

    /// niri `center-visible-columns`: scroll so the columns whole in view
    /// sit centered together, as far as the strip's ends allow. A focused
    /// column that is always centered stays where it is.
    fn center_visible_columns(&mut self, state: &mut State) -> bool {
        self.cancel_strip_pointer(state);
        let Some((_, _, columns, index, _)) = self.strip_focus_columns() else {
            return false;
        };
        if self.center_focused_column == CenterFocusedColumn::Always {
            return false;
        }
        let work_w = self.strip_work_area_of(state, columns[index].1[0]).size.w;
        let Some(whole) = self.strip_whole_columns(&columns, index, work_w) else {
            return false;
        };
        let centered = self.center_strip_offset(whole.start, whole.span, work_w);
        self.set_strip_offset(centered.clamp(0.0, self.strip_max_offset(state)));
        self.relayout_strip(state);
        true
    }

    /// PaperWM's `resize-h-inc` / `resize-h-dec`.
    fn resize_tile_height(&mut self, state: &mut State, step: i32) -> bool {
        let by = step * self.strip_view_size(state).h / 10;
        self.set_tile_height(state, |height, _| height + by)
    }

    /// PaperWM's `cycle-height`: the width presets, taken of the height.
    fn cycle_tile_height(&mut self, state: &mut State, direction: i32) -> bool {
        let gap = self.strip_layout_gap();
        self.set_tile_height(state, move |height, work_h| {
            let presets = Self::STRIP_PRESETS.map(|p| Self::strip_width(work_h, gap, p));
            if direction > 0 {
                presets
                    .into_iter()
                    .find(|h| *h > height)
                    .unwrap_or(presets[0])
            } else {
                let last = presets[presets.len() - 1];
                presets
                    .into_iter()
                    .rev()
                    .find(|h| *h < height)
                    .unwrap_or(last)
            }
        })
    }

    /// PaperWM's `barf-out-active`: the focused window leaves its shared
    /// column for a new one to the right.
    fn expel_focused(&mut self, state: &mut State) -> bool {
        self.cancel_strip_pointer(state);
        let Some((focused, workspace, mut columns, column, tile)) = self.strip_focus_columns()
        else {
            return false;
        };
        if columns[column].1.len() == 1 {
            return true;
        }
        let source = columns[column].0;
        columns[column].1.remove(tile);
        let new = self.split_strip_column(source);
        columns.insert(column + 1, (new, vec![focused]));
        self.finish_strip_change(state, workspace, columns)
    }

    /// PaperWM's `drift-left` / `drift-right`: slide the view without
    /// moving focus, as far as the strip's ends. While `keycode` stays
    /// down [`Self::step_strip_drift`] carries on.
    fn drift_strip(&mut self, state: &mut State, step: i32, keycode: u32) -> bool {
        self.cancel_strip_pointer(state);
        if self.strip_focus_columns().is_none() {
            return false;
        }
        let by = f64::from(step * self.strip_view_size(state).w / 8);
        let offset = (self.strip_offset() + by).clamp(0.0, self.strip_max_offset(state));
        self.note_strip_slide(&self.active_strip_key(), offset);
        self.set_strip_offset(offset);
        self.relayout_strip(state);
        self.strip_drift = Some(StripDrift {
            keycode,
            step: by,
            work: Self::output_work_area(state, self.active_strip_output()),
            workspace: self.model.active_workspace(),
            focus: self.strip_target(),
            held: 0.0,
            first_frame: true,
        });
        if !self.strip_drifting() {
            self.strip_drift = None;
        }
        true
    }

    /// Whether `keycode` is a layout-chord arrow.
    fn is_arrow(keycode: u32) -> bool {
        matches!(
            keycode,
            ARROW_UP_KEYCODE | ARROW_DOWN_KEYCODE | ARROW_LEFT_KEYCODE | ARROW_RIGHT_KEYCODE
        )
    }

    /// The window the focus mark is on: the one Super's release focuses
    /// while a strip navigation is under way, else the focused window,
    /// which has the keyboard wherever the focused output is.
    pub fn strip_selected(&self) -> Option<u64> {
        self.strip_previewed().or_else(|| self.model.focused())
    }

    /// The window strip commands start from: the navigation's selection,
    /// else [`Self::strip_focused`].
    fn strip_target(&self) -> Option<u64> {
        self.strip_previewed().or_else(|| self.strip_focused())
    }

    /// The selection of a strip navigation under way. A window that left
    /// the workspace is passed over.
    fn strip_previewed(&self) -> Option<u64> {
        self.strip_preview
            .iter()
            .copied()
            .find(|id| self.on_active_workspace(*id))
    }

    /// Whether the focused strip column shows tabs (`Super+W`).
    pub fn focused_column_tabbed(&self) -> bool {
        self.strip_focus_columns()
            .is_some_and(|(_, _, columns, column, _)| {
                self.strip_tabbed.contains(&columns[column].0)
            })
    }

    /// Sorted ids of the windows hidden as inactive tabs, for the state dump.
    pub fn tab_hidden_ids(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self.hidden_by_tabs().into_iter().collect();
        ids.sort_unstable();
        ids
    }

    /// The tab indicators drawn this frame (niri
    /// `src/layout/tab_indicator.rs`): for each tabbed column with several
    /// members, one segment per member in the gap left of the column,
    /// together spanning the shown window's height. A strip without gaps
    /// has no room for one, and a fullscreen tab covers it.
    pub fn tab_indicators(&self) -> Vec<TabIndicator> {
        let width = TAB_INDICATOR_WIDTH.min(self.strip_gap);
        if self.mode != SessionMode::Scroll || self.strip_tabbed.is_empty() || width <= 0 {
            return Vec::new();
        }
        // Beside the window's border, in the gap proper.
        let margin = TAB_INDICATOR_MARGIN.min(self.strip_gap - width) + self.strip_border.width;
        let drawn: HashMap<u64, (Window, Rectangle<i32, Logical>)> = self
            .render_entries()
            .into_iter()
            .map(|(id, window, rect)| (id, (window, rect)))
            .collect();
        let mut tabs = Vec::new();
        {
            let strips = self.all_strips();
            for (column, members) in strips
                .iter()
                .flat_map(|key| self.strip_laid_out_columns(key))
            {
                if members.len() < 2 || !self.strip_tabbed.contains(&column) {
                    continue;
                }
                let active = self.tab_active(&members);
                let Some((window, shown)) = drawn
                    .get(&active)
                    .filter(|_| self.window_layout(active) == Some(WindowLayout::Strip))
                else {
                    continue;
                };
                let alpha = self.render_alpha(window);
                let count = members.len() as i64;
                let span = i64::from(shown.size.h) + i64::from(TAB_INDICATOR_SPACING);
                // The rounding spreads over the tabs, so the last one ends
                // where the window does.
                let start = |index: i64| (index * span / count) as i32;
                for (index, id) in (0..).zip(members) {
                    let height = start(index + 1) - start(index) - TAB_INDICATOR_SPACING;
                    let mut rect = Rectangle::new(
                        (
                            shown.loc.x.saturating_sub(margin + width),
                            shown.loc.y.saturating_add(start(index)),
                        )
                            .into(),
                        (width, height.max(1)).into(),
                    );
                    if let Some(clip) = self.strip_clip(id) {
                        let Some(inside) = rect.intersection(clip).filter(|r| !r.is_empty()) else {
                            continue;
                        };
                        rect = inside;
                    }
                    tabs.push(TabIndicator {
                        id,
                        rect,
                        active: id == active,
                        alpha,
                    });
                }
            }
        }
        tabs
    }

    /// The member whose tab segment is under `pos`. The gap a segment is
    /// drawn in is also inside the invisible resize border of the windows
    /// beside it, which the segment wins over; popups, shell chrome, and
    /// windows drawn over the strip win over the segment.
    fn tab_at(&self, state: &State, pos: Point<f64, Logical>) -> Option<u64> {
        if self.overview_open {
            return None;
        }
        let tab = self
            .tab_indicators()
            .into_iter()
            .find(|tab| contains(tab.rect, pos))?;
        let covered = self.window_at(pos).is_some_and(|id| {
            self.window_layout(id) != Some(WindowLayout::Strip)
                || self
                    .render_geometry(id)
                    .is_some_and(|frame| contains(frame, pos))
        });
        (!covered && self.chrome_at(state, pos).is_none() && self.popup_at(state, pos).is_none())
            .then_some(tab.id)
    }

    /// A primary press or touch at `pos` on a tab segment shows that tab by
    /// focusing its window; under an open popup grab it only closes the
    /// popups, as any press outside them does. Returns whether it hit one.
    fn press_tab(&mut self, state: &mut State, pos: Point<f64, Logical>) -> bool {
        let Some(id) = self.tab_at(state, pos) else {
            return false;
        };
        if state.popup_grab_active() {
            state.dismiss_popup_grab();
        } else {
            self.apply_focus_raise(state, Some(id), false);
        }
        true
    }

    /// The members of tabbed strip columns other than their active tab,
    /// which stay off screen in scroll mode.
    fn hidden_by_tabs(&self) -> HashSet<u64> {
        if self.mode != SessionMode::Scroll {
            return HashSet::new();
        }
        self.model
            .workspaces()
            .iter()
            .flat_map(|workspace| self.strips_on(*workspace))
            .flat_map(|key| self.strip_laid_out_columns(&key))
            .filter(|(column, members)| members.len() > 1 && self.strip_tabbed.contains(column))
            .flat_map(|(_, members)| {
                let active = self.tab_active(&members);
                members.into_iter().filter(move |id| *id != active)
            })
            .collect()
    }

    /// The tab a tabbed column shows: its member focused most recently,
    /// itself or through a dialog attached to it, else its first. `members`
    /// must not be empty.
    fn tab_active(&self, members: &[u64]) -> u64 {
        self.strip_recent()
            .map(|id| self.strip_anchor(id))
            .find(|id| members.contains(id))
            .unwrap_or(members[0])
    }

    /// niri `toggle-column-tabbed-display` for the focused column.
    fn toggle_column_tabbed(&mut self, state: &mut State) -> bool {
        self.cancel_strip_pointer(state);
        let Some((_, _, columns, column, _)) = self.strip_focus_columns() else {
            return false;
        };
        let id = columns[column].0;
        if !self.strip_tabbed.remove(&id) {
            self.strip_tabbed.insert(id);
        }
        self.relayout_strip(state);
        true
    }

    fn strip_column_shared(&self) -> bool {
        self.strip_focus_columns()
            .is_some_and(|(_, _, columns, column, _)| columns[column].1.len() > 1)
    }

    /// Tile a side, toggling back to floating on repeat (GNOME shape).
    fn toggle_tiled(&mut self, state: &mut State, id: u64, side: TileSide) -> bool {
        if self.window_layout(id) == Some(WindowLayout::Tiled(side)) {
            self.restore_window(id)
        } else {
            self.set_tiled(state, id, side)
        }
    }

    /// The modifiers held now, as `MOD_*` bits, where the latch and the
    /// seat agree ([`modifiers::HeldModifiers::bits`]).
    fn held_mods(&self) -> u32 {
        let seat = self
            .keyboard
            .clone()
            .map(|keyboard| keyboard.modifier_state());
        self.modifiers.bits(seat)
    }

    /// The shell's switcher chord this press makes, with the modifiers
    /// that hold the switcher open.
    fn switcher_chord(
        &self,
        state: &mut State,
        keycode: u32,
        pressed: bool,
    ) -> Option<(tuna_shell_control::SwitcherKeyKind, u32)> {
        if !pressed || !self.switcher.has_chords() {
            return None;
        }
        let sym = self.base_keysym(state, keycode);
        self.switcher.chord(keycode, sym, self.held_mods())
    }

    /// The keysym `keycode` types at the base level of the active layout.
    pub(crate) fn base_keysym(&self, state: &mut State, keycode: u32) -> Option<u32> {
        let keyboard = self.keyboard.clone()?;
        keyboard.with_xkb_state(state, |context| {
            let xkb = context.xkb().lock().ok()?;
            let layout = xkb.active_layout().0;
            KeymapView::of(&xkb)
                .syms_by_level((keycode + XKB_X11_OFFSET).into(), layout, 0)
                .first()
                .map(|sym| sym.raw())
        })
    }

    /// `pick_keycode_for_keyval_in_current_group_in_impl`: the first key
    /// of the effective layout typing `keysym`, as an evdev code, and the
    /// level it sits on.
    pub(crate) fn keycode_for_keysym(&self, state: &mut State, keysym: u32) -> Option<(u32, u32)> {
        let keyboard = self.keyboard.clone()?;
        keyboard.with_xkb_state(state, |context| {
            let xkb = context.xkb().lock().ok()?;
            let layout = xkb.active_layout().0;
            let keymap = KeymapView::of(&xkb);
            let (min, max) = keymap.keycode_range();
            (min..max).find_map(|keycode| {
                let levels = keymap.num_levels(keycode.into(), layout);
                (0..levels).find_map(|level| {
                    keymap
                        .syms_by_level(keycode.into(), layout, level)
                        .iter()
                        .any(|sym| sym.raw() == keysym)
                        .then(|| (keycode - XKB_X11_OFFSET, level))
                })
            })
        })
    }
}

/// How much a strip's only column widens when a side edge is dragged `delta`
/// pixels outward, so that the edge stays under the pointer. A column no wider
/// than `fit` is centered and grows from both edges (niri does the same); a
/// wider one starts at the strip's start, `scrolled` pixels off, and grows
/// from one until it is narrow enough to be centered again.
fn lone_column_growth(delta: i32, width: i32, fit: i32, scrolled: i32, right: bool) -> i32 {
    if width <= fit {
        return delta
            .saturating_mul(2)
            .min(delta.saturating_add((fit - width) / 2));
    }
    // How far past the gap the dragged edge would now be.
    let past = if right {
        width - scrolled - fit
    } else {
        scrolled
    };
    let over = delta.saturating_add(past);
    let new = if over >= 0 {
        width.saturating_add(delta).max(fit)
    } else {
        fit.saturating_add(over.saturating_mul(2))
    };
    new.saturating_sub(width)
}

/// The work area of a `w` x `h` primary output whose layer surfaces other
/// than the top bar reserve `(top, right, bottom, left)`: below the bar's
/// strip ([`WORK_AREA_TOP`], as before any dock) and whatever reserves
/// more at the top, never negative.
fn work_area_within(w: i32, h: i32, reserved: (i32, i32, i32, i32)) -> Rectangle<i32, Logical> {
    let (top, right, bottom, left) = reserved;
    let top = (WORK_AREA_TOP + top.max(0)).min(h.max(WORK_AREA_TOP));
    let left = left.clamp(0, w);
    let right = right.clamp(0, w - left);
    let bottom = bottom.clamp(0, (h - top).max(0));
    Rectangle {
        loc: (left, top).into(),
        size: ((w - left - right).max(0), (h - top - bottom).max(0)).into(),
    }
}

/// The workarea floating windows are kept wholly inside on an output at
/// `loc` of `size`: the output minus the shell panel strip
/// ([`WORK_AREA_TOP`]).
fn floating_workarea(loc: (i32, i32), size: Size<i32, Logical>) -> crate::output_constraints::Rect {
    (
        loc.0,
        loc.1.saturating_add(WORK_AREA_TOP),
        size.w,
        size.h.saturating_sub(WORK_AREA_TOP),
    )
}

/// Every output's [`floating_workarea`], in registration order.
fn output_workareas(state: &State) -> Vec<(String, crate::output_constraints::Rect)> {
    state
        .outputs
        .iter()
        .map(|output| {
            (
                output.name.clone(),
                floating_workarea(output.loc, output.size),
            )
        })
        .collect()
}

fn rect_tuple(rect: Rectangle<i32, Logical>) -> crate::output_constraints::Rect {
    (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h)
}

/// The rectangle a window floats at: its geometry while floating, else
/// the restore rectangle its managed layout stashed.
/// A half or quarter of a work area.
fn half_of(work: Rectangle<i32, Logical>, side: TileSide) -> Rectangle<i32, Logical> {
    let half = work.size.w / 2;
    let half_h = work.size.h / 2;
    let (x, y, w, h) = match side {
        TileSide::Left => (work.loc.x, work.loc.y, half, work.size.h),
        TileSide::Right => (
            work.loc.x + work.size.w - half,
            work.loc.y,
            half,
            work.size.h,
        ),
        TileSide::TopLeft => (work.loc.x, work.loc.y, half, half_h),
        TileSide::TopRight => (work.loc.x + half, work.loc.y, work.size.w - half, half_h),
        TileSide::BottomLeft => (work.loc.x, work.loc.y + half_h, half, work.size.h - half_h),
        TileSide::BottomRight => (
            work.loc.x + half,
            work.loc.y + half_h,
            work.size.w - half,
            work.size.h - half_h,
        ),
    };
    Rectangle {
        loc: (x, y).into(),
        size: (w, h).into(),
    }
}

/// What `maximize-vertically` and `maximize-horizontally` stretched: the
/// position and length each axis goes back to.
#[derive(Debug, Default, Clone, Copy)]
struct PartialMaximize {
    vertical: Option<(i32, i32)>,
    horizontal: Option<(i32, i32)>,
}

/// Mutter's `meta_monitor_manager_get_logical_monitor_neighbor`: the
/// output sharing `current`'s edge on that side and overlapping it
/// along that edge.
fn monitor_neighbor(
    current: Rectangle<i32, Logical>,
    outputs: &[(String, Rectangle<i32, Logical>)],
    direction: tuna_shell_control::Direction,
) -> Option<String> {
    use tuna_shell_control::Direction as D;
    let spans = |a0: i32, a1: i32, b0: i32, b1: i32| a0 < b1 && b0 < a1;
    let (c, cr, cb) = (
        current.loc,
        current.loc.x + current.size.w,
        current.loc.y + current.size.h,
    );
    outputs
        .iter()
        .find(|(_, r)| {
            let (rr, rb) = (r.loc.x + r.size.w, r.loc.y + r.size.h);
            match direction {
                D::Left => rr == c.x && spans(c.y, cb, r.loc.y, rb),
                D::Right => r.loc.x == cr && spans(c.y, cb, r.loc.y, rb),
                D::Up => rb == c.y && spans(c.x, cr, r.loc.x, rr),
                D::Down => r.loc.y == cb && spans(c.x, cr, r.loc.x, rr),
            }
        })
        .map(|(name, _)| name.clone())
}

fn floating_rect(window: &ManagedWindow) -> Rectangle<i32, Logical> {
    match window.layout {
        WindowLayout::Floating => window.geometry,
        _ => window.restore.unwrap_or(window.geometry),
    }
}

/// Mutter's `meta_window_move_between_rects` from output `old` to
/// output `new`: `move_rect_between_rects` on the unconstrained rect
/// `free` of the window shown at `shown`, then the constraints
/// (META_MOVE_RESIZE_CONSTRAIN): wholly visible before, it stays wholly
/// inside the new output's workarea. The moved and the constrained
/// rectangle.
fn move_between_outputs(
    shown: Rectangle<i32, Logical>,
    free: Rectangle<i32, Logical>,
    old: Rectangle<i32, Logical>,
    new: Rectangle<i32, Logical>,
) -> (Rectangle<i32, Logical>, Rectangle<i32, Logical>) {
    let moved = move_rect_between_rects(free, old, new);
    let constrained = crate::output_constraints::keep_fully_visible(
        rect_tuple(shown),
        floating_workarea((old.loc.x, old.loc.y), old.size),
        rect_tuple(moved),
        floating_workarea((new.loc.x, new.loc.y), new.size),
    )
    .map_or(moved, |(x, y, _, _)| {
        Rectangle::new((x, y).into(), moved.size)
    });
    (moved, constrained)
}

/// Mutter's `move_rect_between_rects` (window.c): a window that fits
/// inside both monitors keeps its relative place in the free space
/// around it; otherwise its centre keeps its relative place.
fn move_rect_between_rects(
    rect: Rectangle<i32, Logical>,
    old: Rectangle<i32, Logical>,
    new: Rectangle<i32, Logical>,
) -> Rectangle<i32, Logical> {
    let fits = old.contains_rect(rect)
        && old.size.w > rect.size.w
        && old.size.h > rect.size.h
        && new.size.w >= rect.size.w
        && new.size.h >= rect.size.h;
    let (x, y) = if fits {
        let rel_x = (rect.loc.x - old.loc.x) as f32 / (old.size.w - rect.size.w) as f32;
        let rel_y = (rect.loc.y - old.loc.y) as f32 / (old.size.h - rect.size.h) as f32;
        (
            new.loc.x + (rel_x * (new.size.w - rect.size.w) as f32) as i32,
            new.loc.y + (rel_y * (new.size.h - rect.size.h) as f32) as i32,
        )
    } else {
        let rel_x = ((rect.loc.x - old.loc.x + rect.size.w / 2) as f32 / old.size.w as f32)
            .clamp(f32::EPSILON, 1.0 - f32::EPSILON);
        let rel_y = ((rect.loc.y - old.loc.y + rect.size.h / 2) as f32 / old.size.h as f32)
            .clamp(f32::EPSILON, 1.0 - f32::EPSILON);
        (
            new.loc.x - rect.size.w / 2 + (rel_x * new.size.w as f32) as i32,
            new.loc.y - rect.size.h / 2 + (rel_y * new.size.h as f32) as i32,
        )
    };
    Rectangle::new((x, y).into(), rect.size)
}

/// Mutter's `find_next_cascade` (place.c): starting where the window
/// would go alone, each window whose corner sits within 10px of the
/// cascade point pushes it one step down the diagonal, the windows taken
/// north-west first; so a new window takes the first free slot of the
/// cascade. A cascade running off the work area starts over at its
/// top-left, 50px further right each time.
fn next_cascade(
    start: Point<i32, Logical>,
    mut others: Vec<Point<i32, Logical>>,
    size: Size<i32, Logical>,
    work: Rectangle<i32, Logical>,
) -> Point<i32, Logical> {
    const THRESHOLD: i32 = 10;
    const CASCADE_INTERVAL: i32 = 50;
    others.sort_by_key(|p| {
        let (x, y) = (i64::from(p.x), i64::from(p.y));
        x * x + y * y
    });
    let (mut x, mut y) = (start.x, start.y);
    let mut stage = 0;
    let mut i = 0;
    while i < others.len() {
        let w = others[i];
        if (w.x - x).abs() < THRESHOLD && (w.y - y).abs() < THRESHOLD {
            x = w.x + CASCADE_STEP;
            y = w.y + CASCADE_STEP;
            if x + size.w > work.loc.x + work.size.w || y + size.h > work.loc.y + work.size.h {
                stage += 1;
                x = work.loc.x.max(0) + CASCADE_INTERVAL * stage;
                y = work.loc.y.max(0);
                if x + size.w < work.loc.x + work.size.w {
                    i = 0;
                    continue;
                }
                x = work.loc.x.max(0);
                break;
            }
        }
        i += 1;
    }
    (x, y).into()
}

/// Mutter's `find_first_fit` (place.c, used when `center-new-windows`
/// is off): the window's size tiled from the work area's corner with
/// the spare space split evenly (`center_tile_rect_in_area`), else the
/// first free spot below an existing window (top-most, then left-most
/// first), else beside one (left-most, then top-most first). A spot
/// fits when it lies inside the work area and overlaps no other window.
/// Right-to-left mirrors the corner and the side, as mutter does.
fn first_fit(
    size: Size<i32, Logical>,
    others: &[Rectangle<i32, Logical>],
    work: Rectangle<i32, Logical>,
    rtl: bool,
) -> Option<Point<i32, Logical>> {
    let fits = |loc: Point<i32, Logical>| {
        let rect = Rectangle::new(loc, size);
        work.contains_rect(rect) && !others.iter().any(|other| other.overlaps(rect))
    };
    let fluff_x = (work.size.w % (size.w + 1)) / 2;
    let tile_x = if rtl {
        work.loc.x + work.size.w - size.w - fluff_x
    } else {
        work.loc.x + fluff_x
    };
    let tile: Point<i32, Logical> = (tile_x, work.loc.y + (work.size.h % (size.h + 1)) / 3).into();
    if fits(tile) {
        return Some(tile);
    }
    let side = |r: &Rectangle<i32, Logical>| if rtl { -r.loc.x } else { r.loc.x };
    // Stable sorts: the last key is the primary one, as in mutter's
    // successive `g_list_sort` calls.
    let mut below = others.to_vec();
    below.sort_by_key(side);
    below.sort_by_key(|r| r.loc.y);
    if let Some(loc) = below
        .iter()
        .map(|r| Point::from((r.loc.x, r.loc.y + r.size.h)))
        .find(|loc| fits(*loc))
    {
        return Some(loc);
    }
    let mut beside = others.to_vec();
    beside.sort_by_key(|r| r.loc.y);
    beside.sort_by_key(side);
    beside
        .iter()
        .map(|r| {
            let x = if rtl {
                r.loc.x - size.w
            } else {
                r.loc.x + r.size.w
            };
            Point::from((x, r.loc.y))
        })
        .find(|loc| fits(*loc))
}

/// Mutter's `find_most_freespace` (place.c): `window` beside `avoid` (the
/// focus window) on the side that shows the most of it within `work`,
/// left, right, top then bottom winning ties; adjacent when the whole
/// window fits on that side, else against the work area's far edge.
/// `None` when no side has room (a maximized focus window).
fn most_freespace(
    window: Rectangle<i32, Logical>,
    avoid: Rectangle<i32, Logical>,
    work: Rectangle<i32, Logical>,
) -> Option<Point<i32, Logical>> {
    let max_width = avoid.size.w.min(window.size.w);
    let max_height = avoid.size.h.min(window.size.h);
    let left_space = avoid.loc.x - work.loc.x;
    let right_space = work.size.w - (avoid.loc.x + avoid.size.w - work.loc.x);
    let top_space = avoid.loc.y - work.loc.y;
    let bottom_space = work.size.h - (avoid.loc.y + avoid.size.h - work.loc.y);
    let sides = [
        left_space.min(window.size.w) * max_height,
        right_space.min(window.size.w) * max_height,
        top_space.min(window.size.h) * max_width,
        bottom_space.min(window.size.h) * max_width,
    ];
    let mut side = 0;
    for (index, area) in sides.iter().enumerate().skip(1) {
        if *area > sides[side] {
            side = index;
        }
    }
    if sides[side] == 0 {
        return None;
    }
    let loc = match side {
        0 if left_space > window.size.w => (avoid.loc.x - window.size.w, avoid.loc.y),
        0 => (work.loc.x, avoid.loc.y),
        1 if right_space > window.size.w => (avoid.loc.x + avoid.size.w, avoid.loc.y),
        1 => (work.loc.x + work.size.w - window.size.w, avoid.loc.y),
        2 if top_space > window.size.h => (avoid.loc.x, avoid.loc.y - window.size.h),
        2 => (avoid.loc.x, work.loc.y),
        _ if bottom_space > window.size.h => (avoid.loc.x, avoid.loc.y + avoid.size.h),
        _ => (avoid.loc.x, work.loc.y + work.size.h - window.size.h),
    };
    Some(loc.into())
}

/// Mutter's `find_next_cascade` without centering (place.c): cascade
/// from the work area's top corner (top-right right-to-left), windows
/// taken nearest that corner first; each window within 15px of the
/// cascade point pushes it one 50px title-bar step down the diagonal,
/// and a cascade running off the work area starts over 50px further in.
fn origin_cascade(
    size: Size<i32, Logical>,
    others: &[Rectangle<i32, Logical>],
    work: Rectangle<i32, Logical>,
    rtl: bool,
) -> Point<i32, Logical> {
    const FUZZ: i32 = 15;
    const TITLEBAR_HEIGHT: i32 = 50;
    const CASCADE_INTERVAL: i32 = 50;
    let right = work.loc.x + work.size.w;
    let bottom = work.loc.y + work.size.h;
    let mut sorted = others.to_vec();
    sorted.sort_by_key(|r| {
        let dx = if rtl {
            right - (r.loc.x + r.size.w)
        } else {
            r.loc.x - work.loc.x
        };
        let dy = r.loc.y - work.loc.y;
        i64::from(dx) * i64::from(dx) + i64::from(dy) * i64::from(dy)
    });
    let origin_x = if rtl {
        right - size.w
    } else {
        work.loc.x.max(0)
    };
    let origin_y = work.loc.y.max(0);
    let (mut x, mut y) = (origin_x, origin_y);
    let mut stage = 0;
    let mut i = 0;
    while i < sorted.len() {
        let w = sorted[i];
        let near_x = if rtl {
            ((w.loc.x + w.size.w) - (x + size.w)).abs() < FUZZ
        } else {
            (w.loc.x - x).abs() < FUZZ
        };
        if near_x && (w.loc.y - y).abs() < FUZZ {
            x = if rtl {
                w.loc.x + w.size.w - TITLEBAR_HEIGHT - size.w
            } else {
                w.loc.x + TITLEBAR_HEIGHT
            };
            y = w.loc.y + TITLEBAR_HEIGHT;
            if x + size.w > right || x < work.loc.x || y + size.h > bottom {
                stage += 1;
                x = if rtl {
                    origin_x - CASCADE_INTERVAL * stage
                } else {
                    origin_x + CASCADE_INTERVAL * stage
                };
                y = origin_y;
                if x + size.w < right && x >= work.loc.x {
                    i = 0;
                    continue;
                }
                x = origin_x;
                break;
            }
        }
        i += 1;
    }
    (x, y).into()
}

/// The `wl_touch` id of a backend touch slot (`-1`, a device without
/// slots, wraps to `u32::MAX` and back).
pub fn touch_slot(slot: smithay::backend::input::TouchSlot) -> u32 {
    i32::from(slot) as u32
}

use smithay::backend::input::TouchEvent as _;

/// `wl_pointer.axis` distance per wheel detent, as Mutter 51 sends it:
/// `meta_seat_impl_notify_discrete_scroll_in_impl` turns value120 into
/// `DISCRETE_SCROLL_STEP` (10) units per detent (`v120 / 12`), and
/// `handle_scroll_event` sends that distance with the value120 itself.
/// (libinput's own wheel value is the detent's angle, 15 degrees, which
/// niri forwards; GNOME does not.)
pub const WHEEL_STEP_PX: f64 = 10.0;

/// What a scroll event reports for one axis; `None` where the event does
/// not carry it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AxisAmount {
    /// The backend's scroll value.
    pub value: Option<f64>,
    /// Wheel motion in value120.
    pub v120: Option<f64>,
}

/// One scroll event as plain data, read alike from every backend.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxisReading {
    pub source: AxisSource,
    pub horizontal: AxisAmount,
    pub vertical: AxisAmount,
    /// The vertical axis' direction against the fingers or wheel.
    pub vertical_direction: AxisRelativeDirection,
    /// Microseconds.
    pub time: u64,
}

impl AxisReading {
    pub fn of<B: InputBackend>(event: &impl PointerAxisEvent<B>) -> Self {
        let amount = |axis: Axis| AxisAmount {
            value: event.amount(axis),
            v120: event.amount_v120(axis),
        };
        Self {
            source: event.source(),
            horizontal: amount(Axis::Horizontal),
            vertical: amount(Axis::Vertical),
            vertical_direction: event.relative_direction(Axis::Vertical),
            time: event.time(),
        }
    }

    /// `handle_pointer_scroll` (meta-seat-impl.c): a wheel is read in
    /// value120 (`notify_discrete_axis`), anything else as libinput's
    /// scroll value (`notify_continuous_axis`). Other backends (nested
    /// winit) report wheel clicks as value120 with no scroll value.
    pub fn input(self) -> ManagerInput {
        let source = match self.source {
            AxisSource::Finger => ScrollSource::Finger,
            AxisSource::Continuous => ScrollSource::Continuous,
            AxisSource::Wheel | AxisSource::WheelTilt => ScrollSource::Wheel,
        };
        let amount = |axis: AxisAmount| {
            let value = if source == ScrollSource::Wheel {
                axis.v120.or(axis.value)
            } else {
                axis.value
            };
            value.unwrap_or(0.0)
        };
        // `notify_continuous_axis` (meta-seat-impl.c:2254-2277): a
        // finger or continuous axis reporting zero has finished.
        let finished = |axis: AxisAmount| {
            source != ScrollSource::Wheel
                && axis.value.is_some_and(|value| value.abs() < f64::EPSILON)
        };
        ManagerInput::Axis {
            horizontal: amount(self.horizontal),
            vertical: amount(self.vertical),
            source,
            // `meta_input_device_native_has_scroll_inverted`: the
            // device's own natural-scroll state.
            inverted: self.vertical_direction == AxisRelativeDirection::Inverted,
            stop: AxisStop {
                horizontal: finished(self.horizontal),
                vertical: finished(self.vertical),
            },
            time: (self.time / 1000) as u32,
        }
    }
}

/// Translate one backend event into manager inputs. Touch contacts stay
/// touch (`wl_touch`), per slot, as Mutter delivers them to Wayland
/// clients: no pointer is emulated.
///
/// Generic over Smithay's backends (the nested winit one): they report XKB
/// keycodes (evdev + 8) and absolute positions, scaled here into `area`,
/// the logical size the event's device maps onto (the nested window).
/// Relative pointer motion yields nothing. The hardware backend does not
/// come through here: it translates its own owned records
/// (`drm::input_event`), sharing [`AxisReading`].
pub fn translate_input<B: InputBackend>(
    event: InputEvent<B>,
    area: Size<i32, Logical>,
) -> Vec<ManagerInput> {
    match event {
        InputEvent::Keyboard { event } => vec![ManagerInput::Key {
            // The winit backend reports X11 keycodes (kernel evdev
            // number plus 8); normalize back to evdev so trigger and
            // overlay tables written in evdev keycodes match on every
            // backend. X keycodes below 8 cannot occur; saturate.
            keycode: u32::from(event.key_code()).saturating_sub(XKB_X11_OFFSET),
            pressed: event.state() == KeyState::Pressed,
            time: (event.time() / 1000) as u32,
        }],
        InputEvent::PointerMotionAbsolute { event } => {
            let pos = event.position_transformed(area);
            vec![ManagerInput::Motion {
                pos: (pos.x, pos.y).into(),
                time: (event.time() / 1000) as u32,
            }]
        }
        InputEvent::PointerButton { event } => vec![ManagerInput::Button {
            button: event.button_code(),
            pressed: event.state() == ButtonState::Pressed,
            time: (event.time() / 1000) as u32,
        }],
        InputEvent::PointerAxis { event } => vec![AxisReading::of(&event).input()],
        InputEvent::TouchDown { event } => {
            let pos = event.position_transformed(area);
            vec![ManagerInput::TouchDown {
                slot: touch_slot(event.slot()),
                pos: (pos.x, pos.y).into(),
                time: (event.time() / 1000) as u32,
            }]
        }
        InputEvent::TouchMotion { event } => {
            let pos = event.position_transformed(area);
            vec![ManagerInput::TouchMotion {
                slot: touch_slot(event.slot()),
                pos: (pos.x, pos.y).into(),
                time: (event.time() / 1000) as u32,
            }]
        }
        InputEvent::TouchUp { event } => vec![ManagerInput::TouchUp {
            slot: touch_slot(event.slot()),
            time: (event.time() / 1000) as u32,
        }],
        InputEvent::TouchFrame { event } => vec![ManagerInput::TouchFrame {
            time: (event.time() / 1000) as u32,
        }],
        InputEvent::TouchCancel { event } => vec![ManagerInput::TouchCancel {
            time: (event.time() / 1000) as u32,
        }],
        _ => Vec::new(),
    }
}

/// Whether a window whose frame is `frame` reaches the top bar at `panel`:
/// on the bar's output (here: across its width, within its output's
/// height) with its top edge less than
/// [`tuna_shell_control::PANEL_PROXIMITY_MARGIN`] below the bar's
/// bottom, as Blur my Shell's `frame.y < panel_bottom + margin`.
fn reaches_panel(panel: Rectangle<i32, Logical>, frame: Rectangle<i32, Logical>) -> bool {
    let bottom = panel.loc.y + panel.size.h;
    frame.loc.x < panel.loc.x + panel.size.w
        && frame.loc.x + frame.size.w > panel.loc.x
        && frame.loc.y + frame.size.h > panel.loc.y
        && frame.loc.y < bottom + tuna_shell_control::PANEL_PROXIMITY_MARGIN
}

#[cfg(test)]
mod tests {
    /// #3511: only a floating or strip window is rounded, to libadwaita's
    /// radius; every other layout, and a windowed-fullscreen strip column,
    /// stays square.
    #[test]
    fn only_floating_and_strip_windows_are_rounded() {
        use super::{rounded_radius, TileSide, WindowLayout};
        for windowed in [false, true] {
            let radius = |layout| rounded_radius(layout, windowed);
            assert_eq!(radius(WindowLayout::Floating), 15, "floating");
            assert_eq!(radius(WindowLayout::Maximized), 0, "maximized");
            for side in [
                TileSide::Left,
                TileSide::Right,
                TileSide::TopLeft,
                TileSide::TopRight,
                TileSide::BottomLeft,
                TileSide::BottomRight,
            ] {
                assert_eq!(radius(WindowLayout::Tiled(side)), 0, "{side:?}");
            }
            assert_eq!(radius(WindowLayout::Fullscreen), 0, "fullscreen");
            assert_eq!(radius(WindowLayout::StripFullscreen), 0, "strip fullscreen");
        }
        assert_eq!(rounded_radius(WindowLayout::Strip, false), 15, "strip");
        assert_eq!(rounded_radius(WindowLayout::Strip, true), 0, "windowed");
    }

    #[test]
    fn lock_swallows_super_chords_but_not_modifiers_or_plain_keys() {
        use tuna_shell_control::{MOD_LOGO, MOD_SHIFT};
        let v = [0x56];
        assert!(super::lock_super_chord_is_swallowed(
            MOD_LOGO | MOD_SHIFT,
            &v
        ));
        assert!(super::lock_super_chord_is_swallowed(MOD_LOGO, &[0x76]));
        assert!(!super::lock_super_chord_is_swallowed(MOD_SHIFT, &v));
        assert!(!super::lock_super_chord_is_swallowed(0, &[0x76]));
        // Super_L / Shift_L press themselves still reach the client.
        assert!(!super::lock_super_chord_is_swallowed(MOD_LOGO, &[0xffeb]));
        assert!(!super::lock_super_chord_is_swallowed(
            MOD_LOGO | MOD_SHIFT,
            &[0xffe1]
        ));
    }

    use super::*;

    #[test]
    fn a_fixed_dock_shrinks_the_work_area_like_a_strut() {
        let at = |x, y, w, h| Rectangle::new((x, y).into(), (w, h).into());
        // Nothing but the bar: GNOME's work area below its strip, as
        // before any dock, whatever the bar's own zone.
        assert_eq!(
            work_area_within(1280, 800, (0, 0, 0, 0)),
            at(0, 32, 1280, 768)
        );
        // A bottom dock 72 px tall, a left one 74 px wide, a top one 60.
        assert_eq!(
            work_area_within(1280, 800, (0, 0, 72, 0)),
            at(0, 32, 1280, 696)
        );
        assert_eq!(
            work_area_within(1280, 800, (0, 0, 0, 74)),
            at(74, 32, 1206, 768)
        );
        assert_eq!(
            work_area_within(1280, 800, (0, 74, 0, 0)),
            at(0, 32, 1206, 768)
        );
        assert_eq!(
            work_area_within(1280, 800, (60, 0, 0, 0)),
            at(0, 92, 1280, 708)
        );
        // Zones larger than the output never go negative.
        assert_eq!(
            work_area_within(100, 100, (0, 90, 900, 90)),
            at(90, 32, 0, 0)
        );
    }

    #[test]
    fn a_window_reaches_the_panel_within_blur_my_shells_margin() {
        let panel = Rectangle::new((0, 0).into(), (1280, 32).into());
        let at = |x, y, w, h| reaches_panel(panel, Rectangle::new((x, y).into(), (w, h).into()));
        // Maximized, fullscreen, and up to 4 px below the bar.
        assert!(at(0, 32, 1280, 768));
        assert!(at(0, 0, 1280, 800));
        assert!(at(300, 36, 400, 300));
        // 5 px below is clear (`frame.y < panel_bottom + margin`).
        assert!(!at(300, 37, 400, 300));
        // Another output: beside the bar, or above or below its output.
        assert!(!at(1280, 32, 800, 600));
        assert!(!at(-800, 32, 800, 600));
        assert!(!at(0, -600, 1280, 600));
        // Partly on the bar's output counts, as Mutter's monitor would.
        assert!(at(1200, 32, 400, 300));
    }

    #[test]
    fn strip_struts_shrink_and_offset_the_usable_area() {
        let work = Rectangle::new((0, 32).into(), (1280, 768).into());
        let min: Size<i32, Logical> = (200, 100).into();
        let inset = |left, right, top, bottom| {
            let area = StripStruts {
                left,
                right,
                top,
                bottom,
            }
            .inset(work, min);
            (area.loc.x, area.loc.y, area.size.w, area.size.h)
        };
        assert_eq!(inset(0, 0, 0, 0), (0, 32, 1280, 768));
        assert_eq!(inset(40, 24, 10, 30), (40, 42, 1216, 728));
        assert_eq!(inset(-40, -24, -10, -30), (0, 32, 1280, 768));
        // Too wide for the output: shrunk in proportion, never inverted.
        assert_eq!(inset(1024, 1024, 0, 0), (540, 32, 200, 768));
        assert_eq!(inset(i32::MAX, 0, 0, i32::MAX), (1080, 32, 200, 100));
        // An area already below the minimum keeps its size.
        let small = Rectangle::new((5, 5).into(), (50, 0).into());
        let struts = StripStruts {
            left: 9,
            right: 9,
            top: 9,
            bottom: 9,
        };
        assert_eq!(struts.inset(small, min), small);
    }

    #[test]
    fn new_windows_take_the_first_free_cascade_slot_like_mutter() {
        let work = Rectangle::new((0, 32).into(), (1280, 768).into());
        let size: Size<i32, Logical> = (640, 420).into();
        let c: Point<i32, Logical> = (320, 206).into();
        let step = |n: i32| c + Point::from((50 * n, 50 * n));
        // Mapped in order: each cascades from the last.
        assert_eq!(next_cascade(c, vec![c], size, work), step(1));
        assert_eq!(next_cascade(c, vec![step(1), c], size, work), step(2));
        // The middle one gone: its slot is the first free one.
        assert_eq!(next_cascade(c, vec![step(2), c], size, work), step(1));
        // Off the work area: a new cascade from the top-left, 50px right.
        let full = vec![c, step(1), step(2), step(3), step(4), step(5), step(6)];
        assert_eq!(next_cascade(c, full, size, work), (50, 32).into());
    }

    /// `center-new-windows` off: mutter's `find_first_fit` and the
    /// uncentred `find_next_cascade` (place.c, mutter 51.0).
    #[test]
    fn uncentred_placement_takes_mutters_first_fit_then_corner_cascade() {
        let work = Rectangle::new((0, 32).into(), (1280, 768).into());
        let size: Size<i32, Logical> = (640, 420).into();
        let rect = |x: i32, y: i32| Rectangle::<i32, Logical>::new((x, y).into(), size);
        // Empty: the size tiled from the corner, the spare width split
        // in half and a third of the spare height above.
        assert_eq!(first_fit(size, &[], work, false), Some((319, 147).into()));
        assert_eq!(first_fit(size, &[], work, true), Some((321, 147).into()));
        // The corner tile taken: beside the window, touching is free.
        let left = [rect(0, 32)];
        assert_eq!(first_fit(size, &left, work, false), Some((640, 32).into()));
        let right = [rect(640, 32)];
        assert_eq!(first_fit(size, &right, work, true), Some((0, 32).into()));
        // Below the window when it fits there before beside it.
        let small: Size<i32, Logical> = (300, 200).into();
        let top = [Rectangle::new((0, 32).into(), (1280, 300).into())];
        assert_eq!(first_fit(small, &top, work, false), Some((0, 332).into()));
        // No free spot: cascade from the work area's corner instead.
        let middle = [rect(319, 147)];
        assert_eq!(first_fit(size, &middle, work, false), None);
        assert_eq!(origin_cascade(size, &middle, work, false), (0, 32).into());
        let chain = [rect(0, 32), rect(50, 82)];
        assert_eq!(origin_cascade(size, &chain, work, false), (100, 132).into());
        assert_eq!(origin_cascade(size, &right, work, true), (590, 82).into());
        // Off the bottom: a new cascade 50px further in.
        let full: Vec<_> = (0..7).map(|n| rect(50 * n, 32 + 50 * n)).collect();
        assert_eq!(origin_cascade(size, &full, work, false), (50, 32).into());
    }

    /// A window denied focus that finds no first fit beside the focus
    /// window: mutter's `find_most_freespace` (place.c, mutter 51.0).
    #[test]
    fn denied_focus_placement_takes_the_side_of_the_focus_window_with_most_room() {
        let work = Rectangle::new((0, 32).into(), (1280, 768).into());
        let size: Size<i32, Logical> = (640, 420).into();
        // Centred focus window: the bottom shows the most (233 x 640) but
        // the window does not fit there whole, so it sits on the bottom edge.
        let centred = Rectangle::new((319, 147).into(), size);
        let window = Rectangle::new((319, 147).into(), size);
        assert_eq!(
            most_freespace(window, centred, work),
            Some((319, 380).into())
        );
        // A narrow focus window on the left: adjacent on its right.
        let column = Rectangle::new((0, 32).into(), (300, 768).into());
        assert_eq!(most_freespace(window, column, work), Some((300, 32).into()));
        // A maximized focus window leaves no side: placement gives up.
        assert_eq!(most_freespace(window, work, work), None);
    }

    fn key(keycode: u32, pressed: bool) -> ManagerInput {
        ManagerInput::Key {
            keycode,
            pressed,
            time: 0,
        }
    }

    fn motion(x: f64, y: f64) -> ManagerInput {
        ManagerInput::Motion {
            pos: (x, y).into(),
            time: 0,
        }
    }

    fn button(pressed: bool) -> ManagerInput {
        ManagerInput::Button {
            button: 0x110,
            pressed,
            time: 0,
        }
    }

    /// #1191, mutter 51 `parse_special_key` (prefs.c:1474-1526): `Super`
    /// is both Super keys, `Super_R` only the right one, `''` and
    /// `disabled` nothing; an unparsable value keeps the previous key.
    #[test]
    fn overlay_key_follows_mutters_parse_and_rebinds_live() {
        let keymap = || {
            vec![
                (SUPER_LEFT_KEYCODE, vec![xkb::keysyms::KEY_Super_L]),
                (SUPER_RIGHT_KEYCODE, vec![xkb::keysyms::KEY_Super_R]),
                (ALT_RIGHT_KEYCODE, vec![xkb::keysyms::KEY_Alt_R]),
            ]
        };
        let tap = |t: &mut TriggerState, code| {
            t.feed(&key(code, true), false, (0.0, 100.0).into());
            t.feed(&key(code, false), false, (0.0, 100.0).into())
        };
        let mut t = TriggerState::default();
        t.set_overlay_key("Super", keymap());
        assert_eq!(
            t.overlay_keycodes(),
            [SUPER_LEFT_KEYCODE, SUPER_RIGHT_KEYCODE]
        );
        t.set_overlay_key("Super_R", keymap());
        assert_eq!(t.overlay_keycodes(), [SUPER_RIGHT_KEYCODE]);
        assert_eq!(tap(&mut t, SUPER_LEFT_KEYCODE), TriggerAction::None);
        assert_eq!(tap(&mut t, SUPER_RIGHT_KEYCODE), TriggerAction::Toggle);
        t.set_overlay_key("not a key!", keymap());
        assert_eq!(t.overlay_keycodes(), [SUPER_RIGHT_KEYCODE], "kept");
        t.set_overlay_key("<Alt>Alt_R", keymap());
        assert_eq!(
            t.overlay_keycodes(),
            [ALT_RIGHT_KEYCODE],
            "modifiers dropped"
        );
        for off in ["", "disabled"] {
            t.set_overlay_key(off, keymap());
            assert!(t.overlay_keycodes().is_empty());
            assert_eq!(tap(&mut t, SUPER_LEFT_KEYCODE), TriggerAction::None);
            assert_eq!(tap(&mut t, SUPER_RIGHT_KEYCODE), TriggerAction::None);
        }
        t.set_overlay_key("0x86", keymap());
        assert_eq!(
            t.overlay_keycodes(),
            [SUPER_RIGHT_KEYCODE],
            "X keycode 0x86"
        );
    }

    #[test]
    fn lone_super_tap_toggles() {
        let mut triggers = TriggerState::default();
        assert_eq!(
            triggers.feed(&key(SUPER_LEFT_KEYCODE, true), false, (0.0, 100.0).into()),
            TriggerAction::None,
            "press alone arms without acting"
        );
        assert_eq!(
            triggers.feed(&key(SUPER_LEFT_KEYCODE, false), false, (0.0, 100.0).into()),
            TriggerAction::Toggle
        );
        // Right Super taps too.
        assert_eq!(
            triggers.feed(&key(SUPER_RIGHT_KEYCODE, true), true, (0.0, 100.0).into()),
            TriggerAction::None
        );
        assert_eq!(
            triggers.feed(&key(SUPER_RIGHT_KEYCODE, false), true, (0.0, 100.0).into()),
            TriggerAction::Toggle
        );
    }

    #[test]
    fn lone_super_tap_follows_the_chosen_action_and_combos_stay_shortcuts() {
        use tuna_shell_control::features::super_tap_action::SuperTapChoice;
        let at = (0.0, 100.0).into();
        let mut triggers = TriggerState::default();
        triggers.set_tap_action(SuperTapChoice::Switchblade);
        triggers.feed(&key(SUPER_LEFT_KEYCODE, true), false, at);
        assert_eq!(
            triggers.feed(&key(SUPER_LEFT_KEYCODE, false), false, at),
            TriggerAction::Launcher
        );
        // Super+T is the client's or a shortcut's, whatever the tap does.
        triggers.feed(&key(SUPER_LEFT_KEYCODE, true), false, at);
        triggers.feed(&key(20, true), false, at);
        assert_eq!(
            triggers.feed(&key(SUPER_LEFT_KEYCODE, false), false, at),
            TriggerAction::None
        );
        // Only the tap changes: the corner and Activities still toggle.
        assert_eq!(
            triggers.feed(&motion(2.0, 3.0), false, (0.0, 3.0).into()),
            TriggerAction::Open
        );
        triggers.set_tap_action(SuperTapChoice::Overview);
        triggers.feed(&key(SUPER_RIGHT_KEYCODE, true), false, at);
        assert_eq!(
            triggers.feed(&key(SUPER_RIGHT_KEYCODE, false), false, at),
            TriggerAction::Toggle
        );
    }

    #[test]
    fn super_combo_does_not_toggle() {
        let mut triggers = TriggerState::default();
        assert_eq!(
            triggers.feed(&key(SUPER_LEFT_KEYCODE, true), false, (0.0, 100.0).into()),
            TriggerAction::None
        );
        // Any other key in between cancels the tap (Super+T etc.).
        assert_eq!(
            triggers.feed(&key(20, true), false, (0.0, 100.0).into()),
            TriggerAction::None
        );
        assert_eq!(
            triggers.feed(&key(SUPER_LEFT_KEYCODE, false), false, (0.0, 100.0).into()),
            TriggerAction::None,
            "release after a combo is not a tap"
        );
    }

    #[test]
    fn hot_corner_follows_gnomes_setting() {
        let mut triggers = TriggerState::default();
        triggers.set_hot_corner(false);
        assert_eq!(
            triggers.feed(&motion(2.0, 3.0), false, (0.0, 3.0).into()),
            TriggerAction::None,
            "enable-hot-corners off"
        );
        triggers.set_hot_corner(true);
        assert_eq!(
            triggers.feed(&motion(2.0, 3.0), false, (0.0, 3.0).into()),
            TriggerAction::Open
        );
    }

    #[test]
    fn hot_corner_opens_only_when_closed() {
        let mut triggers = TriggerState::default();
        assert_eq!(
            triggers.feed(&motion(2.0, 3.0), false, (0.0, 3.0).into()),
            TriggerAction::Open
        );
        assert_eq!(
            triggers.feed(&motion(2.0, 3.0), true, (0.0, 3.0).into()),
            TriggerAction::None,
            "no re-open while already open"
        );
        assert_eq!(
            triggers.feed(&motion(400.0, 300.0), false, (0.0, 300.0).into()),
            TriggerAction::None
        );
    }

    #[test]
    fn a_client_drag_opens_a_pressure_only_corner_by_hover_and_pressure_never_closes_it() {
        let mut triggers = TriggerState::default();
        triggers.set_pressure_only(true);
        let pressure = ManagerInput::CornerPressure {
            pos: (0.0, 3.0).into(),
            time: 0,
        };
        let pointer = (0.0, 3.0).into();
        // Without a drag a native seat's corner is pressure's alone.
        assert_eq!(
            triggers.feed(&motion(2.0, 3.0), false, pointer),
            TriggerAction::None
        );
        assert_eq!(
            triggers.feed(&pressure, true, pointer),
            TriggerAction::Toggle
        );
        triggers.set_client_drag(true);
        assert_eq!(
            triggers.feed(&motion(2.0, 3.0), false, pointer),
            TriggerAction::Open
        );
        // The pressure after the hover does not undo it.
        assert_eq!(triggers.feed(&pressure, true, pointer), TriggerAction::None);
        assert_eq!(
            triggers.feed(&pressure, false, pointer),
            TriggerAction::Toggle
        );
        // GNOME's setting still decides whether there is a corner.
        triggers.set_hot_corner(false);
        assert_eq!(
            triggers.feed(&motion(2.0, 3.0), false, pointer),
            TriggerAction::None
        );
        triggers.set_hot_corner(true);
        triggers.set_client_drag(false);
        assert_eq!(
            triggers.feed(&motion(2.0, 3.0), false, pointer),
            TriggerAction::None
        );
    }

    #[test]
    fn touch_motion_opens_hot_corner_only_during_client_drag() {
        let mut triggers = TriggerState::default();
        let touch_at = |x: f64, y: f64| ManagerInput::TouchMotion {
            slot: 0,
            pos: (x, y).into(),
            time: 0,
        };
        let far_pointer = (600.0, 600.0).into();
        // Plain touch motion never trips the hot corner (pressure-only or not).
        for pressure_only in [false, true] {
            triggers.set_pressure_only(pressure_only);
            assert_eq!(
                triggers.feed(&touch_at(2.0, 3.0), false, far_pointer),
                TriggerAction::None
            );
        }
        // A client drag opens it, even when pressure-only is set, and only
        // while the overview is closed and hot corners are enabled.
        triggers.set_client_drag(true);
        assert_eq!(
            triggers.feed(&touch_at(2.0, 3.0), false, far_pointer),
            TriggerAction::Open
        );
        assert_eq!(
            triggers.feed(&touch_at(2.0, 3.0), true, far_pointer),
            TriggerAction::None
        );
        assert_eq!(
            triggers.feed(&touch_at(20.0, 3.0), false, far_pointer),
            TriggerAction::None
        );
        triggers.set_hot_corner(false);
        assert_eq!(
            triggers.feed(&touch_at(2.0, 3.0), false, far_pointer),
            TriggerAction::None
        );
    }

    #[test]
    fn activities_triggers_reject_outside_and_nonfinite_coordinates() {
        let mut triggers = TriggerState::default();
        for outside in [-1.0, f64::NEG_INFINITY, f64::INFINITY, f64::NAN] {
            for pos in [(outside, 2.0), (2.0, outside)] {
                assert_eq!(
                    triggers.feed(&motion(pos.0, pos.1), false, pos.into()),
                    TriggerAction::None,
                    "motion outside the corner: {pos:?}"
                );
                assert_eq!(
                    triggers.feed(&button(true), false, pos.into()),
                    TriggerAction::None,
                    "click outside the Activities strip: {pos:?}"
                );
            }
        }
        for pos in [(HOT_CORNER_PX, 0.0), (0.0, HOT_CORNER_PX)] {
            assert_eq!(
                triggers.feed(&motion(pos.0, pos.1), false, pos.into()),
                TriggerAction::None,
                "corner upper bound is exclusive"
            );
        }
        for pos in [(ACTIVITIES_WIDTH_PX, 0.0), (0.0, ACTIVITIES_STRIP_PX)] {
            assert_eq!(
                triggers.feed(&button(true), false, pos.into()),
                TriggerAction::None,
                "strip upper bound is exclusive"
            );
        }
        for pos in [(0.0, 0.0), (HOT_CORNER_PX - 0.5, HOT_CORNER_PX - 0.5)] {
            assert_eq!(
                triggers.feed(&motion(pos.0, pos.1), false, pos.into()),
                TriggerAction::Open,
                "valid corner remains active"
            );
        }
        assert_eq!(
            triggers.feed(
                &button(true),
                false,
                (ACTIVITIES_WIDTH_PX - 0.5, ACTIVITIES_STRIP_PX - 0.5).into(),
            ),
            TriggerAction::Toggle,
            "valid Activities click remains active"
        );
    }

    /// A menu placed ahead of Activities (Bluefin's logo menu, left box
    /// index 0) owns its own presses: once the shell reports where it
    /// drew Activities, only that span toggles the overview or takes a
    /// held drag, on the primary output and mirrored in right-to-left.
    #[test]
    fn activities_bounds_move_the_strip_past_a_menu_ahead_of_it() {
        use smithay::utils::Rectangle;
        let primary = || {
            [
                (Rectangle::new((0, 0).into(), (1280, 800).into()), true),
                (Rectangle::new((1280, 0).into(), (1280, 800).into()), false),
            ]
            .into_iter()
        };
        let press = |triggers: &mut TriggerState, x: f64| {
            let action =
                triggers.feed_on_outputs(&button(true), false, (x, 10.0).into(), primary());
            triggers.feed_on_outputs(&button(false), false, (x, 10.0).into(), primary());
            action
        };
        let mut triggers = TriggerState::default();
        assert_eq!(press(&mut triggers, 10.0), TriggerAction::Toggle);
        // Menu 0..44, Activities 44..130.
        triggers.set_activities_bounds(44, 86);
        assert_eq!(
            press(&mut triggers, 10.0),
            TriggerAction::None,
            "the menu's press"
        );
        assert_eq!(press(&mut triggers, 43.5), TriggerAction::None);
        assert_eq!(press(&mut triggers, 44.0), TriggerAction::Toggle);
        assert_eq!(
            press(&mut triggers, 120.0),
            TriggerAction::Toggle,
            "past the old 96 px"
        );
        assert_eq!(press(&mut triggers, 130.0), TriggerAction::None);
        assert_eq!(
            press(&mut triggers, 1290.0),
            TriggerAction::None,
            "not the primary"
        );
        assert!(triggers.activities_at((60.0, 10.0).into(), primary()));
        assert!(!triggers.activities_at((20.0, 10.0).into(), primary()));
        assert!(!triggers.activities_at((60.0, 40.0).into(), primary()));
        // The output-less path follows too.
        assert_eq!(
            triggers.feed(&button(true), false, (20.0, 10.0).into()),
            TriggerAction::None
        );
        assert_eq!(
            triggers.feed(&button(true), false, (50.0, 10.0).into()),
            TriggerAction::Toggle
        );
        // Right to left: the span counts from the right edge.
        triggers.set_right_to_left(true);
        assert_eq!(press(&mut triggers, 1270.0), TriggerAction::None);
        assert_eq!(press(&mut triggers, 1200.0), TriggerAction::Toggle);
        assert_eq!(press(&mut triggers, 1140.0), TriggerAction::None);
    }

    #[test]
    fn strip_click_toggles_and_disarms_super() {
        let mut triggers = TriggerState::default();
        assert_eq!(
            triggers.feed(&key(SUPER_LEFT_KEYCODE, true), false, (0.0, 100.0).into()),
            TriggerAction::None
        );
        // Click in the Activities strip: toggles, and the earlier Super
        // press must not linger as an armed tap.
        assert_eq!(
            triggers.feed(&button(true), false, (0.0, 10.0).into()),
            TriggerAction::Toggle
        );
        assert_eq!(
            triggers.feed(&key(SUPER_LEFT_KEYCODE, false), false, (0.0, 100.0).into()),
            TriggerAction::None,
            "strip click consumed the armed Super"
        );
        // Clicks in the strip right of Activities (clock, indicators)
        // belong to the shell and never toggle.
        assert_eq!(
            triggers.feed(&button(true), false, (640.0, 10.0).into()),
            TriggerAction::None
        );
        // Clicks below the strip do nothing.
        assert_eq!(
            triggers.feed(&button(true), false, (0.0, 200.0).into()),
            TriggerAction::None
        );
        // Releases never toggle.
        assert_eq!(
            triggers.feed(&button(false), false, (0.0, 10.0).into()),
            TriggerAction::None
        );
    }

    // `x11_surfaces` feeds the frame-callback loop in
    // `Runtime::render`. Only the no-X11-window side is coverable
    // here: `X11Surface` needs a live X connection, so no headed
    // entry can be fabricated headlessly.
    #[cfg(feature = "xwayland")]
    #[test]
    fn x11_surfaces_empty_for_empty_manager() {
        let mut compositor = crate::TestCompositor::new();
        let manager = compositor.window_manager();
        assert_eq!(manager.x11_surfaces().len(), 0);
    }

    #[cfg(feature = "xwayland")]
    #[test]
    fn x11_surfaces_empty_after_reconcile_without_windows() {
        // A reconcile tick with no live surfaces maps nothing, so the
        // frame-callback input stays empty.
        let mut compositor = crate::TestCompositor::new();
        let mut manager = compositor.window_manager();
        manager.reconcile(&mut compositor.state);
        assert!(manager.x11_surfaces().is_empty());
    }
}

#[cfg(test)]
mod resize_tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn each_edge_moves_only_its_side() {
        let r = rect(100, 100, 400, 300);
        assert_eq!(resized(r, EDGE_RIGHT, 50, 0), rect(100, 100, 450, 300));
        assert_eq!(resized(r, EDGE_BOTTOM, 0, 20), rect(100, 100, 400, 320));
        assert_eq!(resized(r, EDGE_LEFT, 50, 0), rect(150, 100, 350, 300));
        assert_eq!(resized(r, EDGE_TOP, 0, -20), rect(100, 80, 400, 320));
        assert_eq!(
            resized(r, EDGE_TOP | EDGE_LEFT, 10, 10),
            rect(110, 110, 390, 290)
        );
    }

    #[test]
    fn resize_never_goes_below_the_minimum() {
        let r = rect(0, 0, 400, 300);
        let tiny = resized(r, EDGE_LEFT | EDGE_TOP, 1000, 1000);
        assert_eq!((tiny.size.w, tiny.size.h), MIN_WINDOW_SIZE);
        assert_eq!(
            tiny.loc,
            (400 - MIN_WINDOW_SIZE.0, 300 - MIN_WINDOW_SIZE.1).into()
        );
    }
}

/// The size of a surface's committed buffer, in surface coordinates:
/// the whole surface, client-side shadows included (the extent GNOME's
/// `meta_window_get_buffer_rect` covers). `None` before the first buffer.
pub(crate) fn buffer_size(surface: &WlSurface) -> Option<Size<i32, Logical>> {
    smithay::backend::renderer::utils::with_renderer_surface_state(surface, |s| s.surface_size())
        .flatten()
}

/// Whether a window's client has acknowledged and committed a configure
/// with no size, so its buffer is now the size it picked itself.
fn answered_own_size(window: &ManagedWindow) -> bool {
    match window.surface.underlying_surface() {
        WindowSurface::Wayland(toplevel) => toplevel.current_state().size.is_none(),
        #[cfg(feature = "xwayland")]
        WindowSurface::X11(_) => true,
    }
}

/// The size a client committed for its window: its xdg window geometry,
/// else its buffer's size. `None` before the first buffer.
pub(crate) fn committed_size(
    surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
) -> Option<Size<i32, Logical>> {
    let buffer = buffer_size(surface)?;
    let geometry = smithay::wayland::compositor::with_states(surface, |states| {
        states
            .cached_state
            .get::<smithay::wayland::shell::xdg::SurfaceCachedState>()
            .current()
            .geometry
    });
    Some(geometry.map(|g| g.size).unwrap_or(buffer))
}

/// GNOME never inserts text into the unlock entry for a Super chord: a
/// chord with the logo modifier that no lock-mode grab claimed (Super+Shift+V
/// with the clipboard history, which is not bound while locked) is dropped
/// instead of reaching the lock surface as a plain "V". Modifier keys
/// themselves still pass so the client tracks the modifier state.
fn lock_super_chord_is_swallowed(mods: u32, raw: &[u32]) -> bool {
    let modifier_key = raw
        .iter()
        .all(|k| (0xffe1..=0xffee).contains(k) || *k == 0xfe03);
    mods & tuna_shell_control::MOD_LOGO != 0 && !raw.is_empty() && !modifier_key
}

/// GNOME normal/dialog/modal-dialog/utility eligibility. X11 modal dialogs
/// retain the Dialog window type; missing type defaults to Normal per EWMH.
#[cfg(feature = "xwayland")]
fn introspect_x11_type(kind: Option<WmWindowType>) -> bool {
    matches!(
        kind,
        None | Some(WmWindowType::Normal | WmWindowType::Dialog | WmWindowType::Utility)
    )
}

#[cfg(all(test, feature = "xwayland"))]
mod introspect_type_tests {
    use super::*;

    #[test]
    fn gnome_picker_excludes_auxiliary_x11_roles_but_keeps_dialogs() {
        for kind in [
            None,
            Some(WmWindowType::Normal),
            Some(WmWindowType::Dialog),
            Some(WmWindowType::Utility),
        ] {
            assert!(introspect_x11_type(kind), "eligible type {kind:?}");
        }
        for kind in [
            WmWindowType::Desktop,
            WmWindowType::Dock,
            WmWindowType::Combo,
            WmWindowType::Dnd,
            WmWindowType::DropdownMenu,
            WmWindowType::Menu,
            WmWindowType::Notification,
            WmWindowType::PopupMenu,
            WmWindowType::Splash,
            WmWindowType::Toolbar,
            WmWindowType::Tooltip,
        ] {
            assert!(!introspect_x11_type(Some(kind)), "auxiliary type {kind:?}");
        }
    }

    #[test]
    fn x11_edge_constraints_are_gtks_bits_for_each_layout() {
        // Floating: no tiled edge, every edge resizable.
        assert_eq!(
            x11_edge_constraints(&WindowLayout::Floating).to_gtk(),
            0b10_10_10_10
        );
        assert_eq!(
            x11_edge_constraints(&WindowLayout::Fullscreen).to_gtk(),
            0b10_10_10_10
        );
        // Maximized: every edge held by the monitor, tiled and fixed.
        assert_eq!(
            x11_edge_constraints(&WindowLayout::Maximized).to_gtk(),
            0b01_01_01_01
        );
        // A strip column: free on every edge like a floating window, so
        // its frame keeps its rounded corners and shadow (#1497).
        assert_eq!(
            x11_edge_constraints(&WindowLayout::Strip).to_gtk(),
            0b10_10_10_10
        );
        // A left half tile: left, bottom and top held, the right edge
        // free (bits from the top edge up: top, right, bottom, left).
        assert_eq!(
            x11_edge_constraints(&WindowLayout::Tiled(TileSide::Left)).to_gtk(),
            0b01_01_10_01
        );
        assert_eq!(
            x11_edge_constraints(&WindowLayout::Tiled(TileSide::Right)).to_gtk(),
            0b10_01_01_01
        );
    }
}

/// Mutter's decoration decision for one X11 window
/// ([`x11_wants_frame`]). Smithay's `is_decorated` is true when the
/// Motif hints ask for no decoration at all.
#[cfg(feature = "xwayland")]
fn x11_decorated(surface: &X11Surface) -> bool {
    x11_wants_frame(
        surface.window_type(),
        surface.is_override_redirect(),
        surface.is_decorated(),
    )
}

/// A `_NET_WM_MOVERESIZE` direction as the resize-edge bits the grab uses.
#[cfg(feature = "xwayland")]
fn x11_resize_edges(edge: ResizeEdge) -> u32 {
    match edge {
        ResizeEdge::Top => EDGE_TOP,
        ResizeEdge::Bottom => EDGE_BOTTOM,
        ResizeEdge::Left => EDGE_LEFT,
        ResizeEdge::Right => EDGE_RIGHT,
        ResizeEdge::TopLeft => EDGE_TOP | EDGE_LEFT,
        ResizeEdge::TopRight => EDGE_TOP | EDGE_RIGHT,
        ResizeEdge::BottomLeft => EDGE_BOTTOM | EDGE_LEFT,
        ResizeEdge::BottomRight => EDGE_BOTTOM | EDGE_RIGHT,
    }
}

#[cfg(all(test, feature = "xwayland"))]
#[test]
fn frame_edge_drags_resize_from_the_dragged_sides() {
    let rect = |x: i32, y: i32, w: i32, h: i32| {
        Rectangle::<i32, Logical>::new((x, y).into(), (w, h).into())
    };
    let start = rect(100, 100, 400, 300);
    // GTK's frame sends _NET_WM_MOVERESIZE with the edge under the
    // pointer; the grab moves exactly those sides.
    assert_eq!(
        resized(start, x11_resize_edges(ResizeEdge::BottomRight), 30, 20),
        rect(100, 100, 430, 320)
    );
    assert_eq!(
        resized(start, x11_resize_edges(ResizeEdge::TopLeft), 30, 20),
        rect(130, 120, 370, 280)
    );
    assert_eq!(
        resized(start, x11_resize_edges(ResizeEdge::Left), -40, 500),
        rect(60, 100, 440, 300)
    );
    assert_eq!(
        resized(start, x11_resize_edges(ResizeEdge::Top), 500, -40),
        rect(100, 60, 400, 340)
    );
    assert_eq!(
        resized(start, x11_resize_edges(ResizeEdge::Right), 25, 500),
        rect(100, 100, 425, 300)
    );
    assert_eq!(
        resized(start, x11_resize_edges(ResizeEdge::Bottom), 500, 25),
        rect(100, 100, 400, 325)
    );
    assert_eq!(
        resized(start, x11_resize_edges(ResizeEdge::TopRight), 10, 10),
        rect(100, 110, 410, 290)
    );
    assert_eq!(
        resized(start, x11_resize_edges(ResizeEdge::BottomLeft), 10, 10),
        rect(110, 100, 390, 310)
    );
}

/// Preserve dimensions absent from X11's ConfigureRequest value mask.
#[cfg(feature = "xwayland")]
fn requested_x11_size(
    current: Size<i32, Logical>,
    width: Option<u32>,
    height: Option<u32>,
) -> Size<i32, Logical> {
    let dimension = |value: Option<u32>, fallback| {
        value
            .and_then(|value| i32::try_from(value).ok())
            .filter(|value| *value > 0)
            .unwrap_or(fallback)
    };
    (dimension(width, current.w), dimension(height, current.h)).into()
}

#[cfg(all(test, feature = "xwayland"))]
#[test]
fn x11_size_requests_preserve_unspecified_and_invalid_dimensions() {
    let current = (640, 420).into();
    assert_eq!(
        requested_x11_size(current, Some(1100), None),
        (1100, 420).into()
    );
    assert_eq!(
        requested_x11_size(current, None, Some(700)),
        (640, 700).into()
    );
    assert_eq!(
        requested_x11_size(current, Some(0), Some(u32::MAX)),
        current
    );
    assert_eq!(
        requested_x11_size((1, 1).into(), Some(1100), Some(700)),
        (1100, 700).into()
    );
}

/// Where scroll mode opens a new window (PaperWM `open-window-position`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpenWindowPosition {
    /// A new column right of the focused one.
    #[default]
    Right,
    /// A new column left of the focused one.
    Left,
    /// A new first column.
    Start,
    /// A new last column.
    End,
    /// Into the focused column, below the focused window.
    Below,
    /// Into the focused column, above the focused window.
    Above,
}

impl OpenWindowPosition {
    /// The `org.tuna.shell.strip open-window-position` nick.
    pub fn nick(self) -> &'static str {
        match self {
            Self::Right => "right",
            Self::Left => "left",
            Self::Start => "start",
            Self::End => "end",
            Self::Below => "below",
            Self::Above => "above",
        }
    }

    /// Parse a nick; unknown values fall back to the default.
    pub fn from_nick(nick: &str) -> Self {
        match nick {
            "left" => Self::Left,
            "start" => Self::Start,
            "end" => Self::End,
            "below" => Self::Below,
            "above" => Self::Above,
            _ => Self::Right,
        }
    }

    /// The next value in the Super+Shift+W cycle.
    pub fn next(self) -> Self {
        match self {
            Self::Right => Self::Left,
            Self::Left => Self::Start,
            Self::Start => Self::End,
            Self::End => Self::Below,
            Self::Below => Self::Above,
            Self::Above => Self::Right,
        }
    }
}
