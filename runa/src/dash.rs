//! What the dash does besides opening apps: menus, dragging, names over its items, and the
//! keyboard. How it looks is in `overview.rs`.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use adw::shell::{self, DashLook};
use rune::*;

use crate::app_menu::{Anchor, Side};
use crate::direction;
use crate::dock::{self, Do, Scroll};
use crate::drag::{self, Target};
use crate::grid;
use crate::keynav::{self, At, Place, Way};
use crate::launcher::Item;
use crate::overview::Dash;
use crate::session::{Cmd, Cmds, Session};
use crate::spot::Spot;
use crate::zoom;

/// How long the pointer rests on an item before its name shows (`DASH_ITEM_HOVER_TIMEOUT`).
const REST: Duration = Duration::from_millis(300);

/// How far fingers go on a touchpad for a step of a wheel.
const STEP: f32 = 30.0;

/// The margin GNOME keeps under it.
pub const MARGIN: f32 = 12.0;
/// What a dock keeps between it and the edge of the screen.
const DOCK_MARGIN: f32 = 8.0;

/// Where the dash and the things in it are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub look: DashLook,
    /// Its surface on its monitor: x, y, width and height.
    pub at: [f32; 4],
    /// The dash in its surface.
    pub bar: [f32; 4],
    /// How long everything in it is: it scrolls when that is longer than the dash.
    pub length: f32,
    /// The apps and places that the line is after.
    pub line: Option<usize>,
    /// Show Apps is at the start, or at the end.
    pub apps_first: bool,
    pub show_apps: bool,
    apps: usize,
}

/// `room` makes room for one more app, which is dragged over it.
pub fn layout(s: &Session, room: bool) -> Layout {
    layout_on(s, &s.dash_spot(), 0, room)
}

/// The same on one monitor, with `more` things in it than there are.
pub fn layout_on(s: &Session, on: &Spot, more: usize, room: bool) -> Layout {
    let items = s.dash();
    let pinned = items.iter().filter(|i| i.favorite).count();
    let apps = items.len();
    let places = s.dock.as_ref().map_or(0, |d| d.places.len());
    let line = Some(pinned).filter(|n| *n > 0 && *n < apps + places);
    let (width, height) = on.size;
    let show_apps = s.dock.as_ref().is_none_or(|d| d.prefs.show_apps);
    let count = apps + places + usize::from(show_apps);
    let Some(prefs) = s.dock.as_ref().map(|d| d.prefs) else {
        // As GNOME does, its icons get smaller until it fits the monitor.
        // Before the screen's size is known, there is nothing to fit.
        let most = if width > 0.0 { width } else { f32::INFINITY };
        // The room for a dragged app is as wide as an icon, not as an item.
        let long = |look: &DashLook| look.size(count + more, line.is_some()).0;
        let mut look = DashLook::default();
        // GNOME's full size is too big for HD screens and smaller ones (#4079).
        if width > 0.0 && width <= 1366.0 {
            look.icon = 32.0;
        }
        look.icon = s.dash_icon.unwrap_or(look.icon);
        for size in dock::ICON_SIZES.iter().rev().map(|&size| size as f32) {
            // The room counts even while there is none: icons that shrank only for it would take
            // the dash away from under the pointer that drags the app.
            if long(&look) + look.icon > most && size < look.icon {
                look.icon = size;
            }
        }
        let length = long(&look) + if room { look.icon } else { 0.0 };
        let (_, thick) = look.size(0, false);
        // With too many for the smallest ones, it scrolls.
        let shown = length.min(most);
        let left = ((width - shown) / 2.0).floor();
        return Layout {
            look,
            at: [left, height - MARGIN - thick, shown, thick],
            bar: [0.0, 0.0, shown, thick],
            length,
            line,
            apps_first: false,
            show_apps,
            apps,
        };
    };
    let bar = on.top();
    let vertical = matches!(prefs.edge, ScreenEdge::Left | ScreenEdge::Right);
    let edge = if vertical { height - bar } else { width };
    let look = prefs.look(count, line.is_some(), edge);
    let (length, thick) = look.size(count + more, line.is_some());
    let length = length + if room { look.icon } else { 0.0 };
    let most = prefs.most(edge);
    let (long, margin) = match prefs.extended {
        true => (edge, 0.0),
        false => (length.min(most), DOCK_MARGIN),
    };
    let start = ((edge - long) / 2.0).floor();
    let (w, h) = look.turned(long, thick + margin);
    let [x, y] = match prefs.edge {
        ScreenEdge::Top => [start, bar],
        ScreenEdge::Bottom => [start, height - h],
        ScreenEdge::Left => [0.0, bar + start],
        ScreenEdge::Right => [width - w, bar + start],
    };
    // The margin is at the edge of the screen.
    let inset = match prefs.edge {
        ScreenEdge::Top | ScreenEdge::Left => margin,
        _ => 0.0,
    };
    let (left, top) = look.turned(0.0, inset);
    let (bar_w, bar_h) = look.turned(long, thick);
    Layout {
        look,
        at: [x, y, w, h],
        bar: [left, top, bar_w, bar_h],
        length,
        line,
        apps_first: prefs.apps_first,
        show_apps,
        apps,
    }
}

