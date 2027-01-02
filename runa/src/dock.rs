//! The dash as a dock outside of the overview, with Dash to Dock's settings (docs/dock-and-blur.md).
//! This half runs on the session thread: it reads the settings, and says when the dock is there.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use adw::shell::{DashLook, Mark};
use gio::prelude::*;
use rune::ScreenEdge;
use tuna_shell_control::OutputInfo;
use tuna_shell_control::gsettings::settings;

use crate::app_menu::Anchor;
use crate::core::has;
use crate::dock_outputs::dock_outputs;
use crate::session::Same;
use crate::spot::{Screen, Spot};

const SCHEMA: &str = "org.tuna.shell.dock";
/// Dash to Dock, and Ubuntu's fork of it. One that the user has turned on turns this on.
const EXTENSIONS: [&str; 2] = ["dash-to-dock@micxgx.gmail.com", "ubuntu-dock@ubuntu.com"];
/// What icons shrink to where there is no room (`iconSizes`).
pub const ICON_SIZES: [i32; 8] = [16, 22, 24, 32, 48, 64, 96, 128];

/// What a press on the icon of an app that runs does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// What GNOME does.
    Skip,
    Minimize,
    Launch,
    CycleWindows,
    MinimizeOrOverview,
    FocusOrAppSpread,
    FocusMinimizeOrAppSpread,
    Previews,
    MinimizeOrPreviews,
    FocusOrPreviews,
    FocusMinimizeOrPreviews,
    Quit,
}

fn action(nick: &str) -> Option<Action> {
    Some(match nick {
        "skip" => Action::Skip,
        "minimize" => Action::Minimize,
        "launch" => Action::Launch,
        "cycle-windows" => Action::CycleWindows,
        "minimize-or-overview" => Action::MinimizeOrOverview,
        "previews" => Action::Previews,
        "minimize-or-previews" => Action::MinimizeOrPreviews,
        "focus-or-previews" => Action::FocusOrPreviews,
        "focus-or-appspread" => Action::FocusOrAppSpread,
        "focus-minimize-or-previews" => Action::FocusMinimizeOrPreviews,
        "focus-minimize-or-appspread" => Action::FocusMinimizeOrAppSpread,
        "quit" => Action::Quit,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scroll {
    Nothing,
    CycleWindows,
    SwitchWorkspace,
}

/// The windows that the dock hides from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dodge {
    All,
    FocusedApp,
    Maximized,
}

/// What the running apps are marked with; `None` is GNOME's one dot.
pub type Marks = Option<Mark>;

/// The settings, with Dash to Dock's defaults.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Prefs {
    pub edge: ScreenEdge,
    pub fixed: bool,
    pub autohide: bool,
    pub intellihide: bool,
    pub dodge: Dodge,
    pub in_fullscreen: bool,
    pub show_delay: Duration,
    pub hide_delay: Duration,
    pub animation: Duration,
    /// Along the whole edge.
    pub extended: bool,
    pub fraction: f64,
    pub icon: i32,
    pub icon_fixed: bool,
    pub show_apps: bool,
    pub apps_first: bool,
    pub running: bool,
    pub favorites: bool,
    pub trash: bool,
    pub mounts: bool,
    pub network: bool,
    /// Those that can be mounted too.
    pub unmounted: bool,
    pub click: Action,
    pub shift_click: Action,
    pub middle_click: Action,
    pub shift_middle_click: Action,
    pub scroll: Scroll,
    pub marks: Marks,
    pub needs_pressure: bool,
    pub pressure: u32,
    /// On every monitor.
    pub everywhere: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            edge: ScreenEdge::Bottom,
            fixed: false,
            autohide: true,
            intellihide: true,
            dodge: Dodge::FocusedApp,
            in_fullscreen: false,
            show_delay: Duration::from_millis(250),
            hide_delay: Duration::from_millis(200),
            animation: Duration::from_millis(200),
            extended: false,
            fraction: 0.9,
            icon: 48,
            icon_fixed: false,
            show_apps: true,
            apps_first: false,
            running: true,
            favorites: true,
            trash: true,
            mounts: true,
            network: false,
            unmounted: false,
            click: Action::CycleWindows,
            shift_click: Action::Minimize,
            middle_click: Action::Launch,
            shift_middle_click: Action::Launch,
            scroll: Scroll::Nothing,
            marks: None,
            needs_pressure: true,
            pressure: 100,
            everywhere: false,
        }
    }
}

/// The user has turned on one of these extensions. An image that does so for its GNOME session
/// doesn't count.
pub fn shell_extension_enabled(shell: Option<&gio::Settings>, uuids: &[&str]) -> bool {
    let Some(s) = shell.filter(|s| has(s, "enabled-extensions")) else {
        return false;
    };
    if has(s, "disable-user-extensions") && s.boolean("disable-user-extensions") {
        return false;
    }
    let on = s.user_value("enabled-extensions");
    let on: Vec<String> = on.and_then(|v| v.get()).unwrap_or_default();
    let off = match has(s, "disabled-extensions") {
        true => s.strv("disabled-extensions").into_iter().collect(),
        false => Vec::new(),
    };
    let off = |id: &str| off.iter().any(|o| o == id);
    uuids
        .iter()
        .any(|id| on.iter().any(|o| o == id) && !off(id))
}

