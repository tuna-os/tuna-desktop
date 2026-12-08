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
    let (mx, my, mw, mh) = monitor;
    let (w, h) = size;
    let top = tuna_shell_control::PANEL_HEIGHT as i32;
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

/// Whether an item's app menu is open under `widget` (app_menu.rs marks
/// its tile `menu-open`).
fn menu_open(widget: &gtk::Widget) -> bool {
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
    /// The dock's size when last shown, for the edge strip.
    last_size: Cell<(i32, i32)>,
    /// The overview's relayout, run when a key changes.
    on_prefs: RefCell<Option<Rc<dyn Fn()>>>,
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
            last_size: Cell::new((0, 0)),
            on_prefs: RefCell::new(None),
        });
        dock.prefs
            .set(Prefs::read(dock.settings.as_ref(), dock.shell.as_ref()));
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

    fn reload(&self) {
        let prefs = Prefs::read(self.settings.as_ref(), self.shell.as_ref());
        if prefs == self.prefs.replace(prefs) {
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
        let relayout = self.on_prefs.borrow().clone();
        match relayout {
            Some(relayout) => relayout(),
            None => self.update(),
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
        if cell.replace(inside) != inside {
            self.update();
        }
    }

    /// The report for the output the dock is on: its monitor's connector,
    /// else the one report there is.
    fn overlap(&self) -> Overlap {
        let overlaps = self.overlaps.borrow();
        let connector = [&self.window, &self.edge]
            .into_iter()
            .filter_map(|window| window.surface())
            .find_map(|surface| {
                gtk::prelude::WidgetExt::display(&self.window).monitor_at_surface(&surface)
            })
            .and_then(|monitor| monitor.connector());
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
            // The edge strip counts only while it reveals.
            hovered: self.on_dock.get() || (self.on_edge.get() && edge_reveals(prefs, overlap)),
            held: menu_open(self.window.upcast_ref()),
        }
    }

    /// Show or hide after Dash to Dock's delays: a reveal at the edge
    /// waits `show-delay`, leaving the dock waits `hide-delay`, anything
    /// else (the overview, a window moving off or onto it) is at once.
    pub fn update(&self) {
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
        if shown {
            self.window.present();
            self.edge.set_visible(false);
            self.on_edge.set(false);
        } else {
            let size = (self.window.width(), self.window.height());
            if size.0 > 0 && size.1 > 0 {
                self.last_size.set(size);
            }
            self.window.set_visible(false);
            self.on_dock.set(false);
            self.sync_edge();
        }
        eprintln!(
            "tuna-shell-gtk: dock {}",
            if shown { "shown" } else { "hidden" }
        );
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