impl Layout {
    /// How far into the dash the apps start.
    pub fn start(&self) -> f32 {
        let first = self.apps_first && self.show_apps;
        10.0 + if first { self.look.item() } else { 0.0 }
    }

    /// The middle of an app or place along the dash.
    fn middle(&self, at: usize) -> f32 {
        let line = if self.line.is_some_and(|l| l <= at) {
            9.0
        } else {
            0.0
        };
        self.start() + (at as f32 + 0.5) * self.look.item() + line
    }

    /// The same for Show Apps.
    fn apps_middle(&self) -> f32 {
        let half = self.look.item() / 2.0;
        match self.apps_first {
            true => 10.0 + half,
            false => self.length - 10.0 - half,
        }
    }

    /// How far along the dash, the way the user reads, a point of the monitor is.
    pub fn along(&self, [x, y]: [f32; 2]) -> f32 {
        match self.look.vertical() {
            true => y - self.at[1] - self.bar[1],
            false => direction::place(x - self.at[0] - self.bar[0], 0.0, self.bar[2]),
        }
    }

    /// Whether a point of the monitor is on the dash or between it and the edge.
    pub fn has(&self, [x, y]: [f32; 2]) -> bool {
        let [left, top, width, height] = self.at;
        let below = match self.look.edge {
            ScreenEdge::Bottom => f32::INFINITY,
            _ => top + height,
        };
        (left..left + width).contains(&x) && y >= top && y < below
    }

    /// The icon of an app on the screen.
    fn icon(&self, at: usize) -> [f32; 4] {
        let size = self.look.icon;
        let mut along = self.middle(at) - size / 2.0;
        if !self.look.vertical() {
            along = direction::place(along, size, self.bar[2]);
        }
        // The padding of the dash and of the item.
        let (x, y) = self.look.turned(along, 12.0 + 6.0);
        [
            self.at[0] + self.bar[0] + x,
            self.at[1] + self.bar[1] + y,
            size,
            size,
        ]
    }
}

/// Where the compositor lets a window go that is minimized: to its icon.
pub fn icons(s: &Session) -> Vec<(u64, [f32; 4])> {
    let (l, on) = (layout(s, false), s.dash_spot());
    let at = |i| {
        let [x, y, width, height] = l.icon(i);
        let [x, y] = on.out([x, y]);
        [x, y, width, height]
    };
    let mut icons = Vec::new();
    for (i, item) in s.dash().into_iter().enumerate() {
        icons.extend(item.windows.into_iter().map(|w| (w, at(i))));
    }
    icons.sort_by_key(|(window, _)| *window);
    icons
}

/// The name of an item.
#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub name: String,
    pub on: Spot,
    /// The middle of the item at the inner side of the dash, on that monitor.
    pub at: [f32; 2],
    pub edge: ScreenEdge,
}