impl Prefs {
    /// `None` without a dock.
    fn read(own: Option<&gio::Settings>, shell: Option<&gio::Settings>) -> Option<Self> {
        let flag = |key: &str, default: bool| {
            let own = own.filter(|s| has(s, key));
            own.map_or(default, |s| s.boolean(key))
        };
        if !flag("enabled", false) && !shell_extension_enabled(shell, &EXTENSIONS) {
            return None;
        }
        let d = Self::default();
        let nick = |key: &str| {
            let own = own.filter(|s| has(s, key));
            own.map_or_else(String::new, |s| s.string(key).into())
        };
        let number = |key: &str| {
            let own = own.filter(|s| has(s, key))?;
            Some(own.double(key)).filter(|v| v.is_finite())
        };
        let time = |key: &str, default| {
            number(key).map_or(default, |v| Duration::from_secs_f64(v.clamp(0.0, 60.0)))
        };
        let click = |key: &str, default| action(&nick(key)).unwrap_or(default);
        Some(Self {
            edge: match nick("dock-position").as_str() {
                "TOP" => ScreenEdge::Top,
                "LEFT" => ScreenEdge::Left,
                "RIGHT" => ScreenEdge::Right,
                _ => ScreenEdge::Bottom,
            },
            fixed: flag("dock-fixed", d.fixed),
            autohide: flag("autohide", d.autohide),
            intellihide: flag("intellihide", d.intellihide),
            dodge: match nick("intellihide-mode").as_str() {
                "ALL_WINDOWS" => Dodge::All,
                // The compositor has no windows that are always on top.
                "MAXIMIZED_WINDOWS" | "ALWAYS_ON_TOP" => Dodge::Maximized,
                _ => Dodge::FocusedApp,
            },
            in_fullscreen: flag("autohide-in-fullscreen", d.in_fullscreen),
            show_delay: time("show-delay", d.show_delay),
            hide_delay: time("hide-delay", d.hide_delay),
            animation: time("animation-time", d.animation),
            extended: flag("extend-height", d.extended),
            fraction: number("height-fraction").map_or(d.fraction, |v| v.clamp(0.1, 1.0)),
            icon: own
                .filter(|s| has(s, "dash-max-icon-size"))
                .map_or(d.icon, |s| s.int("dash-max-icon-size").clamp(16, 128)),
            icon_fixed: flag("icon-size-fixed", d.icon_fixed),
            show_apps: flag("show-show-apps-button", d.show_apps),
            apps_first: flag("show-apps-at-top", d.apps_first),
            running: flag("show-running", d.running),
            favorites: flag("show-favorites", d.favorites),
            trash: flag("show-trash", d.trash),
            mounts: flag("show-mounts", d.mounts),
            network: flag("show-mounts-network", d.network),
            unmounted: !flag("show-mounts-only-mounted", !d.unmounted),
            click: click("click-action", d.click),
            shift_click: click("shift-click-action", d.shift_click),
            middle_click: click("middle-click-action", d.middle_click),
            shift_middle_click: click("shift-middle-click-action", d.shift_middle_click),
            scroll: match nick("scroll-action").as_str() {
                "cycle-windows" => Scroll::CycleWindows,
                "switch-workspace" => Scroll::SwitchWorkspace,
                _ => Scroll::Nothing,
            },
            marks: match nick("running-indicator-style").as_str() {
                "DOTS" | "CILIORA" | "METRO" | "BINARY" => Some(Mark::Dot),
                "SQUARES" => Some(Mark::Square),
                "DASHES" => Some(Mark::Dash),
                "SEGMENTED" => Some(Mark::Segment),
                "SOLID" => Some(Mark::Solid),
                _ => None,
            },
            needs_pressure: flag("require-pressure-to-show", d.needs_pressure),
            pressure: number("pressure-threshold")
                .map_or(d.pressure, |v| v.clamp(1.0, 2000.0).round() as u32),
            everywhere: flag("multi-monitor", d.everywhere),
        })
    }

    /// The marks of an app with this many windows.
    pub fn marked(&self, windows: usize) -> (Mark, usize) {
        match self.marks {
            _ if windows == 0 => (Mark::Dot, 0),
            None => (Mark::Dot, 1),
            Some(Mark::Solid) => (Mark::Solid, 1),
            Some(mark) => (mark, windows.min(4)),
        }
    }

    /// How long the dock may be on an edge of this length.
    pub fn most(&self, length: f32) -> f32 {
        match self.extended {
            true => length,
            false => (f64::from(length) * self.fraction).floor() as f32,
        }
    }

    /// How it looks with this many items, on an edge of this length.
    pub fn look(&self, items: usize, line: bool, length: f32) -> DashLook {
        let line = if line { 9 } else { 0 };
        let room = (self.most(length) as i32 - 20 - line) / (items.max(1) as i32) - 16;
        let icon = if self.icon_fixed || items == 0 || room >= self.icon {
            self.icon
        } else {
            let mut sizes = ICON_SIZES.iter().rev().copied();
            sizes
                .find(|s| *s <= room && *s <= self.icon)
                .unwrap_or(ICON_SIZES[0])
        };
        DashLook {
            icon: icon as f32,
            edge: self.edge,
            flat: self.extended,
        }
    }
}

/// The trash, or a volume.
pub struct Place {
    pub name: String,
    pub open: Do,
    pub icon: Option<rune::Pixels>,
}

/// What the surfaces draw it from.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub prefs: Prefs,
    pub places: Same<Vec<Place>>,
    /// One for each monitor that has one. The overview's dash is the first.
    pub docks: Vec<One>,
    /// The first has the keyboard, outside of the overview.
    pub keys: bool,
    /// How often it was left. It can have the keyboard without `keys`, from an overview that closed.
    pub left: u64,
}

/// The dock of one monitor.
#[derive(Clone, Debug, PartialEq)]
pub struct One {
    pub on: Spot,
    pub shown: bool,
    /// The edge of the screen brings it back.
    pub strip: bool,
}

#[cfg(test)]
impl View {
    /// One dock, on this monitor.
    pub fn alone(prefs: Prefs, on: Spot) -> Self {
        let (shown, strip) = (true, false);
        Self {
            prefs,
            places: Same::new(Vec::new()),
            docks: vec![One { on, shown, strip }],
            keys: false,
            left: 0,
        }
    }
}

