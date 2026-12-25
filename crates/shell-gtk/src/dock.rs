//! Tuna's built-in Dash to Dock (github.com/micheleg/dash-to-dock): the
//! overview's dash stays on screen outside the overview as a dock on the
//! bottom, left, right or top edge, dodging windows (intellihide),
//! hiding until the pointer reaches its edge (autohide), or fixed with a
//! strut that maximized windows keep clear of.
//!
//! GNOME Shell 51 has no dock, so it is off by default: the
//! `org.tuna.shell.dock enabled` key, or the extension's own UUID in
//! `org.gnome.shell enabled-extensions` (as the Extensions app leaves it),
//! turns it on. Every other key is Dash to Dock's own, with its name,
//! type, enum nicks and default, and the schema lives at the extension's
//! dconf path (`/org/gnome/shell/extensions/dash-to-dock/`), so a user's
//! existing Dash to Dock settings and `dconf write` recipes carry over
//! (`docs/dock-and-blur.md` lists the keys Tuna reads).
//!
//! The compositor reports which windows reach the dock surface
//! (`DockOverlap`, per output); [`wants_shown`] turns that, the
//! settings and the pointer into whether the dock shows. A hidden dock
//! is unmapped: the compositor keeps measuring overlap against where it
//! last was, and a 1 px surface along its screen edge takes the pointer,
//! to reveal it. (Fading the dock out instead does not work: GTK 4.14
//! attaches no new buffer when a window draws nothing at all, so the
//! last frame of the dock stayed on screen.)

use crate::gtk;
use gtk::prelude::*;
use gtk4_layer_shell::{Edge, LayerShell};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};

/// Tuna's dock settings, at Dash to Dock's dconf path.
pub const SCHEMA: &str = "org.tuna.shell.dock";
/// GNOME Shell's extension list.
const SHELL_SCHEMA: &str = "org.gnome.shell";
/// The extensions whose enabling turns the dock on: Dash to Dock, and
/// Ubuntu's fork of it.
pub const EXTENSION_UUIDS: [&str; 2] = ["dash-to-dock@micxgx.gmail.com", "ubuntu-dock@ubuntu.com"];
/// Icon sizes Dash to Dock snaps to when it shrinks icons to fit
/// (`docking.js` `iconSizes` via `dash.js` `_availableIconSizes`).
const ICON_SIZES: [i32; 8] = [16, 22, 24, 32, 48, 64, 96, 128];
/// Pixels a dash tile adds around its icon: the icon box's 6 px padding
/// and the tile's 2 px margins on each side (style.css `.overview-dash`).
pub const TILE_CHROME: i32 = 16;
/// The dash background's padding along its length, both ends together.
const DASH_PADDING: i32 = 20;
/// The strip along the screen edge that reveals a hidden dock.
pub const REVEAL_STRIP: i32 = 1;

/// Dash to Dock's `dock-position`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Position {
    Top,
    Right,
    #[default]
    Bottom,
    Left,
}

impl Position {
    fn from_nick(nick: &str) -> Self {
        match nick {
            "TOP" => Self::Top,
            "RIGHT" => Self::Right,
            "LEFT" => Self::Left,
            _ => Self::Bottom,
        }
    }

    /// The screen edge the dock sits on.
    pub fn edge(self) -> Edge {
        match self {
            Self::Top => Edge::Top,
            Self::Right => Edge::Right,
            Self::Bottom => Edge::Bottom,
            Self::Left => Edge::Left,
        }
    }

    /// The edges perpendicular to it, which an extended dock spans.
    pub fn across(self) -> [Edge; 2] {
        if self.vertical() {
            [Edge::Top, Edge::Bottom]
        } else {
            [Edge::Left, Edge::Right]
        }
    }

    /// Whether the dock runs down a side of the screen.
    pub fn vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }

    /// The side its items' labels and menus open on: away from the edge.
    pub fn inward(self) -> gtk::PositionType {
        match self {
            Self::Top => gtk::PositionType::Bottom,
            Self::Right => gtk::PositionType::Left,
            Self::Bottom => gtk::PositionType::Top,
            Self::Left => gtk::PositionType::Right,
        }
    }

    /// Its CSS class on the dash window.
    pub fn class(self) -> &'static str {
        match self {
            Self::Top => "dock-top",
            Self::Right => "dock-right",
            Self::Bottom => "dock-bottom",
            Self::Left => "dock-left",
        }
    }
}

/// Dash to Dock's `intellihide-mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IntellihideMode {
    AllWindows,
    #[default]
    FocusApplicationWindows,
    MaximizedWindows,
    /// Only windows kept above others; Tuna has none it tracks apart, so
    /// this dodges maximized and fullscreen ones (see the docs).
    AlwaysOnTop,
}

impl IntellihideMode {
    fn from_nick(nick: &str) -> Self {
        match nick {
            "ALL_WINDOWS" => Self::AllWindows,
            "MAXIMIZED_WINDOWS" => Self::MaximizedWindows,
            "ALWAYS_ON_TOP" => Self::AlwaysOnTop,
            _ => Self::FocusApplicationWindows,
        }
    }
}

/// Dash to Dock's `click-action` (and the shift and middle variants):
/// what a press on a running app's icon does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClickAction {
    /// "Raise window": GNOME's own activation.
    Skip,
    Minimize,
    Launch,
    #[default]
    CycleWindows,
    MinimizeOrOverview,
    /// The previews actions open the window-preview menu
    /// (`dock_previews.rs`).
    Previews,
    MinimizeOrPreviews,
    FocusOrPreviews,
    /// Tuna's overview stands in for Dash to Dock's app spread.
    FocusOrAppSpread,
    FocusMinimizeOrPreviews,
    FocusMinimizeOrAppSpread,
    Quit,
}

impl ClickAction {
    fn from_nick(nick: &str) -> Option<Self> {
        Some(match nick {
            "skip" => Self::Skip,
            "minimize" => Self::Minimize,
            "launch" => Self::Launch,
            "cycle-windows" => Self::CycleWindows,
            "minimize-or-overview" => Self::MinimizeOrOverview,
            "previews" => Self::Previews,
            "minimize-or-previews" => Self::MinimizeOrPreviews,
            "focus-or-previews" => Self::FocusOrPreviews,
            "focus-or-appspread" => Self::FocusOrAppSpread,
            "focus-minimize-or-previews" => Self::FocusMinimizeOrPreviews,
            "focus-minimize-or-appspread" => Self::FocusMinimizeOrAppSpread,
            "quit" => Self::Quit,
            _ => return None,
        })
    }
}

/// Dash to Dock's `scroll-action`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollAction {
    #[default]
    DoNothing,
    CycleWindows,
    SwitchWorkspace,
}

impl ScrollAction {
    fn from_nick(nick: &str) -> Self {
        match nick {
            "cycle-windows" => Self::CycleWindows,
            "switch-workspace" => Self::SwitchWorkspace,
            _ => Self::DoNothing,
        }
    }
}

/// Dash to Dock's `running-indicator-style`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IndicatorStyle {
    /// GNOME's one dot.
    #[default]
    Default,
    /// One mark per window, up to four: dots, squares or dashes.
    Dots,
    Squares,
    Dashes,
    /// One bar along the icon's edge, split per window.
    Segmented,
    /// One bar along the icon's edge.
    Solid,
}

impl IndicatorStyle {
    /// Dash to Dock's nicks; CILIORA, METRO and BINARY draw as DOTS, and
    /// DOT as GNOME's one dot.
    fn from_nick(nick: &str) -> Self {
        match nick {
            "DOTS" | "CILIORA" | "METRO" | "BINARY" => Self::Dots,
            "SQUARES" => Self::Squares,
            "DASHES" => Self::Dashes,
            "SEGMENTED" => Self::Segmented,
            "SOLID" => Self::Solid,
            _ => Self::Default,
        }
    }

    /// The CSS class of its marks, and how many a running app with
    /// `windows` windows shows.
    pub fn marks(self, windows: usize) -> (&'static str, usize) {
        let shown = windows.clamp(1, 4);
        match self {
            Self::Default => ("dock-mark-dot", 1),
            Self::Dots => ("dock-mark-dot", shown),
            Self::Squares => ("dock-mark-square", shown),
            Self::Dashes => ("dock-mark-dash", shown),
            Self::Segmented => ("dock-mark-segment", shown),
            Self::Solid => ("dock-mark-solid", 1),
        }
    }
}

/// What a press on a dock icon does, for its app's windows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// GNOME's activation (launch a stopped app, raise a running one).
    Default,
    /// A new instance.
    Launch,
    /// Focus this window.
    Activate(u64),
    /// Minimize these windows.
    Minimize(Vec<u64>),
    /// Close these windows (Quit).
    Close(Vec<u64>),
    /// Open the overview (Dash to Dock's app spread).
    Overview,
    /// Toggle the app's window-preview menu (`dock_previews.rs`).
    Previews,
}

/// How an icon was clicked, for the actions that care.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Click {
    /// The primary button, without Shift or Ctrl.
    pub plain: bool,
    /// The overview is open.
    pub overview: bool,
    /// The app's window that demands attention.
    pub urgent: Option<u64>,
}

impl Click {
    /// A plain click on the desktop, nothing urgent.
    #[cfg(test)]
    pub const PLAIN: Self = Self {
        plain: true,
        overview: false,
        urgent: None,
    };
}

/// The window after `focused` among `windows` in creation order,
/// wrapping (`backward`: before it). Dash to Dock cycles in a stable
/// order, not in focus order, so repeated presses visit every window.
pub fn cycle(windows: &[u64], focused: Option<u64>, backward: bool) -> Option<u64> {
    let mut sorted = windows.to_vec();
    sorted.sort_unstable();
    let at = focused.and_then(|f| sorted.iter().position(|w| *w == f));
    let n = sorted.len();
    match at {
        _ if n == 0 => None,
        None => sorted.first().copied(),
        Some(at) if backward => Some(sorted[(at + n - 1) % n]),
        Some(at) => Some(sorted[(at + 1) % n]),
    }
}