type Namer = Box<dyn Fn(Option<Named>) + Send + Sync>;

/// Shows names on a surface of their own.
#[derive(Clone, Default)]
pub struct Names(Arc<OnceLock<Namer>>);

impl Names {
    pub fn connect(&self, show: impl Fn(Option<Named>) + Send + Sync + 'static) {
        let _ = self.0.set(Box::new(show));
    }

    fn show(&self, named: Option<Named>) {
        if let Some(show) = self.0.get() {
            show(named);
        }
    }
}

/// On which side of the dash menus are.
fn menu_side(edge: ScreenEdge) -> Side {
    match edge {
        ScreenEdge::Bottom => Side::Above,
        ScreenEdge::Top => Side::Below,
        ScreenEdge::Left => Side::Beside,
        ScreenEdge::Right => Side::Left,
    }
}

impl Dash {
    /// True when an app comes, which moves in once it was drawn: see [`Places::follow`].
    ///
    /// [`Places::follow`]: crate::dash_places::Places::follow
    pub fn set(&mut self, session: Arc<Session>, tx: &mut Tx) -> bool {
        self.session = session;
        let l = self.still();
        // One that scrolls has no room to move in.
        let long = if l.look.vertical() {
            l.bar[3]
        } else {
            l.bar[2]
        };
        let seen = self.shown && l.length <= long;
        let apps = self.session.dash().into_iter().map(|i| i.app).collect();
        self.places.follow(apps, seen, tx)
    }

    /// An app is dragged over it, or away.
    pub fn aim(&mut self, over: Option<Target>, tx: &mut Tx) {
        let old = self.room();
        self.over = over;
        let new = self.room();
        self.places_room.follow(old, new, tx);
    }

    /// Makes room for an app that is dragged over it.
    pub fn room(&self) -> Option<usize> {
        match self.over {
            Some(Target::Dash(slot)) => Some(slot),
            _ => None,
        }
    }

    pub fn layout(&self) -> Layout {
        let room = self.room().or_else(|| self.places_room.closing());
        layout_on(
            &self.session,
            &self.on(),
            self.places.more(),
            room.is_some(),
        )
    }

    /// Without what moves in it.
    fn still(&self) -> Layout {
        layout_on(&self.session, &self.on(), 0, false)
    }

    /// The monitor it is on.
    pub fn on(&self) -> Spot {
        let docks = self.session.dock.iter().flat_map(|d| &d.docks);
        let mut docks = docks.filter(|d| self.further.is_some() && d.on.output == self.further);
        let own = docks.next().map(|d| d.on.clone());
        own.unwrap_or_else(|| self.session.dash_spot())
    }

    /// How big the surface has to be now.
    pub fn size(&self) -> (f32, f32) {
        let [_, _, width, height] = self.layout().at;
        (width, height)
    }

    /// The keys of everything in it, in order.
    fn items(&self) -> Vec<String> {
        let l = self.layout();
        let items = self.session.dash();
        let mut keys: Vec<_> = items.iter().map(|i| format!("dash-{}", i.app)).collect();
        let places = self.session.dock.as_ref().map_or(0, |d| d.places.len());
        keys.extend((0..places).map(|i| format!("place-{i}")));
        if l.show_apps {
            let at = if l.apps_first { 0 } else { keys.len() };
            keys.insert(at, "show-apps".into());
        }
        keys
    }

    /// The keyboard comes in from another surface.
    pub fn enter(&mut self, tx: &mut Tx) {
        if let Some(first) = self.items().into_iter().next() {
            tx.focus_when_shown(first, true);
        }
    }