/// What its surfaces tell.
#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    /// The pointer came onto the dock of this monitor or left it.
    Over(Option<String>, bool),
    /// The same for the edge of the screen.
    AtEdge(Option<String>, bool),
    Click {
        app: String,
        middle: bool,
        shift: bool,
        /// Not in the middle, nor with a key held.
        plain: bool,
        /// Its icon.
        at: Anchor,
    },
    /// Over an app, or elsewhere on the dock.
    Scroll {
        app: Option<String>,
        down: bool,
    },
    Open(String),
    /// Mounts the volume of this [`volume_id`] and opens it.
    Mount(String),
    /// The keyboard went away, or the user wants it back in the window.
    Leave,
}

/// What a press does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Goes to the app, or starts it.
    Default,
    Launch,
    Activate(u64),
    Minimize(Vec<u64>),
    Close(Vec<u64>),
    Overview,
    /// Shows the app's windows beside its icon.
    Previews,
}

/// How an icon was pressed, for the actions that care.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Press {
    /// Not in the middle, nor with a key held.
    pub plain: bool,
    pub overview: bool,
    /// The app's window that asks for attention.
    pub urgent: Option<u64>,
}

/// The window after the focused one, or before it, in the order they were opened in.
pub fn cycle(windows: &[u64], focused: Option<u64>, backward: bool) -> Option<u64> {
    let mut all = windows.to_vec();
    all.sort_unstable();
    let count = all.len();
    let at = focused.and_then(|f| all.iter().position(|w| *w == f));
    match at {
        Some(at) if backward => Some(all[(at + count - 1) % count]),
        Some(at) => Some(all[(at + 1) % count]),
        None => all.first().copied(),
    }
}

/// `windows` are those of the app, the last used one first. The app spread is the overview.
pub fn plan(action: Action, windows: &[u64], focused: Option<u64>, press: Press) -> Plan {
    use Action as A;
    let Some(&last) = windows.first() else {
        return Plan::Default;
    };
    let single = windows.len() == 1;
    let many = !single || !press.plain;
    let recent = Plan::Activate(last);
    let minimize = || Plan::Minimize(windows.to_vec());
    match action {
        A::Skip => Plan::Default,
        A::Launch => Plan::Launch,
        A::Quit => Plan::Close(windows.to_vec()),
        A::Previews if press.overview => recent,
        A::Previews => match press.urgent {
            Some(urgent) => Plan::Activate(urgent),
            None if many => Plan::Previews,
            None => recent,
        },
        A::MinimizeOrPreviews if many => Plan::Previews,
        _ if !focused.is_some_and(|f| windows.contains(&f)) => recent,
        A::FocusOrPreviews | A::FocusMinimizeOrPreviews if many => Plan::Previews,
        A::FocusOrPreviews => recent,
        A::Minimize | A::MinimizeOrPreviews | A::FocusMinimizeOrPreviews => minimize(),
        A::CycleWindows => cycle(windows, focused, false).map_or(Plan::Default, Plan::Activate),
        A::MinimizeOrOverview | A::FocusMinimizeOrAppSpread if single => minimize(),
        A::FocusOrAppSpread if single => recent,
        A::MinimizeOrOverview | A::FocusOrAppSpread | A::FocusMinimizeOrAppSpread => Plan::Overview,
    }
}

/// Which windows reach the dock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Overlap {
    pub any: bool,
    pub focused_app: bool,
    pub maximized: bool,
    pub fullscreen: bool,
}

/// What besides the settings decides whether the dock is there.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Now {
    overview: bool,
    overlap: Overlap,
    hovered: bool,
    /// One of its menus is open, or it has the keyboard.
    held: bool,
}

/// `_updateDashVisibility`.
fn wants_shown(p: &Prefs, now: Now) -> bool {
    let engaged = now.hovered || now.held;
    if now.overview {
        true
    } else if now.overlap.fullscreen {
        p.in_fullscreen && engaged
    } else if p.fixed || engaged {
        true
    } else if p.intellihide {
        !match p.dodge {
            Dodge::All => now.overlap.any,
            Dodge::FocusedApp => now.overlap.focused_app,
            Dodge::Maximized => now.overlap.maximized,
        }
    } else {
        !p.autohide
    }
}

/// Whether the edge of the screen brings a hidden dock back.
fn edge_reveals(p: &Prefs, overlap: Overlap) -> bool {
    !p.fixed && p.autohide && (!overlap.fullscreen || p.in_fullscreen)
}

#[derive(Default)]
pub struct Dock {
    own: Option<gio::Settings>,
    shell: Option<gio::Settings>,
    prefs: Option<Prefs>,
    /// The connector of the monitor it is on, unless it is on all of them.
    preferred: String,
    places: Same<Vec<Place>>,
    /// The connectors of the monitors there are.
    outputs: Vec<String>,
    /// By monitor.
    overlaps: BTreeMap<String, Overlap>,
    docks: Vec<State>,
    /// Windows the dock has minimized. They stay the active ones for the compositor until there is
    /// another.
    minimized: Vec<u64>,
    /// Those that ask for attention.
    urgent: BTreeSet<u64>,
    /// What the compositor knows of the pressure: for which connection, and how much.
    told: Option<(u64, u32)>,
    /// The first dock has the keyboard, which it got from this window.
    keys: Option<Option<u64>>,
    left: u64,
}

/// Whether the dock of one monitor is there, and why.
#[derive(Default)]
struct State {
    on: Spot,
    overlap: Overlap,
    over: bool,
    at_edge: bool,
    /// The pointer was pushed against the edge.
    pressed: bool,
    /// `None` as long as nobody knows where it is.
    shown: Option<bool>,
    waits: Option<(bool, Instant)>,
}