/// Dash to Dock's `activate` for `action` (`appIcons.js`): `windows`
/// are the app's windows, most recently used first, and `focused` the
/// focused window. A stopped app always takes GNOME's launch.
pub fn plan_click(
    action: ClickAction,
    windows: &[u64],
    focused: Option<u64>,
    click: Click,
) -> Plan {
    use ClickAction as A;
    if windows.is_empty() {
        return Plan::Default;
    }
    let app_focused = focused.is_some_and(|f| windows.contains(&f));
    let recent = Plan::Activate(windows[0]);
    let single = windows.len() == 1;
    let minimize = || Plan::Minimize(windows.to_vec());
    // Several windows, or a click that asks for the menu of one.
    let menu = !single || !click.plain;
    match action {
        A::Skip => Plan::Default,
        A::Launch => Plan::Launch,
        A::Quit => Plan::Close(windows.to_vec()),
        A::Previews if click.overview => recent,
        A::Previews => match click.urgent {
            Some(urgent) => Plan::Activate(urgent),
            None if menu => Plan::Previews,
            None => recent,
        },
        A::MinimizeOrPreviews if menu => Plan::Previews,
        _ if !app_focused => recent,
        A::FocusOrPreviews | A::FocusMinimizeOrPreviews if menu => Plan::Previews,
        A::FocusOrPreviews => recent,
        A::Minimize | A::MinimizeOrPreviews | A::FocusMinimizeOrPreviews => minimize(),
        A::CycleWindows => cycle(windows, focused, false).map_or(Plan::Default, Plan::Activate),
        A::MinimizeOrOverview | A::FocusMinimizeOrAppSpread if single => minimize(),
        A::FocusOrAppSpread if single => recent,
        A::MinimizeOrOverview | A::FocusOrAppSpread | A::FocusMinimizeOrAppSpread => Plan::Overview,
    }
}

/// What scrolling over the dock does: cycle the app's windows under the
/// pointer, or switch workspace (`scroll-action`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollPlan {
    Nothing,
    Activate(u64),
    /// One workspace down (positive) or up.
    Workspace(i32),
}

/// `scroll-action` for a scroll of `dy` over an icon with `windows`.
pub fn plan_scroll(
    action: ScrollAction,
    windows: &[u64],
    focused: Option<u64>,
    dy: f64,
) -> ScrollPlan {
    if dy == 0.0 || !dy.is_finite() {
        return ScrollPlan::Nothing;
    }
    match action {
        ScrollAction::DoNothing => ScrollPlan::Nothing,
        ScrollAction::SwitchWorkspace => ScrollPlan::Workspace(if dy > 0.0 { 1 } else { -1 }),
        ScrollAction::CycleWindows => {
            cycle(windows, focused, dy < 0.0).map_or(ScrollPlan::Nothing, ScrollPlan::Activate)
        }
    }
}

/// The [`SCHEMA`] keys Tuna reads, with Dash to Dock's defaults.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Prefs {
    /// Tuna's own switch (or the extension enabled in GNOME Shell's list).
    pub enabled: bool,
    pub position: Position,
    pub dock_fixed: bool,
    pub autohide: bool,
    pub intellihide: bool,
    pub intellihide_mode: IntellihideMode,
    pub autohide_in_fullscreen: bool,
    /// `show-delay`, `hide-delay` and `animation-time`, in milliseconds.
    pub show_delay_ms: u32,
    pub hide_delay_ms: u32,
    pub animation_ms: u32,
    pub extend_height: bool,
    pub height_fraction: f64,
    pub max_icon_size: i32,
    pub icon_size_fixed: bool,
    pub show_show_apps_button: bool,
    pub show_running: bool,
    pub show_favorites: bool,
    pub show_apps_at_top: bool,
    pub show_trash: bool,
    pub show_mounts: bool,
    pub show_mounts_only_mounted: bool,
    pub show_mounts_network: bool,
    pub click_action: ClickAction,
    pub shift_click_action: ClickAction,
    pub middle_click_action: ClickAction,
    pub shift_middle_click_action: ClickAction,
    pub scroll_action: ScrollAction,
    pub indicator: IndicatorStyle,
    pub require_pressure: bool,
    /// `pressure-threshold`, logical pixels.
    pub pressure_threshold: u32,
    pub multi_monitor: bool,
}

impl Default for Prefs {
    /// Dash to Dock's defaults, off until enabled.
    fn default() -> Self {
        Self {
            enabled: false,
            position: Position::Bottom,
            dock_fixed: false,
            autohide: true,
            intellihide: true,
            intellihide_mode: IntellihideMode::FocusApplicationWindows,
            autohide_in_fullscreen: false,
            show_delay_ms: 250,
            hide_delay_ms: 200,
            animation_ms: 200,
            extend_height: false,
            height_fraction: 0.9,
            max_icon_size: 48,
            icon_size_fixed: false,
            show_show_apps_button: true,
            show_running: true,
            show_favorites: true,
            show_apps_at_top: false,
            show_trash: true,
            show_mounts: true,
            show_mounts_only_mounted: true,
            show_mounts_network: false,
            click_action: ClickAction::CycleWindows,
            shift_click_action: ClickAction::Minimize,
            middle_click_action: ClickAction::Launch,
            shift_middle_click_action: ClickAction::Launch,
            scroll_action: ScrollAction::DoNothing,
            indicator: IndicatorStyle::Default,
            require_pressure: true,
            pressure_threshold: 100,
            multi_monitor: false,
        }
    }
}

/// Seconds as whole milliseconds, bounded to a minute.
fn millis(seconds: f64) -> u32 {
    if seconds.is_finite() {
        (seconds.clamp(0.0, 60.0) * 1000.0).round() as u32
    } else {
        0
    }
}

impl Prefs {
    /// The keys in `settings`, and the extension list in `shell`; a
    /// missing schema or key reads as its default, so without the schema
    /// the shell stays GNOME's.
    pub fn read(settings: Option<&gio::Settings>, shell: Option<&gio::Settings>) -> Self {
        let defaults = Self::default();
        let mut prefs = defaults;
        prefs.enabled = extension_enabled(shell);
        let Some(settings) = settings else {
            return prefs;
        };
        let Some(schema) = settings.settings_schema() else {
            return prefs;
        };
        let has = |name: &str| schema.has_key(name);
        let flag = |name: &str, default: bool| {
            if has(name) {
                settings.boolean(name)
            } else {
                default
            }
        };
        let seconds = |name: &str, default: u32| {
            if has(name) {
                millis(settings.double(name))
            } else {
                default
            }
        };
        let nick = |name: &str| has(name).then(|| settings.string(name).to_string());
        prefs.enabled |= flag("enabled", false);
        prefs.position =
            nick("dock-position").map_or(defaults.position, |n| Position::from_nick(&n));
        prefs.dock_fixed = flag("dock-fixed", defaults.dock_fixed);
        prefs.autohide = flag("autohide", defaults.autohide);
        prefs.intellihide = flag("intellihide", defaults.intellihide);
        prefs.intellihide_mode = nick("intellihide-mode").map_or(defaults.intellihide_mode, |n| {
            IntellihideMode::from_nick(&n)
        });
        prefs.autohide_in_fullscreen =
            flag("autohide-in-fullscreen", defaults.autohide_in_fullscreen);
        prefs.show_delay_ms = seconds("show-delay", defaults.show_delay_ms);
        prefs.hide_delay_ms = seconds("hide-delay", defaults.hide_delay_ms);
        prefs.animation_ms = seconds("animation-time", defaults.animation_ms);
        prefs.extend_height = flag("extend-height", defaults.extend_height);
        if has("height-fraction") {
            let fraction = settings.double("height-fraction");
            prefs.height_fraction = if fraction.is_finite() {
                fraction.clamp(0.1, 1.0)
            } else {
                defaults.height_fraction
            };
        }
        if has("dash-max-icon-size") {
            prefs.max_icon_size = settings.int("dash-max-icon-size").clamp(16, 128);
        }
        prefs.icon_size_fixed = flag("icon-size-fixed", defaults.icon_size_fixed);
        prefs.show_show_apps_button = flag("show-show-apps-button", defaults.show_show_apps_button);
        prefs.show_running = flag("show-running", defaults.show_running);
        prefs.show_favorites = flag("show-favorites", defaults.show_favorites);
        prefs.show_apps_at_top = flag("show-apps-at-top", defaults.show_apps_at_top);
        prefs.show_trash = flag("show-trash", defaults.show_trash);
        prefs.show_mounts = flag("show-mounts", defaults.show_mounts);
        prefs.show_mounts_only_mounted = flag(
            "show-mounts-only-mounted",
            defaults.show_mounts_only_mounted,
        );
        prefs.show_mounts_network = flag("show-mounts-network", defaults.show_mounts_network);
        let click = |name: &str, default: ClickAction| {
            nick(name)
                .and_then(|n| ClickAction::from_nick(&n))
                .unwrap_or(default)
        };
        prefs.click_action = click("click-action", defaults.click_action);
        prefs.shift_click_action = click("shift-click-action", defaults.shift_click_action);
        prefs.middle_click_action = click("middle-click-action", defaults.middle_click_action);
        prefs.shift_middle_click_action = click(
            "shift-middle-click-action",
            defaults.shift_middle_click_action,
        );
        prefs.scroll_action =
            nick("scroll-action").map_or(defaults.scroll_action, |n| ScrollAction::from_nick(&n));
        prefs.indicator = nick("running-indicator-style")
            .map_or(defaults.indicator, |n| IndicatorStyle::from_nick(&n));
        prefs.require_pressure = flag("require-pressure-to-show", defaults.require_pressure);
        if has("pressure-threshold") {
            let threshold = settings.double("pressure-threshold");
            prefs.pressure_threshold = if threshold.is_finite() {
                threshold.clamp(1.0, 2000.0).round() as u32
            } else {
                defaults.pressure_threshold
            };
        }
        prefs.multi_monitor = flag("multi-monitor", defaults.multi_monitor);
        prefs
    }
}

/// Whether GNOME Shell's extension list enables Dash to Dock.
fn extension_enabled(shell: Option<&gio::Settings>) -> bool {
    shell_extension_enabled(shell, &EXTENSION_UUIDS)
}