    /// The wheel turned over the dock, or over one of its apps.
    pub fn wheel(&mut self, app: Option<&str>, w: WheelEvent, tx: &mut Tx) -> bool {
        let wants = self.session.dock.as_ref().map(|d| d.prefs.scroll);
        let wanted = match app {
            Some(_) => Scroll::CycleWindows,
            None => Scroll::SwitchWorkspace,
        };
        if wants != Some(wanted) {
            return false;
        }
        tx.live_only();
        self.scrolled += w.dy;
        if w.precise && w.phase != GesturePhase::Ended && self.scrolled.abs() < STEP {
            return true;
        }
        let by = std::mem::take(&mut self.scrolled);
        if by != 0.0 && w.phase != GesturePhase::Ended {
            // The content goes up when the wheel goes down.
            self.cmds.send(Cmd::Dock(Do::Scroll {
                app: app.map(str::to_owned),
                down: by < 0.0,
            }));
        }
        true
    }

    /// What a press on an app does.
    pub fn press(&mut self, app: &str, middle: bool, tx: &mut Tx) {
        let mods = tx.mods();
        let l = self.layout();
        zoom::launch::<Dash>(
            &format!("dash-{app}"),
            (self.on(), [l.at[0], l.at[1]]),
            &self.session,
            (app, middle),
            zoom::What::Icon(l.look.icon),
            tx,
        );
        let app = app.to_owned();
        if self.session.dock.is_none() {
            return self.cmds.send(match middle {
                true => Cmd::LaunchApp(app),
                false => Cmd::OpenApp(app),
            });
        }
        let keyboard = tx.focus_visible();
        // Its windows may show beside it, wherever the dock is scrolled to.
        tx.read_presented(format!("dash-{app}"), move |d: &mut Self, drawn, _| {
            let l = d.layout();
            let [left, top, ..] = l.at;
            let icon = drawn.map_or(l.at, |([x, y, w, h], _)| [x + left, y + top, w, h]);
            d.cmds.send(Cmd::Dock(Do::Click {
                app,
                middle,
                shift: mods.shift,
                plain: !middle && !mods.shift && !mods.ctrl,
                at: Anchor {
                    on: d.on(),
                    icon,
                    what: zoom::What::Icon(l.look.icon),
                    side: menu_side(l.look.edge),
                    keyboard,
                },
            }));
        });
    }

    fn dragged(&mut self, app: &str, d: &mut Drag, tx: &mut Tx) {
        if d.phase == Phase::Down {
            self.names.show(None);
        }
        let session = self.session.clone();
        let [x, y, ..] = self.layout().at;
        let item = || (Item::App(app.to_owned()), None);
        let aim = |held: &drag::Held, at| drag::dash_at(&session, held, at);
        let origin = self.on().out([x, y]);
        let then = self.drag.follow(&session, d, origin, item, aim);
        drag::finish(then, &self.cmds, tx);
    }
}

/// Adds a menu, dragging and a name to an item.
pub fn item(tile: El, id: &str, name: &str, at: usize, d: &Dash) -> El {
    let app = id.to_owned();
    let mut tile = grid::greyed(tile, &d.session, id);
    if d.drag
        .held
        .as_ref()
        .is_some_and(|h| h.item == Item::App(app.clone()))
    {
        tile = tile.opacity(0.3);
    }
    let place = |d: &Dash| {
        let l = d.still();
        let what = zoom::What::Icon(l.look.icon);
        (d.on(), [l.at[0], l.at[1]], menu_side(l.look.edge), what)
    };
    let mut item = grid::menu(tile, id, place, |d| &d.cmds);
    if d.further.is_none() {
        item = item
            .click_slop(drag::FAR)
            .on_drag(move |d: &mut Dash, drag, tx| d.dragged(&app, drag, tx));
    }
    named(item, name, Some(at))
}