impl Dock {
    /// `changed` runs when a setting, the trash or a volume has changed.
    pub fn new(shell: Option<gio::Settings>, changed: impl Fn() + Clone + 'static) -> Self {
        let own = settings(SCHEMA);
        if let Some(own) = &own {
            let changed = changed.clone();
            own.connect_changed(None, move |_, _| changed());
        }
        let extensions = [
            "enabled-extensions",
            "disabled-extensions",
            "disable-user-extensions",
        ];
        for key in extensions {
            if let Some(shell) = shell.as_ref().filter(|s| has(s, key)) {
                let changed = changed.clone();
                shell.connect_changed(Some(key), move |_, _| changed());
            }
        }
        let mut dock = Self {
            own,
            shell,
            ..Self::default()
        };
        dock.read();
        dock
    }

    /// Whether the settings have changed.
    pub fn read(&mut self) -> bool {
        let prefs = Prefs::read(self.own.as_ref(), self.shell.as_ref());
        let own = self.own.as_ref();
        let own = own.filter(|s| has(s, "preferred-monitor-by-connector"));
        let preferred = own.map(|s| s.string("preferred-monitor-by-connector").into());
        self.preferred = preferred.unwrap_or_else(|| "primary".into());
        if prefs == self.prefs {
            return false;
        }
        self.prefs = prefs;
        // It is shown where it is now, so that the compositor knows which windows are there.
        for dock in &mut self.docks {
            (dock.shown, dock.waits) = (None, None);
        }
        true
    }

    /// Puts a dock on each monitor that is to have one. `outputs` are those of the compositor and
    /// `screens` those a surface can be put on; `screen` is how big the primary one is.
    pub fn place(&mut self, outputs: &[OutputInfo], screens: &[Screen], screen: (f32, f32)) {
        let known = |name: &str| screens.iter().find(|s| s.name == name);
        let all = outputs.iter().filter(|o| known(&o.name).is_some());
        let all: Vec<_> = all.map(|o| (o.name.clone(), o.primary)).collect();
        let everywhere = self.prefs.is_some_and(|p| p.everywhere);
        let primary = outputs.iter().find(|o| o.primary).or(outputs.first());
        let from = primary.and_then(|o| known(&o.name)).map(|s| s.at);
        let spot = |name: String| {
            let output = outputs.iter().find(|o| o.name == name)?;
            let on = known(&name)?;
            let [x, y] = from.unwrap_or(on.at);
            let bare = primary.is_some_and(|p| p.name != name);
            let target = on.target.clone();
            Some(Spot {
                target,
                at: [on.at[0] - x, on.at[1] - y],
                size: (output.width as f32, output.height as f32),
                bare,
                output: Some(name),
            })
        };
        let to = dock_outputs(everywhere, &self.preferred, &all).into_iter();
        let mut to: Vec<Spot> = to.filter_map(spot).collect();
        if to.is_empty() {
            to.push(Spot {
                output: primary.map(|o| o.name.clone()),
                ..Spot::primary(screen)
            });
        }
        // What is said of a monitor can come before the monitor.
        let there: Vec<_> = outputs.iter().map(|o| o.name.clone()).collect();
        for gone in self.outputs.iter().filter(|o| !there.contains(o)) {
            self.overlaps.remove(gone);
        }
        self.outputs = there;
        let mut old = std::mem::take(&mut self.docks);
        let keep = |on: Spot| {
            let at = old.iter().position(|d| d.on.output == on.output);
            let kept = at.map(|at| old.swap_remove(at)).unwrap_or_default();
            State { on, ..kept }
        };
        self.docks = to.into_iter().map(keep).collect();
    }

    pub fn prefs(&self) -> Option<Prefs> {
        self.prefs
    }

    pub fn set_places(&mut self, places: Vec<Place>) {
        self.places = Same::new(places);
    }

    pub fn overlaps(&mut self, output: String, overlap: Overlap) {
        self.overlaps.insert(output, overlap);
    }

    pub fn pushed(&mut self, output: &str) {
        for dock in &mut self.docks {
            dock.pressed |= dock.on.output.as_ref().is_none_or(|o| o == output);
        }
    }

    fn on(&mut self, output: &Option<String>) -> Option<&mut State> {
        self.docks.iter_mut().find(|d| d.on.output == *output)
    }

    pub fn point(&mut self, output: &Option<String>, over: bool) {
        if let Some(dock) = self.on(output) {
            dock.over = over;
            // Pushing against the edge brings it until the pointer leaves the dock.
            dock.pressed &= over;
        }
    }

    pub fn point_at_edge(&mut self, output: &Option<String>, on: bool) {
        if let Some(dock) = self.on(output) {
            dock.at_edge = on;
        }
    }

    /// Notes that these windows were minimized here, or brought back.
    pub fn minimized(&mut self, windows: &[u64], on: bool) {
        self.minimized.retain(|w| !windows.contains(w));
        if on {
            self.minimized.extend_from_slice(windows);
        }
    }

    /// A window asks for attention, or no longer.
    pub fn attention(&mut self, window: u64, asks: bool) {
        match asks {
            true => self.urgent.insert(window),
            false => self.urgent.remove(&window),
        };
    }

    /// The first of these that asks for attention.
    pub fn urgent(&self, windows: &[u64]) -> Option<u64> {
        windows.iter().copied().find(|w| self.urgent.contains(w))
    }

    /// There still is a dock on this monitor, which is as it was.
    pub fn has(&self, on: &Spot) -> bool {
        self.prefs.is_some() && self.docks.iter().any(|d| d.on == *on)
    }

    pub fn focused(&self, reported: Option<u64>) -> Option<u64> {
        reported.filter(|w| !self.minimized.contains(w))
    }

    /// How far the compositor lets the pointer be pushed, when it has to be told.
    pub fn pressure(&mut self, connection: u64) -> Option<u32> {
        let p = self.prefs.filter(|p| p.autohide && p.needs_pressure);
        let now = (connection, p.map_or(0, |p| p.pressure.max(1)));
        (self.told.replace(now) != Some(now)).then_some(now.1)
    }