/// Whether GNOME Shell's extension list (`org.gnome.shell`) enables one
/// of `uuids`: in `enabled-extensions`, not in `disabled-extensions`, with
/// user extensions allowed.
pub fn shell_extension_enabled(shell: Option<&gio::Settings>, uuids: &[&str]) -> bool {
    let Some(shell) = shell else {
        return false;
    };
    let Some(schema) = shell.settings_schema() else {
        return false;
    };
    let list = |name: &str| -> Vec<String> {
        if schema.has_key(name) {
            shell.strv(name).iter().map(|s| s.to_string()).collect()
        } else {
            Vec::new()
        }
    };
    if schema.has_key("disable-user-extensions") && shell.boolean("disable-user-extensions") {
        return false;
    }
    // Only a list the user set: an image that enables an extension for its
    // GNOME session by default (TunaOS Marlin, Ubuntu) leaves Tuna's
    // session GNOME 51's until the user asks.
    let enabled: Vec<String> = if schema.has_key("enabled-extensions") {
        shell
            .user_value("enabled-extensions")
            .and_then(|value| value.get::<Vec<String>>())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let disabled = list("disabled-extensions");
    uuids
        .iter()
        .any(|uuid| enabled.iter().any(|e| e == uuid) && !disabled.iter().any(|d| d == uuid))
}

/// Which windows reach the dock (the compositor's `DockOverlap`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Overlap {
    pub any: bool,
    pub focused_app: bool,
    pub maximized: bool,
    pub fullscreen: bool,
}

impl Overlap {
    /// Whether intellihide in `mode` dodges these windows.
    pub fn dodges(self, mode: IntellihideMode) -> bool {
        match mode {
            IntellihideMode::AllWindows => self.any,
            IntellihideMode::FocusApplicationWindows => self.focused_app,
            IntellihideMode::MaximizedWindows | IntellihideMode::AlwaysOnTop => self.maximized,
        }
    }
}

/// What, besides the keys, decides whether the dock shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Conditions {
    /// The overview is open: the dock is its dash.
    pub overview: bool,
    pub overlap: Overlap,
    /// The pointer is on the shown dock, or revealed it at its edge.
    pub hovered: bool,
    /// A menu, label or drag of the dock is open.
    pub held: bool,
}

/// Whether the dock shows (`docking.js` `_updateDashVisibility` and the
/// autohide/intellihide `status`): always in the overview; never over a
/// fullscreen window unless `autohide-in-fullscreen` lets the edge reveal
/// it; always while fixed; while hovered or held; else not while
/// intellihide dodges a window, and not at all with autohide alone.
pub fn wants_shown(prefs: Prefs, now: Conditions) -> bool {
    if now.overview {
        return true;
    }
    let engaged = now.hovered || now.held;
    if now.overlap.fullscreen {
        return prefs.autohide_in_fullscreen && engaged;
    }
    if prefs.dock_fixed || engaged {
        return true;
    }
    if prefs.intellihide {
        return !now.overlap.dodges(prefs.intellihide_mode);
    }
    !prefs.autohide
}

/// The threshold the compositor's barrier takes (`SetDockPressure`): the
/// pressure in logical pixels while the dock asks for it, else 0 (the
/// strip reveals on rest, after `show-delay`).
pub fn pressure_threshold(prefs: Prefs) -> u32 {
    if prefs.enabled && prefs.autohide && prefs.require_pressure {
        prefs.pressure_threshold.max(1)
    } else {
        0
    }
}

/// The outputs that get a dock, primary first: every one with
/// `multi-monitor`, else the one `preferred-monitor-by-connector` names
/// (`primary`, or a connector that is not connected, is the primary).
/// `outputs` are `(connector, primary)`.
pub fn dock_outputs(multi: bool, preferred: &str, outputs: &[(String, bool)]) -> Vec<String> {
    let primary = outputs
        .iter()
        .find(|(_, p)| *p)
        .or(outputs.first())
        .map(|(name, _)| name.clone());
    let Some(primary) = primary else {
        return Vec::new();
    };
    if multi {
        let mut all = vec![primary.clone()];
        all.extend(
            outputs
                .iter()
                .map(|(n, _)| n.clone())
                .filter(|n| *n != primary),
        );
        return all;
    }
    if preferred != "primary" && outputs.iter().any(|(n, _)| n == preferred) {
        vec![preferred.to_owned()]
    } else {
        vec![primary]
    }
}

/// Whether the edge strip of a hidden dock reveals it: with autohide on
/// (Dash to Dock's edge or pressure reveal), and over a fullscreen window
/// only with `autohide-in-fullscreen`.
pub fn edge_reveals(prefs: Prefs, overlap: Overlap) -> bool {
    !prefs.dock_fixed && prefs.autohide && (!overlap.fullscreen || prefs.autohide_in_fullscreen)
}

/// The icon size for `items` tiles (plus `separators` px of separators)
/// along a dock `length` px long: `dash-max-icon-size`, or with
/// `icon-size-fixed` off the largest of Dash to Dock's sizes that fits,
/// never under 16 px (the dock scrolls past that).
pub fn icon_size(prefs: Prefs, items: usize, separators: i32, length: i32) -> i32 {
    let max = prefs.max_icon_size.clamp(16, 128);
    if prefs.icon_size_fixed || items == 0 {
        return max;
    }
    let per_item = (length - DASH_PADDING - separators) / items as i32 - TILE_CHROME;
    if per_item >= max {
        return max;
    }
    ICON_SIZES
        .iter()
        .rev()
        .copied()
        .find(|size| *size <= per_item && *size <= max)
        .unwrap_or(ICON_SIZES[0])
}

/// The longest the dock may be along its edge on a monitor `length` px
/// long: the whole edge when extended, else `height-fraction` of it.
pub fn max_length(prefs: Prefs, length: i32) -> i32 {
    if prefs.extend_height {
        length
    } else {
        (f64::from(length) * prefs.height_fraction).floor() as i32
    }
}

/// The size of the strip along the screen edge that reveals a hidden
/// dock of `dock` size: as long as the dock along its edge, 1 px deep.
pub fn strip_size(position: Position, dock: (i32, i32)) -> (i32, i32) {
    if position.vertical() {
        (REVEAL_STRIP, dock.1.max(1))
    } else {
        (dock.0.max(1), REVEAL_STRIP)
    }
}

/// Where a dock surface of `size` sits on a `monitor` `(x, y, width,
/// height)`: flush with its edge, centred along it, or from its start
/// when extended; a side or top dock below the top bar, as layer-shell
/// arranges a surface inside the area the bar's zone leaves.
pub fn surface_origin(
    monitor: (i32, i32, i32, i32),
    size: (i32, i32),
    position: Position,
    extended: bool,
) -> (i32, i32) {
    let bar = tuna_shell_control::PANEL_HEIGHT as i32;
    surface_origin_below(bar, monitor, size, position, extended)
}

/// [`surface_origin`] on a monitor whose top bar is `top` high (none on
/// a secondary one).
pub fn surface_origin_below(
    top: i32,
    monitor: (i32, i32, i32, i32),
    size: (i32, i32),
    position: Position,
    extended: bool,
) -> (i32, i32) {
    let (mx, my, mw, mh) = monitor;
    let (w, h) = size;
    let along_x = if extended { mx } else { mx + (mw - w) / 2 };
    let along_y = if extended {
        my + top
    } else {
        my + top + (mh - top - h) / 2
    };
    match position {
        Position::Bottom => (along_x, my + mh - h),
        Position::Top => (along_x, my + top),
        Position::Left => (mx, along_y),
        Position::Right => (mx + mw - w, along_y),
    }
}

/// Trace the dock's decisions for the proof (`TUNA_DASH_TRACE`).
pub fn trace(what: std::fmt::Arguments) {
    if std::env::var_os("TUNA_DASH_TRACE").is_some() {
        eprintln!("tuna-shell-gtk: dock {what}");
    }
}

/// One of Dash to Dock's places: the trash or a mounted volume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub key: String,
    pub name: String,
    pub icon: Option<String>,
    pub uri: String,
}

/// A themed icon's first name (GIO's volume icons are themed).
fn icon_name(icon: &gio::Icon) -> Option<String> {
    icon.downcast_ref::<gio::ThemedIcon>()
        .and_then(|themed| themed.names().first().map(|name| name.to_string()))
}

/// Whether a mount at `uri` is a network one (Dash to Dock's
/// `show-mounts-network`): anything not on a local file system.
pub fn network_uri(uri: &str) -> bool {
    !uri.starts_with("file://")
}

/// The trash and the user's mounts the dock shows, after its apps
/// (`locations.js`): the trash with its empty or full icon, then each
/// mount the user can unmount or eject that no other mount shadows,
/// network ones only with `show-mounts-network`.
pub fn places(prefs: Prefs) -> Vec<Place> {
    let mut places = Vec::new();
    if prefs.show_mounts {
        for mount in gio::VolumeMonitor::get().mounts() {
            if mount.is_shadowed() || !(mount.can_unmount() || mount.can_eject()) {
                continue;
            }
            let uri = mount.root().uri().to_string();
            if network_uri(&uri) && !prefs.show_mounts_network {
                continue;
            }
            places.push(Place {
                key: format!("mount:{uri}"),
                name: mount.name().to_string(),
                icon: icon_name(&mount.icon()).or_else(|| Some("drive-harddisk".into())),
                uri,
            });
        }
    }
    if prefs.show_trash {
        let full = gio::File::for_uri("trash:///")
            .query_info(
                "trash::item-count",
                gio::FileQueryInfoFlags::NONE,
                gio::Cancellable::NONE,
            )
            .map(|info| info.attribute_uint32("trash::item-count") > 0)
            .unwrap_or(false);
        places.push(Place {
            key: "trash".into(),
            name: "Trash".into(),
            icon: Some(
                if full {
                    "user-trash-full"
                } else {
                    "user-trash"
                }
                .into(),
            ),
            uri: "trash:///".into(),
        });
    }
    places
}

/// Open a place in its handler (the file manager).
pub fn open_place(uri: &str) {
    if let Err(e) = gio::AppInfo::launch_default_for_uri(uri, gio::AppLaunchContext::NONE) {
        eprintln!("tuna-shell-gtk: dock: open {uri}: {e}");
    }
}

/// Draw a running app's indicator in `marks` (the tile's overlay box):
/// GNOME's one dot, or Dash to Dock's `style` with one mark per window
/// along the dock's edge.
pub fn mark_running(
    marks: &gtk::Widget,
    key: &str,
    dock: Option<(IndicatorStyle, Position)>,
    windows: usize,
) {
    let Some(marks) = marks.downcast_ref::<gtk::Box>() else {
        return;
    };
    let (style, position) = dock.unwrap_or_default();
    let (class, count) = style.marks(windows);
    let wanted = if style == IndicatorStyle::Default {
        0
    } else {
        count
    };
    let current = {
        let mut n = 0;
        let mut child = marks.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            if widget.has_css_class(class) {
                n += 1;
            } else {
                marks.remove(&widget);
            }
        }
        n
    };
    if style == IndicatorStyle::Default {
        marks.add_css_class("app-grid-running-dot");
        marks.remove_css_class("dock-indicator");
    } else {
        marks.remove_css_class("app-grid-running-dot");
        marks.add_css_class("dock-indicator");
        marks.set_orientation(if position.vertical() {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        });
        marks.set_spacing(2);
    }
    for _ in current..wanted {
        let mark = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        mark.add_css_class(class);
        marks.append(&mark);
    }
    let mut extra = current.saturating_sub(wanted);
    while extra > 0 {
        if let Some(last) = marks.last_child() {
            marks.remove(&last);
        }
        extra -= 1;
    }
    if windows > 0 {
        trace(format_args!(
            "indicator {key} style={style:?} marks={wanted}"
        ));
    }
}