/// Shows the name of an item while the pointer rests on it: of Show Apps, or of what is at this
/// place in the dash.
pub fn named(item: El, name: &str, at: Option<usize>) -> El {
    let name = name.to_owned();
    item.hover_delays(REST, Duration::ZERO)
        .on_hover_change(move |d: &mut Dash, on, tx| {
            tx.live_only();
            let l = d.still();
            let middle = at.map_or_else(|| l.apps_middle(), |at| l.middle(at));
            let [x, y, width, height] = l.bar;
            let middle = match l.look.vertical() {
                true => middle,
                false => direction::place(middle, 0.0, width),
            };
            let [x, y] = [x + l.at[0], y + l.at[1]];
            let shown = on && d.drag.held.is_none() && d.session.launcher.anchor().is_none();
            let named = Named {
                name: name.clone(),
                on: d.on(),
                at: match l.look.edge {
                    ScreenEdge::Bottom => [x + middle, y],
                    ScreenEdge::Top => [x + middle, y + height],
                    ScreenEdge::Left => [x + width, y + middle],
                    ScreenEdge::Right => [x, y + middle],
                },
                edge: l.look.edge,
            };
            d.names.show(shown.then_some(named));
        })
}

/// Gives back the room of the apps that have gone.
pub fn poll(d: &mut Dash, _: f64, tx: &mut Tx) -> bool {
    let apps = d.places.done(tx);
    let room = d.places_room.done(tx);
    let done = apps || room;
    // Not while something still moves, which `instant` would end.
    let rests = !d.places.moving() && d.places_room.closing().is_none();
    if done
        && rests
        && let Some(own) = &d.own
    {
        own.resize(d.size());
        // What is in it stays where it is on the screen, so it doesn't slide in the new surface.
        tx.instant();
    }
    done
}

pub fn key(d: &mut Dash, key: &KeyEvent, tx: &mut Tx) -> bool {
    // It has no search entry around it then, and goes around by itself.
    let alone = !d.session.overview;
    if !alone && d.keys.typed(key) {
        return true;
    }
    if key.key == Key::Escape {
        match alone {
            true => d.cmds.send(Cmd::Dock(Do::Leave)),
            false => d.keys.go(Place::Search, At::First),
        }
        return true;
    }
    let Some(way) = keynav::way(key).map(keynav::reading) else {
        return false;
    };
    let keys = d.items();
    let vertical = d.layout().look.vertical();
    let focused = tx.focused().and_then(|k| k.rsplit('/').next());
    let at = keys.iter().position(|k| Some(k.as_str()) == focused);
    let at = at.unwrap_or_default();
    let to = match way {
        Way::Previous if at > 0 => at - 1,
        Way::Next if at + 1 < keys.len() => at + 1,
        Way::Left if !vertical && at > 0 => at - 1,
        Way::Right if !vertical && at + 1 < keys.len() => at + 1,
        Way::Up if vertical && at > 0 => at - 1,
        Way::Down if vertical && at + 1 < keys.len() => at + 1,
        Way::Previous if alone => keys.len() - 1,
        Way::Next if alone => 0,
        _ if alone => return true,
        // Out of the dash, and around to the entry.
        Way::Up | Way::Previous | Way::Next => {
            d.keys.go(Place::Search, At::First);
            return true;
        }
        _ => return true,
    };
    tx.focus(keys[to].clone(), true);
    true
}

/// How wide the surface of a name is; the name is in its middle.
const NAME_WIDTH: f32 = 400.0;

/// Where a name goes on its monitor: x, y, width and height.
pub fn name_rect(named: &Named) -> [f32; 4] {
    const AWAY: f32 = 6.0;
    let ([x, y], height) = (named.at, shell::DASH_LABEL);
    let (centered, level) = ((x - NAME_WIDTH / 2.0).floor(), (y - height / 2.0).floor());
    let [x, y] = match named.edge {
        ScreenEdge::Bottom => [centered, y - height - AWAY],
        ScreenEdge::Top => [centered, y + AWAY],
        ScreenEdge::Left => [x + AWAY, level],
        ScreenEdge::Right => [x - AWAY - NAME_WIDTH, level],
    };
    [x, y, NAME_WIDTH, height]
}

/// The name of an item.
pub fn name(named: &Named) -> El {
    // The item has the same name for screen readers.
    let label = shell::dash_label(&named.name).max_w(NAME_WIDTH);
    let line = row().w_full().h_full().a11y_hidden();
    let line = match named.edge {
        ScreenEdge::Left => line,
        ScreenEdge::Right => line.justify_end(),
        ScreenEdge::Top | ScreenEdge::Bottom => line.justify_center(),
    };
    line.child(label)
}