    /// The keyboard comes to the first dock from this window. False without a dock.
    pub fn take_keys(&mut self, from: Option<u64>) -> bool {
        let there = self.prefs.is_some() && !self.docks.is_empty();
        self.keys = there.then_some(from);
        there
    }

    pub fn leave(&mut self) {
        self.keys = None;
        self.left += 1;
    }

    /// Lets the keyboard go once there is something else for it.
    pub fn keep_keys(&mut self, focused: Option<u64>, elsewhere: bool) {
        self.keys = self.keys.filter(|from| *from == focused && !elsewhere);
    }

    /// Shows or hides them, and says when to look again. `held` is where a menu is open.
    pub fn follow(
        &mut self,
        time: Instant,
        overview: bool,
        held: Option<&Spot>,
    ) -> Option<Duration> {
        let p = self.prefs?;
        let waits = self.docks.iter_mut().enumerate().filter_map(|(i, dock)| {
            let own = dock.on.output.as_ref();
            let overlap = match own {
                Some(own) => self.overlaps.get(own),
                None => self
                    .overlaps
                    .values()
                    .next()
                    .filter(|_| self.overlaps.len() == 1),
            };
            dock.overlap = overlap.copied().unwrap_or_default();
            let held = held.is_some_and(|h| h.output == dock.on.output);
            let held = held || (i == 0 && self.keys.is_some());
            dock.follow(&p, time, overview, held, i > 0)
        });
        waits.min()
    }

    pub fn view(&self) -> Option<View> {
        let prefs = self.prefs?;
        let one = |dock: &State| {
            let shown = dock.shown.unwrap_or(true);
            One {
                on: dock.on.clone(),
                shown,
                strip: !shown && edge_reveals(&prefs, dock.overlap),
            }
        };
        Some(View {
            prefs,
            places: self.places.clone(),
            docks: self.docks.iter().map(one).collect(),
            keys: self.keys.is_some(),
            left: self.left,
        })
    }
}

impl State {
    fn now(&self, p: &Prefs, overview: bool, held: bool) -> Now {
        let edge = match p.autohide && p.needs_pressure {
            true => self.pressed,
            false => self.at_edge,
        };
        Now {
            overview,
            overlap: self.overlap,
            hovered: self.over || (edge && edge_reveals(p, self.overlap)),
            held,
        }
    }

    fn put(&mut self, shown: bool, other: bool) {
        let known = self.shown.replace(shown);
        self.waits = None;
        if known != Some(shown) {
            let now = if shown { "shown" } else { "hidden" };
            match self.on.output.as_ref().filter(|_| other) {
                Some(output) => eprintln!("{}: dock {now} on {output}", crate::NAME),
                None => eprintln!("{}: dock {now}", crate::NAME),
            }
        }
        if shown {
            self.at_edge = false;
        } else {
            (self.over, self.pressed) = (false, false);
        }
    }

    /// Shows or hides it, and says when to look again. The pointer has to rest at the edge for a
    /// while and to be gone for a while; everything else is followed at once.
    fn follow(
        &mut self,
        p: &Prefs,
        time: Instant,
        overview: bool,
        held: bool,
        other: bool,
    ) -> Option<Duration> {
        let now = self.now(p, overview, held);
        let want = wants_shown(p, now);
        if self.shown.is_none() {
            // The compositor has to learn where it is.
            let waits = self.waits;
            self.put(true, other);
            self.waits = waits;
        }
        let shown = self.shown == Some(true);
        if shown == want {
            self.waits = None;
            return None;
        }
        let until = match self.waits {
            Some((to, until)) if to == want => until,
            _ => {
                time + match want {
                    _ if overview => Duration::ZERO,
                    true if now.hovered => p.show_delay,
                    false if !now.hovered => p.hide_delay,
                    _ => Duration::ZERO,
                }
            }
        };
        if until <= time {
            self.put(want, other);
            return None;
        }
        self.waits = Some((want, until));
        Some(until - time)
    }
}

/// What tells a volume from the others while it is there.
fn volume_id(volume: &gio::Volume) -> String {
    let known = ["unix-device", "uuid"].map(|kind| volume.identifier(kind));
    let known = known.into_iter().flatten().next();
    known.unwrap_or_else(|| volume.name()).into()
}

/// The volume of this id.
pub fn volume(id: &str) -> Option<gio::Volume> {
    let volumes = gio::VolumeMonitor::get().volumes();
    volumes.into_iter().find(|v| volume_id(v) == id)
}

/// The volumes that can be taken out, those that can be mounted, and the trash.
pub fn places(p: Prefs, picture: impl Fn(&str) -> Option<rune::Pixels>) -> Vec<Place> {
    let monitor = gio::VolumeMonitor::get();
    let mut places = Vec::new();
    let drive = |icon: gio::Icon| {
        let names = icon.downcast_ref::<gio::ThemedIcon>().map(|i| i.names());
        let name = names.and_then(|n| n.first().map(|n| n.to_string()));
        picture(name.as_deref().unwrap_or("drive-harddisk"))
    };
    let mounts = match p.mounts {
        true => monitor.mounts(),
        false => Vec::new(),
    };
    for mount in mounts {
        let uri = mount.root().uri().to_string();
        let own = mount.can_unmount() || mount.can_eject();
        if mount.is_shadowed() || !own || (!uri.starts_with("file://") && !p.network) {
            continue;
        }
        places.push(Place {
            name: mount.name().into(),
            icon: drive(mount.icon()),
            open: Do::Open(uri),
        });
    }
    let volumes = match p.mounts && p.unmounted {
        true => monitor.volumes(),
        false => Vec::new(),
    };
    for volume in volumes {
        let network = volume.identifier("class").is_some_and(|c| c == "network");
        if volume.get_mount().is_none() && volume.can_mount() && (p.network || !network) {
            places.push(Place {
                name: volume.name().into(),
                icon: drive(volume.icon()),
                open: Do::Mount(volume_id(&volume)),
            });
        }
    }
    if p.trash {
        const COUNT: &str = "trash::item-count";
        let trash = gio::File::for_uri("trash:///");
        let none = gio::FileQueryInfoFlags::NONE;
        let info = trash.query_info(COUNT, none, gio::Cancellable::NONE);
        let full = info.is_ok_and(|i| i.attribute_uint32(COUNT) > 0);
        places.push(Place {
            name: "Trash".into(),
            open: Do::Open("trash:///".into()),
            icon: picture(if full {
                "user-trash-full"
            } else {
                "user-trash"
            }),
        });
    }
    places
}