/// The least opacity the dock is drawn at while fading: GTK attaches no
/// new buffer to a window that draws nothing at all.
const FADE_FLOOR: f64 = 0.02;

/// Ease-out-quad, Clutter's `EASE_OUT_QUAD`.
pub fn fade_curve(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * (2.0 - t)
}

/// The dock fade's generations. A fade claims the generation it starts
/// with; its tick callback stops as soon as the generation has moved
/// on — a newer fade started, or the startup animation took the dash
/// opacity over (see [`Dock::cancel_fade`]).
#[derive(Clone, Default)]
struct FadeGate {
    current: Rc<Cell<u64>>,
}

impl FadeGate {
    /// Claim the next generation for a fade starting now.
    fn start(&self) -> u64 {
        let generation = self.current.get() + 1;
        self.current.set(generation);
        generation
    }

    /// Retire whatever fade is in flight: its next tick stops.
    fn cancel(&self) {
        self.current.set(self.current.get() + 1);
    }

    /// Whether the fade that started with `generation` is still the
    /// one in flight.
    fn alive(&self, generation: u64) -> bool {
        self.current.get() == generation
    }
}

/// Whether an item's app menu is open under `widget` (app_menu.rs marks
/// its tile `menu-open`).
pub fn menu_open(widget: &gtk::Widget) -> bool {
    let mut pending = vec![widget.clone()];
    while let Some(widget) = pending.pop() {
        if widget.has_css_class("menu-open") {
            return true;
        }
        let mut child = widget.first_child();
        while let Some(next) = child {
            child = next.next_sibling();
            pending.push(next);
        }
    }
    false
}

/// The dock: the dash surface out of the overview, kept to the settings,
/// the compositor's overlap report and the pointer. A hidden dock is
/// unmapped; a 1 px strip along its edge (its own layer surface) takes
/// the pointer to reveal it, and the compositor keeps measuring overlap
/// where the dock last was.
pub struct Dock {
    /// Itself, for the delayed show and hide.
    me: Weak<Self>,
    window: gtk::ApplicationWindow,
    /// The strip along the screen edge that reveals a hidden dock.
    edge: gtk::ApplicationWindow,
    settings: Option<gio::Settings>,
    shell: Option<gio::Settings>,
    prefs: Cell<Prefs>,
    overview: Cell<bool>,
    /// The compositor's reports, by output name.
    overlaps: RefCell<BTreeMap<String, Overlap>>,
    /// The pointer is on the dock, or on its edge strip.
    on_dock: Cell<bool>,
    on_edge: Cell<bool>,
    /// A check, while an item's menu holds the dock, for it closing.
    recheck: RefCell<Option<gtk::glib::SourceId>>,
    /// The show or hide waiting out its delay.
    pending: RefCell<Option<(bool, gtk::glib::SourceId)>>,
    shown: Cell<Option<bool>>,
    /// The output went away and the dock was retired: it never shows
    /// again, whatever its settings watch or a stray report says.
    retired: Cell<bool>,
    /// The dock's size when last shown, for the edge strip.
    last_size: Cell<(i32, i32)>,
    /// The overview's relayout, run when a key changes.
    on_prefs: RefCell<Option<Rc<dyn Fn()>>>,
    prefs_watchers: RefCell<Vec<Rc<dyn Fn()>>>,
    /// `preferred-monitor-by-connector` as last read: not part of
    /// `Prefs` (a string), so `reload` compares it on its own.
    preferred: RefCell<String>,
    /// Watches for the trash filling or emptying and volumes coming and
    /// going, while the dock shows places.
    place_watch: RefCell<Option<(gio::VolumeMonitor, Option<gio::FileMonitor>)>>,
    /// The overview's dash refresh, run when a place changes.
    on_places: RefCell<Option<Rc<dyn Fn()>>>,
    /// Windows a dock action minimized. The control model keeps a
    /// minimized window marked active until another takes the focus, so
    /// these do not count as focused (a click on the app raises it again
    /// rather than minimizing it twice).
    minimized: RefCell<Vec<u64>>,
    /// The fade in flight: a newer one stops an older one.
    fade_generation: FadeGate,
    /// The compositor reported a push past the hidden dock's edge.
    pressed: Cell<bool>,
    /// The output this dock is bound to (`None`: the compositor's
    /// primary).
    monitor: RefCell<Option<gtk::gdk::Monitor>>,
}