/// The edge of the screen that brings a hidden dock back.
pub struct Strip {
    pub cmds: Cmds,
    /// The connector of its monitor.
    pub output: Option<String>,
}

pub fn strip(_: &Strip, _: &mut Cx<Strip>) -> El {
    el().w_full()
        .h_full()
        .a11y_hidden()
        .on_hover_change(|s: &mut Strip, on, _| {
            let there = Do::AtEdge(s.output.clone(), on);
            s.cmds.send(Cmd::Dock(there));
        })
}

/// Where it is on its monitor: as long as the dock.
pub fn strip_rect(l: &Layout) -> [f32; 4] {
    let [x, y, width, height] = l.at;
    match l.look.edge {
        ScreenEdge::Top => [x, y, width, 1.0],
        ScreenEdge::Bottom => [x, y + height - 1.0, width, 1.0],
        ScreenEdge::Left => [x, y, 1.0, height],
        ScreenEdge::Right => [x + width - 1.0, y, 1.0, height],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dock::{Prefs, View};

    fn dock(edge: ScreenEdge, change: impl FnOnce(&mut Prefs)) -> Session {
        let mut s = crate::tests::session();
        let mut prefs = Prefs {
            edge,
            ..Prefs::default()
        };
        change(&mut prefs);
        s.dock = Some(View::alone(prefs, Spot::primary(s.screen)));
        s
    }

    #[test]
    fn a_dock_is_at_its_edge() {
        let at = |edge| layout(&dock(edge, |_| {}), false);
        // Two apps, a line and Show Apps.
        let l = at(ScreenEdge::Bottom);
        assert_eq!(l.at, [529.0, 708.0, 221.0, 92.0]);
        assert_eq!(l.bar, [0.0, 0.0, 221.0, 84.0]);
        let l = at(ScreenEdge::Left);
        let bar = crate::panel::panel_height();
        let top = bar + ((800.0 - bar - 221.0) / 2.0).floor();
        assert_eq!(l.at, [0.0, top, 92.0, 221.0]);
        assert_eq!(l.bar, [8.0, 0.0, 84.0, 221.0]);
        assert_eq!(strip_rect(&l), [0.0, top, 1.0, 221.0]);
        assert_eq!(at(ScreenEdge::Right).at[0], 1280.0 - 92.0);
        assert_eq!(at(ScreenEdge::Top).at[1], bar);
        let l = layout(&dock(ScreenEdge::Bottom, |p| p.extended = true), false);
        assert_eq!(l.at, [0.0, 800.0 - 84.0, 1280.0, 84.0]);
    }

    #[test]
    fn a_dock_goes_by_the_monitor_it_is_on() {
        let there = Spot {
            output: Some("DP-2".into()),
            at: [1280.0, 0.0],
            size: (1600.0, 900.0),
            bare: true,
            ..Spot::default()
        };
        let on = |edge| {
            let mut s = dock(edge, |_| {});
            s.dock.as_mut().unwrap().docks[0].on = there.clone();
            s
        };
        let s = on(ScreenEdge::Left);
        // Only the primary monitor has a top bar.
        let l = layout(&s, false);
        assert_eq!(
            l.at,
            [0.0, ((900.0_f32 - 221.0) / 2.0).floor(), 92.0, 221.0]
        );
        assert_eq!(layout(&on(ScreenEdge::Top), false).at[1], 0.0);
        // The compositor hears of icons by the primary one.
        let (window, icon) = icons(&s)[0];
        let i = s.dash().iter().position(|i| i.windows.contains(&window));
        assert_eq!(icon[0], 1280.0 + l.icon(i.unwrap())[0]);
        assert_eq!(there.here([1279.0, 5.0]), None);
        assert_eq!(there.here(there.out([3.0, 4.0])), Some([3.0, 4.0]));
    }

    #[test]
    fn things_are_where_they_are_drawn() {
        let first = |p: &mut Prefs| p.apps_first = true;
        let l = layout(&dock(ScreenEdge::Left, first), false);
        assert_eq!((l.apps_middle(), l.middle(0)), (42.0, 106.0));
        assert_eq!(l.icon(0)[0], 8.0 + 18.0);
        let l = layout(&dock(ScreenEdge::Left, |p| p.show_apps = false), false);
        assert_eq!((l.start(), l.at[3]), (10.0, 157.0));
        assert!(l.has([5.0, l.at[1] + 4.0]) && !l.has([100.0, l.at[1] + 4.0]));
    }

    #[test]
    fn the_built_in_dash_has_smaller_icons_on_monitors_up_to_1366_wide() {
        let mut s = crate::tests::session();
        s.dash_icon = None;
        for (width, icon) in [(1280.0, 32.0), (1366.0, 32.0), (1367.0, 64.0)] {
            s.screen = (width, 768.0);
            assert_eq!(layout(&s, false).look.icon, icon, "{width}");
        }
        // A dock keeps the size its settings ask for.
        let prefs = dock::Prefs::default();
        let asked = prefs.icon as f32;
        s.screen = (1366.0, 768.0);
        s.dock = Some(dock::View {
            prefs,
            places: Default::default(),
            docks: Vec::new(),
            keys: false,
            left: 0,
        });
        assert_eq!(layout(&s, false).look.icon, asked);
    }

    #[test]
    fn the_built_in_dash_shrinks_from_32_to_fit_26_pinned_apps() {
        let mut s = crate::tests::session();
        s.dash_icon = None;
        s.screen = (1280.0, 800.0);
        // As runa/docks has it: 26 pinned apps and nothing running, and Show Apps.
        let ids: Vec<String> = (0..26).map(|n| format!("app{n}")).collect();
        s.apps =
            crate::session::Same::new(ids.iter().map(|id| crate::tests::app(id, id)).collect());
        s.favorites = ids;
        s.windows.clear();
        assert_eq!(s.dash().len(), 26);
        // 27 items at 32 pixels would be 27 * (32 + 16) + 20 = 1316 long, more than the 1280.
        let l = layout(&s, false);
        assert_eq!(l.look.icon, 24.0);
        assert_eq!((l.length, l.at[0], l.at[2]), (1100.0, 90.0, 1100.0));
        // The 60 pixels at each end stay bare, and it reaches past x=200 (runa/docks).
        assert!(l.at[0] >= 60.0 && l.at[0] + l.at[2] <= 1220.0 && l.at[0] < 200.0);
        assert_eq!(l.length, l.at[2], "it does not scroll");
    }

    #[test]
    fn the_built_in_dash_shrinks_to_fit_its_monitor() {
        let mut s = crate::tests::session();
        s.screen = (1366.0, 768.0);
        // Two apps, a line and Show Apps, and `more` others.
        let at = |more, room| layout_on(&s, &Spot::primary(s.screen), more, room);
        assert_eq!(at(0, false).look.icon, 64.0);
        // Fifteen items are the most that fit at full size with room for a dragged app.
        assert_eq!(at(12, false).look.icon, 64.0);
        for (more, icon) in [(13, 48.0), (20, 32.0)] {
            for room in [false, true] {
                let l = at(more, room);
                assert_eq!(l.look.icon, icon, "{more} more");
                assert!(l.at[0] >= 0.0 && l.at[0] + l.at[2] <= 1366.0, "{:?}", l.at);
                assert_eq!(l.length, l.at[2], "it does not scroll");
            }
        }
        // Too many even for the smallest: it is as wide as the monitor, and scrolls.
        let l = at(100, false);
        assert_eq!(
            (l.look.icon, l.at[0], l.at[2], l.bar[2]),
            (16.0, 0.0, 1366.0, 1366.0)
        );
        assert!(l.length > 1366.0);
        // Before the screen's size is known, nothing says it is too long.
        s.screen = (0.0, 0.0);
        let l = layout(&s, false);
        assert_eq!((l.look.icon, l.at[2]), (64.0, l.length));
    }
}