/// Has `changed` run when the trash or a volume changes. It stops with what is returned.
pub fn watch_places(changed: impl Fn() + Clone + 'static) -> Option<gio::FileMonitor> {
    let volumes = gio::VolumeMonitor::get();
    let signals = ["added", "removed", "changed"].into_iter();
    for signal in signals.flat_map(|s| [format!("mount-{s}"), format!("volume-{s}")]) {
        let changed = changed.clone();
        volumes.connect_local(&signal, false, move |_| {
            changed();
            None
        });
    }
    // GIO forgets the volumes with their monitor.
    std::mem::forget(volumes);
    let trash = gio::File::for_uri("trash:///");
    let none = gio::FileMonitorFlags::NONE;
    let trash = trash.monitor_directory(none, gio::Cancellable::NONE).ok()?;
    trash.connect_changed(move |_, _, _, _| changed());
    Some(trash)
}

#[cfg(test)]
mod tests {
    use rune::{DisplayId, DisplayTarget};

    use super::*;

    fn dock(change: impl FnOnce(&mut Prefs)) -> Dock {
        let mut prefs = Prefs::default();
        change(&mut prefs);
        let mut dock = Dock {
            prefs: Some(prefs),
            preferred: "primary".into(),
            ..Dock::default()
        };
        plug(&mut dock, &["DP-1", "DP-2"]);
        dock
    }

    /// These are the monitors now, the primary one first and each at the right of the one before.
    fn plug(dock: &mut Dock, names: &[&str]) {
        let all = names.iter().enumerate().map(|(i, name)| {
            let output = OutputInfo {
                name: (*name).into(),
                width: 1280,
                height: 800,
                primary: i == 0,
            };
            let screen = Screen {
                name: (*name).into(),
                target: DisplayTarget::Id(DisplayId::from_raw(i as u64)),
                at: [1280.0 * i as f32, 0.0],
            };
            (output, screen)
        });
        let (outputs, screens): (Vec<_>, Vec<_>) = all.unzip();
        dock.place(&outputs, &screens, (1280.0, 800.0));
    }

    /// Where there are docks, and in capitals where they can be seen.
    fn seen(dock: &Dock) -> String {
        let docks = dock.view().map(|v| v.docks).unwrap_or_default();
        let one = |d: &One| {
            let name = d.on.output.clone().unwrap_or_default();
            if d.shown { name } else { name.to_lowercase() }
        };
        docks.iter().map(one).collect::<Vec<_>>().join(" ")
    }

    fn covered() -> Overlap {
        Overlap {
            any: true,
            focused_app: true,
            ..Overlap::default()
        }
    }

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn there_is_no_dock_until_it_is_turned_on() {
        assert_eq!(Prefs::read(None, None), None);
        let mut none = Dock::default();
        assert_eq!(none.follow(Instant::now(), false, None), None);
        assert_eq!(none.view(), None);
        assert_eq!(none.pressure(1), Some(0));
        assert_eq!(none.pressure(1), None);
    }

    #[test]
    fn it_leaves_when_a_window_of_the_focused_app_comes_and_returns_at_the_edge() {
        let (mut d, start) = (dock(|_| {}), Instant::now());
        let shown = |d: &Dock| d.view().map(|v| (v.docks[0].shown, v.docks[0].strip));
        let own = Some("DP-1".to_owned());
        assert_eq!(d.follow(start, false, None), None);
        assert_eq!(shown(&d), Some((true, false)));
        d.overlaps("DP-1".into(), covered());
        assert_eq!(d.follow(start, false, None), Some(200 * MS));
        assert_eq!(shown(&d), Some((true, false)));
        d.follow(start + 200 * MS, false, None);
        assert_eq!(shown(&d), Some((false, true)));
        // Resting there is not enough while it wants to be pushed.
        d.point_at_edge(&own, true);
        assert_eq!(d.follow(start + 300 * MS, false, None), None);
        d.pushed("DP-2");
        assert_eq!(d.follow(start + 300 * MS, false, None), None);
        d.pushed("DP-1");
        let wait = d.follow(start + 300 * MS, false, None);
        assert_eq!(wait, Some(250 * MS));
        d.follow(start + 550 * MS, false, None);
        assert_eq!(shown(&d), Some((true, false)));
        // It stays with the pointer, and with its menu.
        d.point(&own, true);
        assert_eq!(d.follow(start + 600 * MS, false, None), None);
        d.point(&own, false);
        let menu = d.docks[0].on.clone();
        assert_eq!(d.follow(start + 600 * MS, false, Some(&menu)), None);
        let wait = d.follow(start + 700 * MS, false, None);
        assert_eq!(wait, Some(200 * MS));
        // The overview has it at once.
        d.follow(start + 900 * MS, false, None);
        assert_eq!(shown(&d), Some((false, true)));
        assert_eq!(d.follow(start + 900 * MS, true, None), None);
        assert_eq!(shown(&d), Some((true, false)));
    }