impl Dock {
    /// Follow the settings for the dash `window`.
    pub fn new(window: &gtk::ApplicationWindow) -> Rc<Self> {
        let edge = gtk::ApplicationWindow::builder().build();
        if let Some(app) = window.application() {
            edge.set_application(Some(&app));
        }
        edge.add_css_class("tuna-dock-edge");
        edge.init_layer_shell();
        edge.set_layer(gtk4_layer_shell::Layer::Top);
        edge.set_namespace(Some(tuna_shell_control::DOCK_EDGE_NAMESPACE));
        edge.set_keyboard_mode(gtk4_layer_shell::KeyboardMode::None);
        edge.set_exclusive_zone(-1);
        edge.set_title(Some("Dock edge"));
        edge.set_child(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));
        let dock = Rc::new_cyclic(|me| Self {
            me: me.clone(),
            window: window.clone(),
            edge,
            settings: crate::settings(SCHEMA),
            shell: crate::settings(SHELL_SCHEMA),
            prefs: Cell::new(Prefs::default()),
            overview: Cell::new(false),
            overlaps: RefCell::default(),
            on_dock: Cell::new(false),
            on_edge: Cell::new(false),
            recheck: RefCell::new(None),
            pending: RefCell::new(None),
            shown: Cell::new(None),
            retired: Cell::new(false),
            last_size: Cell::new((0, 0)),
            on_prefs: RefCell::new(None),
            prefs_watchers: RefCell::default(),
            preferred: RefCell::new(String::new()),
            place_watch: RefCell::new(None),
            on_places: RefCell::new(None),
            minimized: RefCell::default(),
            fade_generation: FadeGate::default(),
            pressed: Cell::new(false),
            monitor: RefCell::new(None),
        });
        dock.prefs
            .set(Prefs::read(dock.settings.as_ref(), dock.shell.as_ref()));
        *dock.preferred.borrow_mut() = dock.preferred_connector();
        let weak: Weak<Self> = Rc::downgrade(&dock);
        for (settings, key) in [
            (dock.settings.as_ref(), None),
            (dock.shell.as_ref(), Some("enabled-extensions")),
            (dock.shell.as_ref(), Some("disabled-extensions")),
            (dock.shell.as_ref(), Some("disable-user-extensions")),
        ] {
            if let Some(settings) = settings {
                let weak = weak.clone();
                settings.connect_changed(key, move |_, _| {
                    if let Some(dock) = weak.upgrade() {
                        dock.reload();
                    }
                });
            }
        }
        for (widget, on_edge) in [(&dock.window, false), (&dock.edge, true)] {
            let motion = gtk::EventControllerMotion::new();
            let enter = weak.clone();
            motion.connect_enter(move |_, _, _| {
                if let Some(dock) = enter.upgrade() {
                    dock.set_pointer(on_edge, true);
                }
            });
            let leave = weak.clone();
            motion.connect_leave(move |_| {
                if let Some(dock) = leave.upgrade() {
                    dock.set_pointer(on_edge, false);
                }
            });
            widget.add_controller(motion);
        }
        dock
    }

    /// Run `f` (the overview's relayout of the dash) whenever a key
    /// changes.
    pub fn on_prefs(&self, f: Rc<dyn Fn()>) {
        *self.on_prefs.borrow_mut() = Some(f);
    }

    /// Also run `f` after the preferences change, once the dock has
    /// laid itself out again.
    pub fn watch_prefs(&self, f: Rc<dyn Fn()>) {
        self.prefs_watchers.borrow_mut().push(f);
    }

    /// Run `f` (the overview's dash refresh) when the trash fills or
    /// empties or a volume comes or goes, while the dock shows places.
    pub fn on_places(&self, f: Rc<dyn Fn()>) {
        *self.on_places.borrow_mut() = Some(f);
        self.watch_places();
    }

    fn watch_places(&self) {
        let prefs = self.prefs.get();
        let wanted = prefs.enabled && (prefs.show_trash || prefs.show_mounts);
        if !wanted {
            self.place_watch.borrow_mut().take();
            return;
        }
        if self.place_watch.borrow().is_some() {
            return;
        }
        let changed = {
            let weak = self.me.clone();
            move || {
                let Some(dock) = weak.upgrade() else { return };
                let refresh = dock.on_places.borrow().clone();
                if let Some(refresh) = refresh {
                    gtk::glib::idle_add_local_once(move || refresh());
                }
            }
        };
        let volumes = gio::VolumeMonitor::get();
        for signal in ["mount-added", "mount-removed", "mount-changed"] {
            let changed = changed.clone();
            volumes.connect_local(signal, false, move |_| {
                changed();
                None
            });
        }
        let trash = gio::File::for_uri("trash:///")
            .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            .ok();
        if let Some(trash) = &trash {
            let changed = changed.clone();
            trash.connect_changed(move |_, _, _, _| changed());
        }
        *self.place_watch.borrow_mut() = Some((volumes, trash));
    }

    fn reload(&self) {
        if self.retired.get() {
            return;
        }
        let prefs = Prefs::read(self.settings.as_ref(), self.shell.as_ref());
        let preferred = self.preferred_connector();
        let moved = self.preferred.replace(preferred.clone()) != preferred;
        if prefs == self.prefs.replace(prefs) && !moved {
            return;
        }
        eprintln!(
            "tuna-shell-gtk: dock: enabled {} position {:?} fixed {} autohide {} intellihide {} ({:?}) icon {}{}",
            prefs.enabled,
            prefs.position,
            prefs.dock_fixed,
            prefs.autohide,
            prefs.intellihide,
            prefs.intellihide_mode,
            prefs.max_icon_size,
            if prefs.icon_size_fixed { " fixed" } else { "" },
        );
        // Laid out afresh: the next decision applies at once.
        self.shown.set(None);
        self.watch_places();
        let relayout = self.on_prefs.borrow().clone();
        match relayout {
            Some(relayout) => relayout(),
            None => self.update(),
        }
        let watchers = self.prefs_watchers.borrow().clone();
        for watcher in watchers {
            watcher();
        }
    }

    /// Scrolling over the dock switches workspace with `scroll-action`
    /// `switch-workspace`: `switch` gets one step down or up.
    pub fn on_workspace_scroll(&self, switch: Rc<dyn Fn(i32)>) {
        let scroll = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE,
        );
        let weak = self.me.clone();
        scroll.connect_scroll(move |_, _, dy| {
            let Some(dock) = weak.upgrade() else {
                return gtk::glib::Propagation::Proceed;
            };
            let prefs = dock.prefs.get();
            if !prefs.enabled || prefs.scroll_action != ScrollAction::SwitchWorkspace {
                return gtk::glib::Propagation::Proceed;
            }
            match plan_scroll(prefs.scroll_action, &[], None, dy) {
                ScrollPlan::Workspace(step) => {
                    trace(format_args!("scroll workspace {step}"));
                    switch(step);
                    gtk::glib::Propagation::Stop
                }
                _ => gtk::glib::Propagation::Proceed,
            }
        });
        scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
        self.window.add_controller(scroll);
    }

    /// The focused window as the dock sees it: `reported` (the control
    /// model's), unless a dock action minimized it since.
    pub fn focused(&self, reported: Option<u64>) -> Option<u64> {
        reported.filter(|id| !self.minimized.borrow().contains(id))
    }

    /// A dock action minimized `ids`, or (`false`) raised `ids`.
    pub fn note_minimized(&self, ids: &[u64], minimized: bool) {
        let mut list = self.minimized.borrow_mut();
        list.retain(|id| !ids.contains(id));
        if minimized {
            list.extend_from_slice(ids);
        }
    }

    /// The settings now.
    pub fn prefs(&self) -> Prefs {
        self.prefs.get()
    }

    /// Whether the dash stays out of the overview.
    pub fn active(&self) -> bool {
        self.prefs.get().enabled
    }

    /// The dash surface.
    pub fn window(&self) -> &gtk::ApplicationWindow {
        &self.window
    }

    /// Whether the overview is open.
    pub fn in_overview(&self) -> bool {
        self.overview.get()
    }

    /// The geometry `(x, y, width, height)` of the monitor the dock is on.
    pub fn monitor_rect(&self) -> Option<(i32, i32, i32, i32)> {
        let monitor = self.monitor.borrow().clone().or_else(|| {
            gtk::prelude::WidgetExt::display(&self.window)
                .monitor_at_surface(&self.window.surface()?)
        })?;
        let rect = monitor.geometry();
        Some((rect.x(), rect.y(), rect.width(), rect.height()))
    }

    /// Where the dock's surface sits on screen, under a top bar `bar` high.
    pub fn origin(&self, bar: i32) -> Option<(i32, i32)> {
        let prefs = self.prefs.get();
        Some(surface_origin_below(
            bar,
            self.monitor_rect()?,
            (self.window.width(), self.window.height()),
            prefs.position,
            prefs.extend_height,
        ))
    }

    /// The overview opened or closed.
    pub fn set_overview(&self, open: bool) {
        if self.overview.replace(open) != open {
            self.update();
        }
    }

    /// The compositor's `DockOverlap` for `output`.
    pub fn set_overlap(&self, output: String, overlap: Overlap) {
        let changed = self.overlaps.borrow_mut().insert(output, overlap) != Some(overlap);
        if changed {
            self.update();
        }
    }

    fn set_pointer(&self, on_edge: bool, inside: bool) {
        let cell = if on_edge {
            &self.on_edge
        } else {
            &self.on_dock
        };
        // A pressure reveal holds until the pointer leaves the dock.
        if !on_edge && !inside {
            self.pressed.set(false);
        }
        if cell.replace(inside) != inside {
            self.update();
        }
    }

    /// The report for the output the dock is on: its monitor's connector,
    /// else the one report there is.
    /// The connector of the output the dock is on: the one it is bound
    /// to, else where its surface lies.
    pub fn connector(&self) -> Option<String> {
        if let Some(monitor) = self.monitor.borrow().as_ref() {
            return monitor.connector().map(|c| c.to_string());
        }
        [&self.window, &self.edge]
            .into_iter()
            .filter_map(|window| window.surface())
            .find_map(|surface| {
                gtk::prelude::WidgetExt::display(&self.window).monitor_at_surface(&surface)
            })
            .and_then(|monitor| monitor.connector())
            .map(|c| c.to_string())
    }

    /// Bind the dock (and its edge strip) to `monitor` (`None`: the
    /// compositor's primary).
    pub fn set_monitor(&self, monitor: Option<&gtk::gdk::Monitor>) {
        let same = self.monitor.borrow().as_ref() == monitor;
        if same {
            return;
        }
        *self.monitor.borrow_mut() = monitor.cloned();
        self.window.set_monitor(monitor);
        self.edge.set_monitor(monitor);
    }

    /// `preferred-monitor-by-connector`: the connector the dock goes on
    /// without `multi-monitor` (`primary`, the default, is the primary).
    pub fn preferred_connector(&self) -> String {
        self.settings
            .as_ref()
            .filter(|s| {
                s.settings_schema()
                    .is_some_and(|schema| schema.has_key("preferred-monitor-by-connector"))
            })
            .map_or_else(
                || "primary".to_owned(),
                |s| s.string("preferred-monitor-by-connector").to_string(),
            )
    }

    /// A dock on an output that went away: its edge strip goes too,
    /// and the dock is disarmed for good. Disarming takes more than
    /// destroying the window: the dock holds the window, the window
    /// holds its tiles, and the tiles' closures hold the dock, so the
    /// circle keeps a retired dock alive — still watching the settings,
    /// and a later key change reloads it and shows its destroyed
    /// window again, leaving a zombie surface on whatever output
    /// takes it. So retirement also cancels the timers, drops the
    /// watches and callbacks, and drops the window's content: with
    /// the tiles gone the circle is broken and the dock is freed,
    /// and the `retired` guards keep even a leaked one from showing.
    pub fn retire(&self) {
        self.retired.set(true);
        self.edge.destroy();
        if let Some((_, id)) = self.pending.borrow_mut().take() {
            id.remove();
        }
        if let Some(id) = self.recheck.borrow_mut().take() {
            id.remove();
        }
        self.place_watch.borrow_mut().take();
        self.on_prefs.borrow_mut().take();
        self.on_places.borrow_mut().take();
        self.prefs_watchers.borrow_mut().clear();
        self.window.set_child(None::<&gtk::Widget>);
    }

    /// The compositor's `DockPressure` for `output`: a push past the
    /// hidden dock's edge reveals it.
    pub fn pressure(&self, output: &str) {
        let mine = self.connector();
        if mine.as_deref().is_some_and(|c| c != output) {
            return;
        }
        trace(format_args!("pressure on {output}"));
        self.pressed.set(true);
        self.update();
    }

    fn overlap(&self) -> Overlap {
        let overlaps = self.overlaps.borrow();
        let connector = self.connector();
        connector
            .and_then(|c| overlaps.get(c.as_str()).copied())
            .or_else(|| {
                let mut all = overlaps.values();
                match (all.next(), all.next()) {
                    (Some(only), None) => Some(*only),
                    _ => None,
                }
            })
            .unwrap_or_default()
    }

    fn conditions(&self) -> Conditions {
        let prefs = self.prefs.get();
        let overlap = self.overlap();
        Conditions {
            overview: self.overview.get(),
            overlap,
            // The edge strip counts only while it reveals: on rest, or
            // once the compositor reports enough pressure past it.
            hovered: self.on_dock.get()
                || (edge_reveals(prefs, overlap)
                    && if pressure_threshold(prefs) > 0 {
                        self.pressed.get()
                    } else {
                        self.on_edge.get()
                    }),
            held: menu_open(self.window.upcast_ref()),
        }
    }

    /// Show or hide after Dash to Dock's delays: a reveal at the edge
    /// waits `show-delay`, leaving the dock waits `hide-delay`, anything
    /// else (the overview, a window moving off or onto it) is at once.
    pub fn update(&self) {
        if self.retired.get() {
            return;
        }
        let prefs = self.prefs.get();
        if !prefs.enabled {
            if let Some((_, id)) = self.pending.borrow_mut().take() {
                id.remove();
            }
            self.shown.set(None);
            self.edge.set_visible(false);
            return;
        }
        let now = self.conditions();
        let want = wants_shown(prefs, now);
        // Held only by an item's menu: look again once it may have
        // closed (its popover takes the pointer, so no leave follows).
        if want
            && now.held
            && !wants_shown(prefs, Conditions { held: false, ..now })
            && self.recheck.borrow().is_none()
        {
            let weak = self.me.clone();
            let id = gtk::glib::timeout_add_local_once(
                std::time::Duration::from_millis(500),
                move || {
                    if let Some(dock) = weak.upgrade() {
                        dock.recheck.borrow_mut().take();
                        dock.update();
                    }
                },
            );
            *self.recheck.borrow_mut() = Some(id);
        }
        let mut shown = self.shown.get();
        // Laid out afresh (enabled, or a key changed): shown first, so the
        // compositor learns where the dock now is, then hidden after
        // hide-delay if it should be.
        if shown.is_none() {
            self.apply(true);
            if want {
                return;
            }
            shown = Some(true);
        }
        if shown == Some(want) {
            if let Some((_, id)) = self.pending.borrow_mut().take() {
                id.remove();
            }
            // The strip follows autohide and fullscreen while hidden.
            if !want {
                self.sync_edge();
            }
            return;
        }
        if self
            .pending
            .borrow()
            .as_ref()
            .is_some_and(|(to, _)| *to == want)
        {
            return;
        }
        if let Some((_, id)) = self.pending.borrow_mut().take() {
            id.remove();
        }
        let delay = match (shown, want) {
            _ if now.overview => 0,
            (Some(false), true) if now.hovered => prefs.show_delay_ms,
            (Some(true), false) if !now.hovered => prefs.hide_delay_ms,
            _ => 0,
        };
        if delay == 0 {
            self.apply(want);
            return;
        }
        let weak = self.me.clone();
        let id = gtk::glib::timeout_add_local_once(
            std::time::Duration::from_millis(u64::from(delay)),
            move || {
                let Some(dock) = weak.upgrade() else { return };
                dock.pending.borrow_mut().take();
                // Decide again: the pointer may have come back.
                if wants_shown(dock.prefs.get(), dock.conditions()) == want {
                    dock.apply(want);
                } else {
                    dock.update();
                }
            },
        );
        *self.pending.borrow_mut() = Some((want, id));
    }

    fn apply(&self, shown: bool) {
        self.shown.set(Some(shown));
        let animate = !self.overview.get();
        if shown {
            let was_visible = self.window.is_visible();
            self.edge.set_visible(false);
            self.on_edge.set(false);
            if !was_visible {
                // GTK attaches no buffer to a window that draws nothing:
                // fade in from barely there.
                self.set_opacity(FADE_FLOOR);
            }
            self.window.present();
            self.fade(true, animate, |_| {});
        } else {
            let size = (self.window.width(), self.window.height());
            if size.0 > 0 && size.1 > 0 {
                self.last_size.set(size);
            }
            self.on_dock.set(false);
            self.pressed.set(false);
            // Unmapped once faded out, unless it was shown again meanwhile.
            self.fade(false, animate, |dock| {
                if dock.shown.get() == Some(false) {
                    dock.window.set_visible(false);
                    dock.set_opacity(1.0);
                    dock.sync_edge();
                }
            });
        }
        eprintln!(
            "tuna-shell-gtk: dock {}",
            if shown { "shown" } else { "hidden" }
        );
    }

    fn set_opacity(&self, opacity: f64) {
        if let Some(content) = self.window.child() {
            content.set_opacity(opacity);
        }
    }

    /// Stop a fade in flight. The startup animation calls this when it
    /// takes the dash opacity over: the dock's own show-fade starts on
    /// the desktop before the startup overview opens, and without this
    /// the two fades fight over the same child opacity — the dock's
    /// wall-clock fade wins each frame, so the docked dash is already
    /// most of the way in when the startup animation samples it at
    /// 0 ms (its backdrop sample reads the half-faded dash, not the
    /// background behind it).
    pub fn cancel_fade(&self) {
        self.fade_generation.cancel();
    }

    /// Fade the dock in or out over `animation-time`, ease-out-quad
    /// (Dash to Dock animates over it), from the opacity drawn now; at
    /// once with animations off or `animate` false. A fade, so reduced
    /// motion keeps it. `done` runs when it lands.
    fn fade(&self, shown: bool, animate: bool, done: impl FnOnce(&Self) + 'static) {
        let generation = self.fade_generation.start();
        let to = if shown { 1.0 } else { 0.0 };
        let from = self.window.child().map_or(to, |c| c.opacity());
        let policy = crate::motion::current();
        let ms = if animate && policy.allows_fades() {
            f64::from(self.prefs.get().animation_ms) * f64::from(policy.slowdown_milli) / 1000.0
        } else {
            0.0
        };
        let what = if shown { "show" } else { "hide" };
        trace(format_args!(
            "fade {what} start from={from:.2} ms={}",
            ms.round()
        ));
        if ms <= 0.0 || (from - to).abs() < 1e-3 {
            self.set_opacity(if shown { 1.0 } else { from.max(FADE_FLOOR) });
            trace(format_args!("fade {what} settle"));
            done(self);
            return;
        }
        let weak = self.me.clone();
        let gate = self.fade_generation.clone();
        let start = Cell::new(None::<i64>);
        let done = RefCell::new(Some(done));
        self.window.add_tick_callback(move |_, _| {
            if !gate.alive(generation) {
                return gtk::glib::ControlFlow::Break;
            }
            let Some(dock) = weak.upgrade() else {
                return gtk::glib::ControlFlow::Break;
            };
            // Wall time: the frame clock's time holds still between
            // presented frames.
            let now = gtk::glib::monotonic_time();
            let begun = start.get().unwrap_or(now);
            start.set(Some(begun));
            let t = ((now - begun) as f64 / 1000.0 / ms).clamp(0.0, 1.0);
            let opacity = (from + (to - from) * fade_curve(t)).max(FADE_FLOOR);
            dock.set_opacity(opacity);
            if t < 1.0 {
                trace(format_args!("fade {what} frame opacity={opacity:.2}"));
                return gtk::glib::ControlFlow::Continue;
            }
            trace(format_args!("fade {what} settle"));
            if let Some(done) = done.borrow_mut().take() {
                done(&dock);
            }
            gtk::glib::ControlFlow::Break
        });
    }

    /// Map the edge strip of a hidden dock where the edge reveals it, as
    /// long as the dock along its edge (the whole edge when extended).
    fn sync_edge(&self) {
        let prefs = self.prefs.get();
        if self.shown.get() != Some(false) || !edge_reveals(prefs, self.overlap()) {
            self.edge.set_visible(false);
            self.on_edge.set(false);
            return;
        }
        let edge = &self.edge;
        for side in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            edge.set_anchor(side, false);
        }
        edge.set_anchor(prefs.position.edge(), true);
        let (w, h) = strip_size(prefs.position, self.last_size.get());
        if prefs.extend_height {
            for side in prefs.position.across() {
                edge.set_anchor(side, true);
            }
        }
        // Its child sets its size; the window keeps to that minimum.
        edge.set_default_size(1, 1);
        if let Some(child) = edge.child() {
            child.set_size_request(w, h);
        }
        if !edge.is_visible() {
            edge.present();
            // GTK sizes a layer window's first commit to its 200 x 200
            // default; a resize once mapped brings it to its minimum.
            let edge = edge.clone();
            gtk::glib::idle_add_local_once(move || {
                edge.set_default_size(0, 0);
                edge.set_default_size(1, 1);
                edge.queue_resize();
            });
        }
    }

    /// Place the dash window as the dock: on its edge (spanning it when
    /// extended), flush with the screen, with a strut while fixed.
    pub fn place(&self) {
        let prefs = self.prefs.get();
        let window = &self.window;
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, false);
            window.set_margin(edge, 0);
        }
        window.set_anchor(prefs.position.edge(), true);
        if prefs.extend_height {
            for edge in prefs.position.across() {
                window.set_anchor(edge, true);
            }
        }
        if prefs.dock_fixed {
            window.auto_exclusive_zone_enable();
        } else {
            window.set_exclusive_zone(0);
        }
        for position in [
            Position::Top,
            Position::Right,
            Position::Bottom,
            Position::Left,
        ] {
            window.remove_css_class(position.class());
        }
        window.add_css_class("tuna-dock");
        window.add_css_class(prefs.position.class());
        if prefs.extend_height {
            window.add_css_class("dock-extended");
        } else {
            window.remove_css_class("dock-extended");
        }
        crate::dash_motion::set_label_side(prefs.position.inward());
    }

    /// Back to the overview's own dash: bottom centre, 12 px up, no strut.
    pub fn unplace(&self) {
        let window = &self.window;
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, false);
            window.set_margin(edge, 0);
        }
        window.set_anchor(Edge::Bottom, true);
        window.set_margin(Edge::Bottom, 12);
        window.set_exclusive_zone(0);
        for class in [
            "tuna-dock",
            "dock-extended",
            "dock-top",
            "dock-right",
            "dock-bottom",
            "dock-left",
        ] {
            window.remove_css_class(class);
        }
        crate::dash_motion::set_label_side(gtk::PositionType::Top);
        self.edge.set_visible(false);
        self.shown.set(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_settings::{dispatch_until, SettingsFixture};

    const ON: Prefs = Prefs {
        enabled: true,
        position: Position::Bottom,
        dock_fixed: false,
        autohide: true,
        intellihide: true,
        intellihide_mode: IntellihideMode::FocusApplicationWindows,
        autohide_in_fullscreen: false,
        show_delay_ms: 250,
        hide_delay_ms: 200,
        animation_ms: 200,
        extend_height: false,
        height_fraction: 0.9,
        max_icon_size: 48,
        icon_size_fixed: false,
        show_show_apps_button: true,
        show_running: true,
        show_favorites: true,
        show_apps_at_top: false,
        show_trash: true,
        show_mounts: true,
        show_mounts_only_mounted: true,
        show_mounts_network: false,
        click_action: ClickAction::CycleWindows,
        shift_click_action: ClickAction::Minimize,
        middle_click_action: ClickAction::Launch,
        shift_middle_click_action: ClickAction::Launch,
        scroll_action: ScrollAction::DoNothing,
        indicator: IndicatorStyle::Default,
        require_pressure: true,
        pressure_threshold: 100,
        multi_monitor: false,
    };
    const OVER_FOCUSED: Overlap = Overlap {
        any: true,
        focused_app: true,
        maximized: false,
        fullscreen: false,
    };
    const OVER_OTHER: Overlap = Overlap {
        any: true,
        focused_app: false,
        maximized: false,
        fullscreen: false,
    };

    fn with(overlap: Overlap) -> Conditions {
        Conditions {
            overlap,
            ..Conditions::default()
        }
    }

    #[test]
    fn the_defaults_are_dash_to_docks_and_off_like_gnome_51() {
        assert_eq!(
            Prefs::default(),
            Prefs {
                enabled: false,
                ..ON
            }
        );
        assert_eq!(Prefs::read(None, None), Prefs::default());
    }

    #[test]
    fn a_cancelled_fade_stops_and_a_newer_fade_supersedes_it() {
        // The startup animation cancels the dock's show-fade when it
        // takes the dash over: the fade in flight must stop writing
        // the dash opacity, and a fade started after the cancel must
        // run (a hide or show the dock still needs afterwards).
        let gate = FadeGate::default();
        let first = gate.start();
        assert!(gate.alive(first));
        gate.cancel();
        assert!(!gate.alive(first));
        let second = gate.start();
        assert!(gate.alive(second));
        assert!(!gate.alive(first));
        gate.cancel();
        assert!(!gate.alive(second));
    }

    #[test]
    fn intellihide_dodges_the_windows_its_mode_names() {
        // Nothing over the dock: it shows.
        assert!(wants_shown(ON, Conditions::default()));
        // FOCUS_APPLICATION_WINDOWS: only the focused app's windows.
        assert!(!wants_shown(ON, with(OVER_FOCUSED)));
        assert!(wants_shown(ON, with(OVER_OTHER)));
        let all = Prefs {
            intellihide_mode: IntellihideMode::AllWindows,
            ..ON
        };
        assert!(!wants_shown(all, with(OVER_OTHER)));
        let maximized = Prefs {
            intellihide_mode: IntellihideMode::MaximizedWindows,
            ..ON
        };
        assert!(wants_shown(maximized, with(OVER_FOCUSED)));
        assert!(!wants_shown(
            maximized,
            with(Overlap {
                maximized: true,
                ..OVER_OTHER
            })
        ));
    }

    #[test]
    fn hovering_or_a_menu_keeps_a_dodging_dock_and_the_overview_always_shows_it() {
        let hovered = Conditions {
            hovered: true,
            ..with(OVER_FOCUSED)
        };
        assert!(wants_shown(ON, hovered));
        let held = Conditions {
            held: true,
            ..with(OVER_FOCUSED)
        };
        assert!(wants_shown(ON, held));
        let overview = Conditions {
            overview: true,
            ..with(Overlap {
                fullscreen: true,
                ..OVER_FOCUSED
            })
        };
        assert!(wants_shown(ON, overview));
    }

    #[test]
    fn autohide_alone_hides_until_revealed_and_neither_keeps_it_shown() {
        let autohide = Prefs {
            intellihide: false,
            ..ON
        };
        assert!(!wants_shown(autohide, Conditions::default()));
        assert!(wants_shown(
            autohide,
            Conditions {
                hovered: true,
                ..Conditions::default()
            }
        ));
        let neither = Prefs {
            autohide: false,
            ..autohide
        };
        assert!(wants_shown(neither, with(OVER_FOCUSED)));
        assert!(!edge_reveals(neither, Overlap::default()));
        assert!(edge_reveals(autohide, Overlap::default()));
    }

    #[test]
    fn a_fixed_dock_always_shows_except_over_fullscreen() {
        let fixed = Prefs {
            dock_fixed: true,
            ..ON
        };
        assert!(wants_shown(fixed, with(OVER_FOCUSED)));
        assert!(!edge_reveals(fixed, Overlap::default()));
        let fullscreen = Overlap {
            fullscreen: true,
            ..OVER_FOCUSED
        };
        assert!(!wants_shown(fixed, with(fullscreen)));
        // autohide-in-fullscreen lets the edge reveal it there.
        assert!(!edge_reveals(ON, fullscreen));
        let in_fullscreen = Prefs {
            autohide_in_fullscreen: true,
            ..ON
        };
        assert!(edge_reveals(in_fullscreen, fullscreen));
        assert!(wants_shown(
            in_fullscreen,
            Conditions {
                hovered: true,
                ..with(fullscreen)
            }
        ));
        assert!(!wants_shown(in_fullscreen, with(fullscreen)));
    }

    #[test]
    fn icons_shrink_to_dash_to_docks_sizes_unless_fixed() {
        // 10 items of 48 px fit 1000 px: (1000 - 20) / 10 - 16 = 82.
        assert_eq!(icon_size(ON, 10, 0, 1000), 48);
        // 20 items: (1000 - 20) / 20 - 16 = 33, snapped to 32.
        assert_eq!(icon_size(ON, 20, 0, 1000), 32);
        // 40 items: 8 px each, never under 16.
        assert_eq!(icon_size(ON, 40, 0, 1000), 16);
        let fixed = Prefs {
            icon_size_fixed: true,
            ..ON
        };
        assert_eq!(icon_size(fixed, 40, 0, 1000), 48);
        let big = Prefs {
            max_icon_size: 64,
            ..ON
        };
        assert_eq!(icon_size(big, 5, 9, 1000), 64);
        assert_eq!(max_length(ON, 1000), 900);
        assert_eq!(
            max_length(
                Prefs {
                    extend_height: true,
                    ..ON
                },
                1000
            ),
            1000
        );
    }

    #[test]
    fn the_surface_sits_flush_with_its_edge_below_the_bar() {
        let monitor = (1920, 0, 1280, 800);
        assert_eq!(
            surface_origin(monitor, (400, 80), Position::Bottom, false),
            (1920 + 440, 720)
        );
        assert_eq!(
            surface_origin(monitor, (1280, 80), Position::Bottom, true),
            (1920, 720)
        );
        // Centred in the 768 px below the 32 px bar.
        assert_eq!(
            surface_origin(monitor, (80, 400), Position::Left, false),
            (1920, 32 + 184)
        );
        assert_eq!(
            surface_origin(monitor, (80, 400), Position::Right, false),
            (1920 + 1200, 216)
        );
        assert_eq!(
            surface_origin(monitor, (80, 768), Position::Left, true),
            (1920, 32)
        );
        assert_eq!(
            surface_origin(monitor, (400, 80), Position::Top, false),
            (2360, 32)
        );
        // A secondary monitor has no bar.
        assert_eq!(
            surface_origin_below(0, monitor, (80, 400), Position::Left, false),
            (1920, 200)
        );
    }

    #[test]
    fn docks_go_on_every_output_or_the_preferred_one() {
        let outputs = vec![
            ("eDP-1".to_owned(), true),
            ("DP-1".to_owned(), false),
            ("HDMI-A-1".to_owned(), false),
        ];
        assert_eq!(dock_outputs(false, "primary", &outputs), ["eDP-1"]);
        assert_eq!(dock_outputs(false, "DP-1", &outputs), ["DP-1"]);
        // A connector that is not plugged in falls back to the primary.
        assert_eq!(dock_outputs(false, "DP-9", &outputs), ["eDP-1"]);
        assert_eq!(
            dock_outputs(true, "DP-1", &outputs),
            ["eDP-1", "DP-1", "HDMI-A-1"]
        );
        assert!(dock_outputs(true, "primary", &[]).is_empty());
    }

    #[test]
    fn the_barrier_takes_the_threshold_only_while_pressure_is_asked() {
        assert_eq!(pressure_threshold(ON), 100);
        assert_eq!(
            pressure_threshold(Prefs {
                require_pressure: false,
                ..ON
            }),
            0
        );
        assert_eq!(
            pressure_threshold(Prefs {
                autohide: false,
                ..ON
            }),
            0
        );
        assert_eq!(
            pressure_threshold(Prefs {
                enabled: false,
                ..ON
            }),
            0
        );
    }

    #[test]
    fn the_fade_eases_out_quad() {
        assert_eq!(fade_curve(0.0), 0.0);
        assert_eq!(fade_curve(0.5), 0.75);
        assert_eq!(fade_curve(1.0), 1.0);
        assert_eq!(fade_curve(3.0), 1.0);
    }

    #[test]
    fn the_reveal_strip_is_as_long_as_the_dock_and_one_pixel_deep() {
        assert_eq!(strip_size(Position::Bottom, (400, 80)), (400, 1));
        assert_eq!(strip_size(Position::Top, (400, 80)), (400, 1));
        assert_eq!(strip_size(Position::Left, (80, 400)), (1, 400));
        assert_eq!(strip_size(Position::Right, (80, 400)), (1, 400));
        // Never shown yet: a 1 px strip rather than nothing.
        assert_eq!(strip_size(Position::Bottom, (0, 0)), (1, 1));
    }

    #[test]
    fn clicks_follow_dash_to_docks_actions() {
        use ClickAction as A;
        const PLAIN: Click = Click::PLAIN;
        // A stopped app always launches GNOME's way.
        assert_eq!(plan_click(A::Minimize, &[], None, PLAIN), Plan::Default);
        // Not focused: the most recent window comes forward.
        for action in [
            A::Minimize,
            A::CycleWindows,
            A::MinimizeOrOverview,
            A::FocusOrPreviews,
        ] {
            assert_eq!(
                plan_click(action, &[7, 3], Some(1), PLAIN),
                Plan::Activate(7),
                "{action:?}"
            );
        }
        // Focused: cycle in creation order, wrapping.
        assert_eq!(
            plan_click(A::CycleWindows, &[7, 3], Some(3), PLAIN),
            Plan::Activate(7)
        );
        assert_eq!(
            plan_click(A::CycleWindows, &[7, 3], Some(7), PLAIN),
            Plan::Activate(3)
        );
        assert_eq!(
            plan_click(A::Minimize, &[7, 3], Some(7), PLAIN),
            Plan::Minimize(vec![7, 3])
        );
        assert_eq!(
            plan_click(A::MinimizeOrOverview, &[7], Some(7), PLAIN),
            Plan::Minimize(vec![7])
        );
        assert_eq!(
            plan_click(A::MinimizeOrOverview, &[7, 3], Some(7), PLAIN),
            Plan::Overview
        );
        assert_eq!(
            plan_click(A::FocusMinimizeOrAppSpread, &[7, 3], Some(3), PLAIN),
            Plan::Overview
        );
        assert_eq!(
            plan_click(A::FocusOrAppSpread, &[7], Some(7), PLAIN),
            Plan::Activate(7)
        );
        assert_eq!(plan_click(A::Launch, &[7], Some(7), PLAIN), Plan::Launch);
        assert_eq!(
            plan_click(A::Quit, &[7, 3], None, PLAIN),
            Plan::Close(vec![7, 3])
        );
        assert_eq!(plan_click(A::Skip, &[7], Some(7), PLAIN), Plan::Default);
        assert_eq!(
            ClickAction::from_nick("focus-or-appspread"),
            Some(A::FocusOrAppSpread)
        );
        assert_eq!(ClickAction::from_nick("bogus"), None);
    }

    #[test]
    fn preview_actions_show_the_menu_by_dash_to_docks_rules() {
        use ClickAction as A;
        const PLAIN: Click = Click::PLAIN;
        // A modifier or the middle button.
        const HELD: Click = Click {
            plain: false,
            ..PLAIN
        };
        const OVERVIEW: Click = Click {
            overview: true,
            ..PLAIN
        };
        const URGENT: Click = Click {
            urgent: Some(3),
            ..PLAIN
        };
        let (one, two): (&[u64], &[u64]) = (&[7], &[7, 3]);
        let (raise, minimize) = (Plan::Activate(7), Plan::Minimize(vec![7]));
        for (action, windows, focused, click, want) in [
            // previews: one window activates, focused or not; the menu
            // otherwise; an urgent window and the overview activate.
            (A::Previews, one, None, PLAIN, &raise),
            (A::Previews, one, Some(7), PLAIN, &raise),
            (A::Previews, one, Some(7), HELD, &Plan::Previews),
            (A::Previews, two, None, PLAIN, &Plan::Previews),
            (A::Previews, two, Some(7), PLAIN, &Plan::Previews),
            (A::Previews, two, None, URGENT, &Plan::Activate(3)),
            (A::Previews, two, Some(7), OVERVIEW, &raise),
            // minimize-or-previews: one window toggles minimization.
            (A::MinimizeOrPreviews, one, Some(7), PLAIN, &minimize),
            (A::MinimizeOrPreviews, one, None, PLAIN, &raise),
            (A::MinimizeOrPreviews, one, Some(7), HELD, &Plan::Previews),
            (A::MinimizeOrPreviews, two, None, PLAIN, &Plan::Previews),
            // focus-or-previews: only a focused app shows them.
            (A::FocusOrPreviews, two, None, PLAIN, &raise),
            (A::FocusOrPreviews, two, None, HELD, &raise),
            (A::FocusOrPreviews, two, Some(3), PLAIN, &Plan::Previews),
            (A::FocusOrPreviews, one, Some(7), PLAIN, &raise),
            (A::FocusOrPreviews, one, Some(7), HELD, &Plan::Previews),
            // ... and focus-minimize-or-previews minimizes its only one.
            (A::FocusMinimizeOrPreviews, two, None, PLAIN, &raise),
            (
                A::FocusMinimizeOrPreviews,
                two,
                Some(3),
                PLAIN,
                &Plan::Previews,
            ),
            (A::FocusMinimizeOrPreviews, one, Some(7), PLAIN, &minimize),
            (
                A::FocusMinimizeOrPreviews,
                one,
                Some(7),
                HELD,
                &Plan::Previews,
            ),
        ] {
            assert_eq!(
                &plan_click(action, windows, focused, click),
                want,
                "{action:?} {windows:?} focused {focused:?} {click:?}"
            );
        }
        // A stopped app launches.
        assert_eq!(plan_click(A::Previews, &[], None, HELD), Plan::Default);
    }

    #[test]
    fn scrolling_cycles_windows_or_switches_workspace() {
        let none = plan_scroll(ScrollAction::DoNothing, &[1, 2], Some(1), 1.0);
        assert_eq!(none, ScrollPlan::Nothing);
        assert_eq!(
            plan_scroll(ScrollAction::SwitchWorkspace, &[], None, 2.0),
            ScrollPlan::Workspace(1)
        );
        assert_eq!(
            plan_scroll(ScrollAction::SwitchWorkspace, &[], None, -0.5),
            ScrollPlan::Workspace(-1)
        );
        assert_eq!(
            plan_scroll(ScrollAction::CycleWindows, &[4, 2, 9], Some(4), 1.0),
            ScrollPlan::Activate(9)
        );
        assert_eq!(
            plan_scroll(ScrollAction::CycleWindows, &[4, 2, 9], Some(4), -1.0),
            ScrollPlan::Activate(2)
        );
        assert_eq!(
            plan_scroll(ScrollAction::CycleWindows, &[], None, 1.0),
            ScrollPlan::Nothing
        );
    }

    #[test]
    fn only_local_mounts_are_local() {
        assert!(!network_uri("file:///run/media/user/USB"));
        assert!(network_uri("smb://server/share/"));
        assert!(network_uri("sftp://host/"));
    }

    #[test]
    fn indicators_mark_each_window_up_to_four() {
        assert_eq!(IndicatorStyle::Default.marks(3), ("dock-mark-dot", 1));
        assert_eq!(IndicatorStyle::Dots.marks(3), ("dock-mark-dot", 3));
        assert_eq!(IndicatorStyle::Dashes.marks(9), ("dock-mark-dash", 4));
        assert_eq!(IndicatorStyle::Solid.marks(2), ("dock-mark-solid", 1));
        assert_eq!(IndicatorStyle::from_nick("METRO"), IndicatorStyle::Dots);
        assert_eq!(IndicatorStyle::from_nick("DOT"), IndicatorStyle::Default);
    }

    /// GNOME Shell's extension keys, as gnome-shell 51 defines them.
    const SHELL_FIXTURE: &str = r#"<schemalist>
  <schema id="org.gnome.shell" path="/org/gnome/shell/">
    <key name="enabled-extensions" type="as"><default>[]</default></key>
    <key name="disabled-extensions" type="as"><default>[]</default></key>
    <key name="disable-user-extensions" type="b"><default>false</default></key>
  </schema>
</schemalist>"#;

    #[test]
    fn enabling_the_extension_in_gnome_shell_turns_the_dock_on() {
        let fixture = SettingsFixture::new(SHELL_FIXTURE);
        let shell = fixture.settings(SHELL_SCHEMA);
        assert!(!extension_enabled(Some(&shell)));
        // An image's default list (Marlin's GNOME session enables Dash to
        // Dock) is not the user's choice.
        let image = SettingsFixture::new(&SHELL_FIXTURE.replace(
            r#"name="enabled-extensions" type="as"><default>[]"#,
            r#"name="enabled-extensions" type="as"><default>['dash-to-dock@micxgx.gmail.com']"#,
        ));
        assert!(!extension_enabled(Some(&image.settings(SHELL_SCHEMA))));
        shell
            .set_strv("enabled-extensions", ["dash-to-dock@micxgx.gmail.com"])
            .unwrap();
        assert!(extension_enabled(Some(&shell)));
        assert!(Prefs::read(None, Some(&shell)).enabled);
        shell
            .set_strv("disabled-extensions", ["dash-to-dock@micxgx.gmail.com"])
            .unwrap();
        assert!(!extension_enabled(Some(&shell)));
        shell.set_strv("disabled-extensions", [""; 0]).unwrap();
        shell
            .set_strv("enabled-extensions", ["ubuntu-dock@ubuntu.com"])
            .unwrap();
        assert!(extension_enabled(Some(&shell)));
        shell.set_boolean("disable-user-extensions", true).unwrap();
        assert!(!extension_enabled(Some(&shell)));
    }

    #[test]
    fn the_installed_schema_reads_dash_to_docks_keys_live() {
        let _guard = crate::test_dispatch_guard();
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let settings = fixture.settings(SCHEMA);
        assert_eq!(Prefs::read(Some(&settings), None), Prefs::default());
        let changed = Rc::new(Cell::new(false));
        let seen = changed.clone();
        settings.connect_changed(None, move |_, _| seen.set(true));
        settings.set_boolean("enabled", true).unwrap();
        settings.set_string("dock-position", "LEFT").unwrap();
        settings
            .set_string("intellihide-mode", "ALL_WINDOWS")
            .unwrap();
        settings.set_boolean("dock-fixed", true).unwrap();
        settings.set_int("dash-max-icon-size", 32).unwrap();
        settings.set_double("show-delay", 0.5).unwrap();
        settings.set_boolean("extend-height", true).unwrap();
        dispatch_until(&glib::MainContext::default(), || changed.get());
        assert_eq!(
            Prefs::read(Some(&settings), None),
            Prefs {
                enabled: true,
                position: Position::Left,
                intellihide_mode: IntellihideMode::AllWindows,
                dock_fixed: true,
                max_icon_size: 32,
                show_delay_ms: 500,
                extend_height: true,
                ..Prefs::default()
            }
        );
        // Dash to Dock's dconf path: its users' settings carry over.
        assert_eq!(
            settings.path().unwrap().as_str(),
            "/org/gnome/shell/extensions/dash-to-dock/"
        );
    }

    /// Each key Tuna shares with Dash to Dock keeps the extension's type
    /// and default (dash-to-dock's
    /// schemas/org.gnome.shell.extensions.dash-to-dock.gschema.xml), so a
    /// value it wrote reads the same here.
    #[test]
    fn shared_keys_keep_dash_to_docks_types_and_defaults() {
        let fixture = SettingsFixture::new(include_str!(
            "../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let settings = fixture.settings(SCHEMA);
        let schema = settings.settings_schema().unwrap();
        let upstream: &[(&str, &str, &str)] = &[
            ("dock-position", "s", "'BOTTOM'"),
            ("dock-fixed", "b", "false"),
            ("autohide", "b", "true"),
            ("intellihide", "b", "true"),
            ("intellihide-mode", "s", "'FOCUS_APPLICATION_WINDOWS'"),
            ("autohide-in-fullscreen", "b", "false"),
            ("require-pressure-to-show", "b", "true"),
            ("pressure-threshold", "d", "100.0"),
            ("show-delay", "d", "0.25"),
            ("hide-delay", "d", "0.20000000000000001"),
            ("animation-time", "d", "0.20000000000000001"),
            ("extend-height", "b", "false"),
            ("height-fraction", "d", "0.90000000000000002"),
            ("dash-max-icon-size", "i", "48"),
            ("icon-size-fixed", "b", "false"),
            ("show-show-apps-button", "b", "true"),
            ("show-running", "b", "true"),
            ("show-favorites", "b", "true"),
            ("show-apps-at-top", "b", "false"),
            ("show-trash", "b", "true"),
            ("show-mounts", "b", "true"),
            ("show-mounts-only-mounted", "b", "true"),
            ("show-mounts-network", "b", "false"),
            ("click-action", "s", "'cycle-windows'"),
            ("shift-click-action", "s", "'minimize'"),
            ("middle-click-action", "s", "'launch'"),
            ("shift-middle-click-action", "s", "'launch'"),
            ("scroll-action", "s", "'do-nothing'"),
            ("running-indicator-style", "s", "'DEFAULT'"),
            ("multi-monitor", "b", "false"),
            ("preferred-monitor-by-connector", "s", "'primary'"),
            ("disable-overview-on-startup", "b", "false"),
        ];
        for (name, ty, default) in upstream {
            assert!(schema.has_key(name), "{name}");
            let key = schema.key(name);
            assert_eq!(key.value_type().as_str(), *ty, "{name}");
            assert_eq!(
                key.default_value().print(false).as_str(),
                *default,
                "{name}"
            );
        }
        // The enums take Dash to Dock's nicks.
        for (name, nicks) in [
            ("dock-position", &["TOP", "RIGHT", "BOTTOM", "LEFT"][..]),
            (
                "intellihide-mode",
                &[
                    "ALL_WINDOWS",
                    "FOCUS_APPLICATION_WINDOWS",
                    "MAXIMIZED_WINDOWS",
                    "ALWAYS_ON_TOP",
                ][..],
            ),
        ] {
            for nick in nicks {
                assert!(settings.set_string(name, nick).is_ok(), "{name} {nick}");
            }
            assert!(
                !schema.key(name).range_check(&"bogus".to_variant()),
                "{name}"
            );
        }
    }
}