    #[test]
    fn it_stays_while_it_has_the_keyboard() {
        let (mut d, start) = (dock(|_| {}), Instant::now());
        d.overlaps("DP-1".into(), covered());
        d.follow(start, false, None);
        d.follow(start + 200 * MS, false, None);
        let now = |d: &Dock| d.view().map(|v| (v.docks[0].shown, v.keys));
        assert_eq!(now(&d), Some((false, false)));
        assert!(d.take_keys(Some(7)));
        d.keep_keys(Some(7), false);
        assert_eq!(d.follow(start + 300 * MS, false, None), None);
        assert_eq!(now(&d), Some((true, true)));
        // Another window came to the front.
        d.keep_keys(Some(8), false);
        d.follow(start + 400 * MS, false, None);
        d.follow(start + 600 * MS, false, None);
        assert_eq!(now(&d), Some((false, false)));
        // So did the overview.
        assert!(d.take_keys(None));
        d.keep_keys(None, true);
        assert_eq!(now(&d).map(|n| n.1), Some(false));
        // Escape after that overview closed: it says so without having been given the keyboard.
        let left = |d: &Dock| d.view().map(|v| v.left);
        let before = left(&d);
        d.leave();
        assert_ne!(left(&d), before);
        assert!(!Dock::default().take_keys(None));
    }

    #[test]
    fn every_monitor_has_a_dock_that_hides_from_its_own_windows() {
        let (mut d, start) = (dock(|p| p.everywhere = true), Instant::now());
        d.follow(start, false, None);
        assert_eq!(seen(&d), "DP-1 DP-2");
        let docks = d.view().unwrap().docks;
        assert_eq!((docks[1].on.at, docks[1].on.bare), ([1280.0, 0.0], true));
        d.overlaps("DP-2".into(), covered());
        assert_eq!(d.follow(start, false, None), Some(200 * MS));
        d.follow(start + 200 * MS, false, None);
        assert_eq!(seen(&d), "DP-1 dp-2");
        // A push at one monitor, or the menu of one, says nothing of the other.
        d.overlaps("DP-1".into(), covered());
        d.pushed("DP-2");
        let menu = d.docks[0].on.clone();
        let wait = d.follow(start + 300 * MS, false, Some(&menu));
        assert_eq!(wait, Some(250 * MS));
        d.follow(start + 550 * MS, false, Some(&menu));
        assert_eq!(seen(&d), "DP-1 DP-2");
        d.follow(start + 550 * MS, false, None);
        d.follow(start + 750 * MS, false, None);
        assert_eq!(seen(&d), "dp-1 DP-2");
        d.follow(start + 750 * MS, true, None);
        assert_eq!(seen(&d), "DP-1 DP-2");
    }

    #[test]
    fn docks_follow_monitors_that_come_and_go() {
        let (mut d, start) = (dock(|p| p.everywhere = true), Instant::now());
        d.overlaps("DP-1".into(), covered());
        d.follow(start, false, None);
        d.follow(start + 200 * MS, false, None);
        assert_eq!(seen(&d), "dp-1 DP-2");
        // The one that stays is as it was, and what was known of the other is forgotten.
        plug(&mut d, &["DP-2"]);
        assert_eq!(seen(&d), "DP-2");
        plug(&mut d, &["DP-1", "DP-2", "DP-3"]);
        d.follow(start + 900 * MS, false, None);
        assert_eq!(seen(&d), "DP-1 DP-2 DP-3");
        // Rune hasn't heard of any yet.
        d.place(&[], &[], (800.0, 600.0));
        assert_eq!(d.docks.len(), 1);
        assert_eq!(d.docks[0].on, Spot::primary((800.0, 600.0)));
    }

    #[test]
    fn the_only_dock_follows_the_primary_monitor_back() {
        let output = |name: &str, primary| OutputInfo {
            name: name.into(),
            width: 1280,
            height: 800,
            primary,
        };
        let screen = |name: &str, id| Screen {
            name: name.into(),
            target: DisplayTarget::Id(DisplayId::from_raw(id)),
            at: [0.0, 0.0],
        };
        let mut d = dock(|_| {});
        let both = [screen("DP-1", 1), screen("DP-2", 2)];
        d.place(&[output("DP-1", true)], &both, (1280.0, 800.0));
        assert_eq!(d.docks[0].on.target, both[0].target);
        // The primary one is gone, and the dock is on the other.
        d.place(&[output("DP-2", true)], &both[1..], (1280.0, 800.0));
        assert_eq!(d.docks[0].on.target, both[1].target);
        d.place(
            &[output("DP-1", true), output("DP-2", false)],
            &both,
            (1280.0, 800.0),
        );
        assert_eq!(d.docks[0].on.target, both[0].target);
    }

    #[test]
    fn unmounted_volumes_are_only_for_who_asks_for_them() {
        let _guard = crate::test_dispatch_guard();
        let fixture = crate::test_settings::SettingsFixture::new(include_str!(
            "../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml"
        ));
        let own = fixture.settings("org.tuna.shell.dock");
        own.set_boolean("enabled", true).unwrap();
        let wants = || Prefs::read(Some(&own), None).unwrap().unmounted;
        assert!(!wants());
        own.set_boolean("show-mounts-only-mounted", false).unwrap();
        assert!(wants());
    }

    #[test]
    fn a_dock_goes_where_the_settings_say() {
        let mut d = dock(|_| {});
        assert_eq!(seen(&d), "DP-1");
        d.preferred = "DP-2".into();
        plug(&mut d, &["DP-1", "DP-2"]);
        assert_eq!(seen(&d), "DP-2");
        plug(&mut d, &["DP-1"]);
        assert_eq!(seen(&d), "DP-1");
    }

    #[test]
    fn a_fixed_one_only_leaves_for_fullscreen() {
        let mut p = Prefs {
            fixed: true,
            ..Prefs::default()
        };
        let full = Overlap {
            fullscreen: true,
            ..covered()
        };
        let now = |overlap, hovered| Now {
            overlap,
            hovered,
            ..Now::default()
        };
        assert!(wants_shown(&p, now(covered(), false)));
        assert!(!wants_shown(&p, now(full, true)));
        assert!(!edge_reveals(&p, covered()));
        (p.fixed, p.in_fullscreen) = (false, true);
        assert!(wants_shown(&p, now(full, true)) && edge_reveals(&p, full));
        // Autohide alone hides it, and nothing does without both.
        p.intellihide = false;
        assert!(!wants_shown(&p, now(Overlap::default(), false)));
        p.autohide = false;
        assert!(wants_shown(&p, now(covered(), false)));
    }

    #[test]
    fn icons_shrink_until_there_is_room() {
        let p = Prefs::default();
        let icon = |p: &Prefs, items| p.look(items, false, 1280.0).icon;
        assert_eq!((icon(&p, 5), icon(&p, 25)), (48.0, 24.0));
        assert_eq!(icon(&p, 200), 16.0);
        let fixed = Prefs {
            icon_fixed: true,
            ..p
        };
        assert_eq!(icon(&fixed, 200), 48.0);
        assert_eq!(p.most(1280.0), 1152.0);
    }

    #[test]
    fn presses_do_what_dash_to_dock_does() {
        let on = |action, windows: &[u64], focused| plan(action, windows, focused, PLAIN);
        assert_eq!(on(Action::CycleWindows, &[], None), Plan::Default);
        assert_eq!(
            on(Action::CycleWindows, &[7, 3], Some(9)),
            Plan::Activate(7)
        );
        assert_eq!(
            on(Action::CycleWindows, &[7, 3], Some(7)),
            Plan::Activate(3)
        );
        assert_eq!(on(Action::Minimize, &[7, 3], Some(9)), Plan::Activate(7));
        assert_eq!(
            on(Action::Minimize, &[7, 3], Some(3)),
            Plan::Minimize(vec![7, 3])
        );
        assert_eq!(
            on(Action::MinimizeOrOverview, &[7, 3], Some(3)),
            Plan::Overview
        );
        assert_eq!(
            on(Action::MinimizeOrOverview, &[7], Some(7)),
            Plan::Minimize(vec![7])
        );
        assert_eq!(on(Action::Quit, &[7], None), Plan::Close(vec![7]));
        assert_eq!(on(Action::Skip, &[7], Some(7)), Plan::Default);
        assert_eq!(cycle(&[7, 3, 5], Some(3), true), Some(7));
        let mut d = dock(|_| {});
        d.minimized(&[7], true);
        assert_eq!((d.focused(Some(7)), d.focused(Some(3))), (None, Some(3)));
        d.minimized(&[7, 3], false);
        assert_eq!(d.focused(Some(7)), Some(7));
    }

    const PLAIN: Press = Press {
        plain: true,
        overview: false,
        urgent: None,
    };

    #[test]
    fn actions_with_previews_show_the_windows() {
        let held = Press {
            plain: false,
            ..PLAIN
        };
        let over = Press {
            overview: true,
            ..PLAIN
        };
        let urgent = Press {
            urgent: Some(3),
            ..PLAIN
        };
        let (one, two): (&[u64], &[u64]) = (&[7], &[7, 3]);
        let raise = Plan::Activate(7);
        let minimize = Plan::Minimize(vec![7]);
        use Action as A;
        for (action, windows, focused, press, want) in [
            (A::Previews, one, None, PLAIN, &raise),
            (A::Previews, one, Some(7), PLAIN, &raise),
            (A::Previews, one, Some(7), held, &Plan::Previews),
            (A::Previews, two, None, PLAIN, &Plan::Previews),
            (A::Previews, two, Some(7), PLAIN, &Plan::Previews),
            (A::Previews, two, None, urgent, &Plan::Activate(3)),
            (A::Previews, two, Some(7), over, &raise),
            (A::MinimizeOrPreviews, one, Some(7), PLAIN, &minimize),
            (A::MinimizeOrPreviews, one, None, PLAIN, &raise),
            (A::MinimizeOrPreviews, one, Some(7), held, &Plan::Previews),
            (A::MinimizeOrPreviews, two, None, PLAIN, &Plan::Previews),
            (A::FocusOrPreviews, two, None, PLAIN, &raise),
            (A::FocusOrPreviews, two, None, held, &raise),
            (A::FocusOrPreviews, two, Some(3), PLAIN, &Plan::Previews),
            (A::FocusOrPreviews, one, Some(7), PLAIN, &raise),
            (A::FocusOrPreviews, one, Some(7), held, &Plan::Previews),
            (A::FocusMinimizeOrPreviews, two, None, PLAIN, &raise),
            (
                A::FocusMinimizeOrPreviews,
                two,
                Some(3),
                PLAIN,
                &Plan::Previews,
            ),
            (A::FocusMinimizeOrPreviews, one, Some(7), PLAIN, &minimize),
            (A::Previews, &[], None, PLAIN, &Plan::Default),
        ] {
            let plan = plan(action, windows, focused, press);
            assert_eq!(plan, *want, "{action:?} {windows:?} {focused:?} {press:?}");
        }
        let mut d = dock(|_| {});
        d.attention(3, true);
        assert_eq!((d.urgent(two), d.urgent(one)), (Some(3), None));
        d.attention(3, false);
        assert_eq!(d.urgent(two), None);
    }

    #[test]
    fn marks_count_the_windows() {
        let mut p = Prefs::default();
        assert_eq!((p.marked(3), p.marked(0)), ((Mark::Dot, 1), (Mark::Dot, 0)));
        p.marks = Some(Mark::Segment);
        assert_eq!(
            (p.marked(3), p.marked(9)),
            ((Mark::Segment, 3), (Mark::Segment, 4))
        );
        p.marks = Some(Mark::Solid);
        assert_eq!(p.marked(3), (Mark::Solid, 1));
    }
}
