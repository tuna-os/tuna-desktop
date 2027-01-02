//! The app grid: pages of apps and folders, turned by the wheel, fingers, the keyboard, the arrows
//! at the sides and the dots below.

use std::sync::Arc;
use std::time::Duration;

use adw::shell::{self, GridWay};
use rune::*;
use tuna_shell_control::app_grid::grid_top;

use crate::app_menu::{self, Anchor};
use crate::direction;
use crate::drag::{self, Dragging, Links, TURN, Target};
use crate::keynav::{self, At, Keys, Place, Step};
use crate::launcher::{Do, Item, Side, View};
use crate::logic::{DropEdge, grid_move_in_pages};
use crate::session::{Cmd, Cmds, Session};
use crate::spot::Spot;
use crate::turning::Turning;
use crate::zoom;

/// An item's size and the space between two.
pub const CELL: f32 = 113.0;
pub const GAP: f32 = 12.0;
pub const ICON: f32 = 64.0;
/// Over the first row, and under the last one for the dots.
const ABOVE: f32 = 24.0;
const DOTS: f32 = 30.0;
/// Space GNOME leaves under the grid, for the dash. Its surface has that too.
pub const BOTTOM: f32 = 127.0;
/// The arrows with the space around them.
const ARROW: f32 = 60.0;
const ARROW_ROOM: f32 = ARROW + 12.0;

/// How far a mouse has to go to turn pages: a finger's way doesn't depend on it.
pub const FINGERS_ONLY: f32 = f32::MAX;

/// How long something rests between two others until they move aside.
const ASIDE: Duration = Duration::from_millis(200);
/// Clutter's time for that, and by how much each starts later than the one before.
const MOVE_TIME: f32 = 0.25;
const MOVE_LATER: f32 = 0.01;
/// GNOME's Show Apps slide: 250 ms of Clutter's ease-out-sine. The bezier is within 0.1 px of the
/// sine over the whole way, where rune-adwaita's is 4 px behind.
const SLIDE_TIME: f32 = 0.25;
const SLIDE_EASE: Easing = Easing::cubic(0.342, 0.539, 0.645, 0.999);

/// Where the grid starts on the screen, and how high it is.
pub fn top(screen: (f32, f32)) -> f32 {
    screen.1 - BOTTOM - height(screen)
}

pub fn height((_, height): (f32, f32)) -> f32 {
    let work = height - crate::panel::panel_height();
    (work - grid_top(work as i32) as f32 - BOTTOM).max(140.0)
}

/// The room there is for items.
pub fn room(screen: (f32, f32)) -> (f32, f32) {
    let around = 2.0 * ARROW_ROOM;
    (screen.0 - around, height(screen) - ABOVE - DOTS)
}

/// How wide this many columns are.
pub fn inner(columns: usize) -> f32 {
    (columns.max(1) as f32) * (CELL + GAP) - GAP
}

/// Where an item is in a grid `width` wide, from where reading starts.
pub fn cell_at(at: usize, columns: usize, width: f32) -> (f32, f32) {
    let columns = columns.max(1);
    let left = ((width - inner(columns)) / 2.0).floor();
    let place = |n: usize| n as f32 * (CELL + GAP);
    (left + place(at % columns), ABOVE + place(at / columns))
}

pub struct Grid {
    returning: Option<String>,
    /// It is in its place, or on its way there.
    pub shown: bool,
    /// Its surface is on the screen, where it comes and goes.
    pub there: bool,
    /// Why it came or went last.
    way: GridWay,
    /// It faded out for a search, or was still fading in after one when it went.
    faint: bool,
    /// When the last search ended.
    searched: Option<f64>,
    /// How far fingers have it in, and how many seconds it takes to get there: none while they
    /// hold it.
    pub pull: Option<(f32, f32)>,
    pub session: Arc<Session>,
    pub cmds: Cmds,
    pub keys: Keys,
    pub page: usize,
    pub drag: Dragging,
    /// The page where the drag started: it is kept, as it is what gets the pointer.
    from: usize,
    turning: Turning,
    /// The pages with what is dragged in its new place, until the session has them.
    pub moved: Option<Vec<Vec<Item>>>,
}

impl Grid {
    pub fn new(cmds: Cmds, keys: Keys, links: Links) -> Self {
        Self {
            shown: false,
            there: false,
            way: GridWay::Apps,
            faint: false,
            searched: None,
            pull: None,
            session: Arc::default(),
            cmds,
            keys,
            page: 0,
            drag: Dragging::new(links),
            from: 0,
            turning: Turning::default(),
            moved: None,
            returning: None,
        }
    }

    /// Whether what was moved is in its place in the session now, so that nothing is to move.
    pub fn set(&mut self, session: Arc<Session>) -> bool {
        // Its icon was out of sight under the open folder, and lost the keyboard.
        let open = self.session.launcher.folder.as_ref();
        let closed = session.launcher.folder.is_none() && session.app_grid;
        self.returning = open.filter(|_| closed).map(|id| format!("folder-{id}"));
        // It starts over each time, as GNOME's does.
        if !session.overview {
            self.page = 0;
        }
        self.session = session;
        let placed = self.drag.held.is_none() && self.moved.is_some();
        if placed {
            self.moved = None;
        }
        self.page = self.page.min(self.pages().len().saturating_sub(1));
        placed
    }

    /// It is about to come, or to go.
    pub fn moves(&mut self, on: bool, way: GridWay, now: f64) {
        let fading = self
            .searched
            .is_some_and(|at| now - at < f64::from(shell::grid_time(way)));
        self.faint = !on && (way == GridWay::Search || !self.shown && self.faint || fading);
        self.searched = (on && way == GridWay::Search).then_some(now);
        self.there |= on;
        (self.way, self.pull) = (way, None);
    }

    /// The icon of the folder that the last state closed, for the keyboard to go back to.
    pub fn returning(&mut self) -> Option<String> {
        self.returning.take()
    }

    fn view(&self) -> &View {
        &self.session.launcher
    }

    /// The pages as they are drawn.
    pub fn pages(&self) -> &[Vec<Item>] {
        self.moved.as_deref().unwrap_or(&self.view().pages)
    }

    fn counts(&self) -> Vec<usize> {
        self.pages().iter().map(Vec::len).collect()
    }

    pub fn turn_to(&mut self, page: usize, tx: &mut Tx) {
        let page = page.min(self.pages().len().saturating_sub(1));
        if page != self.page {
            self.turning.turned(self.page, tx.clock());
            self.page = page;
            tx.animated();
        }
    }

    pub fn turn(&mut self, on: bool, tx: &mut Tx) {
        let page = match on {
            true => self.page + 1,
            false => self.page.saturating_sub(1),
        };
        self.turn_to(page, tx);
    }

    fn focus(&mut self, page: usize, at: usize, tx: &mut Tx) {
        let item = self.pages().get(page).and_then(|p| p.get(at));
        if let Some(key) = item.map(Item::key) {
            self.turn_to(page, tx);
            tx.focus_when_shown(key, true);
        }
    }

    /// The keyboard comes in from another surface.
    pub fn enter(&mut self, at: At, tx: &mut Tx) {
        let last = self
            .counts()
            .get(self.page)
            .map_or(0, |n| n.saturating_sub(1));
        let at = if at == At::Last { last } else { 0 };
        self.focus(self.page, at, tx);
    }

    fn wheel(&mut self, w: WheelEvent, tx: &mut Tx) {
        let (pages, width) = (self.pages().len(), self.session.screen.0);
        let turn = self.turning.wheel(&w, self.page, pages, width, tx.clock());
        turn.apply(&mut self.page, tx);
    }

    /// Follows a finger on the screen, which may be on something that can be `carried`. False when
    /// it doesn't turn pages.
    fn swiped(&mut self, d: &Drag, carried: bool, tx: &mut Tx) -> bool {
        if self.drag.held.is_some() || !self.turning.takes(d, carried) {
            return false;
        }
        let (pages, width) = (self.pages().len(), self.session.screen.0);
        let turn = self.turning.finger(d, self.page, pages, width, tx.clock());
        turn.apply(&mut self.page, tx);
        true
    }

    /// Has the others move aside for what is dragged.
    fn move_aside(&mut self, item: &Item, beside: &str, side: Side) -> bool {
        let moved = moved(self.pages(), self.view(), item, beside, side);
        let any = moved.is_some();
        self.moved = moved.or(self.moved.take());
        any
    }

    fn dragged(&mut self, item: &Item, d: &mut Drag, tx: &mut Tx) {
        if self.swiped(d, true, tx) {
            return;
        }
        let session = self.session.clone();
        let page = self.page;
        let pages = self.pages().to_vec();
        let held = self.drag.held.is_some();
        let was = self.drag.held.as_ref().and_then(|h| h.target.clone());
        let origin = [0.0, top(session.screen)];
        let aim = |held: &drag::Held, at| {
            let dash = drag::dash_at(&session, held, at);
            dash.or_else(|| drag::grid_at(&session, &pages, page, &held.item, at))
        };
        if d.phase == Phase::Down {
            self.from = page;
        }
        let then = self
            .drag
            .follow(&session, d, origin, || (item.clone(), None), aim);
        let target = self.drag.held.as_ref().and_then(|h| h.target.clone());
        if let Some(Target::Turn { on, now }) = target {
            let came = !matches!(was, Some(Target::Turn { .. }));
            if (now && came) || tx.drag_repeat() {
                self.turn(on, tx);
                tx.drag_repeat_after(TURN);
                return;
            }
            if came {
                tx.drag_repeat_after(TURN);
            }
        }
        if let Some(Target::Beside(id, side)) = &target {
            if target != was {
                tx.drag_repeat_after(ASIDE);
            } else if tx.drag_repeat() && self.move_aside(item, id, *side) {
                tx.animated();
                return;
            }
        }
        if d.phase == Phase::Up && held {
            tx.animated();
            self.dropped(item, was.filter(|_| !d.cancelled()));
        }
        drag::finish(then, &self.cmds, tx);
    }
}

impl Grid {
    /// Keeps the new order, or puts everything back.
    fn dropped(&mut self, item: &Item, target: Option<Target>) {
        match &target {
            Some(Target::Beside(id, side)) => {
                self.move_aside(item, id, *side);
            }
            Some(Target::Here | Target::Onto(_)) => {}
            _ => self.moved = None,
        }
        if let Some(moved) = &self.moved {
            let page = |page: &Vec<Item>| page.iter().map(Item::id).collect();
            let pages = moved.iter().map(page).collect();
            self.cmds.send(Cmd::Launcher(Do::Arrange(pages)));
        }
    }
}

/// The pages with `item` before or after another one; `None` when it is there already.
fn moved(
    pages: &[Vec<Item>],
    view: &View,
    item: &Item,
    beside: &str,
    side: Side,
) -> Option<Vec<Vec<Item>>> {
    let page = |page: &Vec<Item>| page.iter().map(Item::id).collect();
    let ids: Vec<Vec<String>> = pages.iter().map(page).collect();
    let edge = match side {
        Side::Before => DropEdge::Start,
        Side::After => DropEdge::End,
    };
    let room = view.columns * view.rows;
    let ids = grid_move_in_pages(&ids, &item.id(), beside, edge, view.columns, room)?;
    let find = |id: &String| pages.iter().flatten().find(|i| i.id() == *id).cloned();
    let page = |page: &Vec<String>| page.iter().filter_map(find).collect();
    Some(ids.iter().map(page).collect())
}

pub fn key(g: &mut Grid, key: &KeyEvent, tx: &mut Tx) -> bool {
    if g.keys.typed(key) {
        return true;
    }
    let counts = g.counts();
    match key.key {
        Key::Escape => {
            g.keys.go(Place::Search, At::First);
            g.cmds.send(Cmd::AppGrid(false));
            return true;
        }
        Key::PageUp => g.focus(g.page.saturating_sub(1), 0, tx),
        Key::PageDown => g.focus((g.page + 1).min(counts.len().saturating_sub(1)), 0, tx),
        Key::Home => g.focus(0, 0, tx),
        Key::End => {
            let page = counts.len().saturating_sub(1);
            g.focus(page, counts.last().map_or(0, |n| n.saturating_sub(1)), tx);
        }
        _ => {
            let Some(way) = keynav::way(key) else {
                return false;
            };
            let focused = tx
                .focused()
                .map(|k| k.rsplit('/').next().unwrap_or(k).to_owned());
            let items = g.pages().get(g.page);
            let at = items.and_then(|p| p.iter().position(|i| Some(i.key()) == focused));
            let Some(at) = at else {
                g.focus(g.page, 0, tx);
                return true;
            };
            let way = keynav::reading(way);
            match keynav::step((g.page, at), &counts, g.view().columns, way) {
                Step::To(page, at) => g.focus(page, at, tx),
                Step::Before => g.keys.go(Place::Search, At::First),
                Step::After => g.keys.go(Place::Dash, At::First),
                Step::Stay => {}
            }
        }
    }
    true
}

/// The icon of an app, or the first four of a folder.
pub fn picture(s: &Session, item: &Item, size: f32) -> El {
    let folder = match item {
        Item::App(id) => return shell::app_icon(s.icon(s.app(id)), size),
        Item::Folder(folder) => folder,
    };
    let cell = size / 2.0;
    // GNOME's are 40% of the folder's.
    let icon = (size * 0.4).floor();
    let icons = folder.apps.iter().take(4).enumerate().map(|(i, id)| {
        let place = |n: usize| (n as f32 * cell + (cell - icon) / 2.0).floor();
        shell::app_icon(s.icon(s.app(id)), icon).absolute(place(i % 2), place(i / 2))
    });
    el().size(size, size).a11y_hidden().children(icons)
}

/// An app or folder with its name.
/// An app that is being uninstalled is grey and can't be started.
pub fn greyed(tile: El, s: &Session, app: &str) -> El {
    match s.launcher.leaving.iter().any(|l| l == app) {
        true => tile.grayscale(1.0).opacity(0.7).disabled(true),
        false => tile,
    }
}

pub fn tile(s: &Session, item: &Item, icon: f32) -> El {
    match item {
        Item::App(id) => {
            let app = s.app(id);
            let name = app.map_or(id.as_str(), |a| &a.name);
            let tile = shell::app_tile(&item.key(), name, s.icon(app), icon, false).help(name);
            greyed(tile, s, id)
        }
        Item::Folder(folder) => {
            // As high as an app's tile, whose name has the room that big text needs.
            let size = shell::app_tile_size(icon);
            shell::folder_tile(&item.key(), &folder.name, picture(s, item, icon), icon)
                .size(size, size)
                .has_popup(HasPopup::Dialog)
                .help(&*folder.name)
        }
    }
}

/// Pages side by side, of which `page` is seen. The ones beside it are drawn too, so that turning
/// the page only moves them.
pub fn strip(
    size: (f32, f32),
    page: usize,
    turning: &Turning,
    pages: impl IntoIterator<Item = (usize, El)>,
) -> El {
    let (width, height) = size;
    let (at, ease) = turning.drawn(page);
    let pages = pages.into_iter().map(|(i, content)| {
        let shown = i == page;
        let content = content
            .key(format!("page-{i}"))
            .size(width, height)
            .absolute(i as f32 * width, 0.0);
        if shown {
            content
        } else {
            content.a11y_hidden()
        }
    });
    let all = el()
        .size(width, height)
        .offset(direction::along(-at * width), 0.0)
        .offset_motion(ease)
        .children(pages);
    el().size(width, height).clip_soft(0.0).child(all)
}

/// A dot for each page, which follow the pages. There are none when there is one page.
pub fn dots<S: 'static>(
    count: usize,
    page: usize,
    turning: &Turning,
    turn: impl Fn(&mut S, usize, &mut Tx) + Clone + 'static,
) -> El {
    if count < 2 {
        return el();
    }
    let (at, motion) = turning.drawn(page);
    row().justify_center().children((0..count).map(|i| {
        let turn = turn.clone();
        let part = 1.0 - (i as f32 - at).abs();
        let (key, label) = (format!("dot-{i}"), format!("Page {}", i + 1));
        shell::page_dot(&key, &label, i == page, part, motion)
            .on_press(move |s: &mut S, tx: &mut Tx| turn(s, i, tx))
    }))
}

pub fn grid(g: &Grid, cx: &mut Cx<Grid>) -> El {
    shell::focus_ring(cx);
    if !g.there {
        return el();
    }
    let view = g.view();
    let (width, height) = cx.window_size();
    // Below that it only passes by on its way.
    let height = height - BOTTOM;
    let held = g.drag.held.as_ref();
    let near = |i: usize| i.abs_diff(g.page) <= 1 || (held.is_some() && i == g.from);
    let shown = g.pages();
    let pages = shown.iter().enumerate().filter(|(i, _)| near(*i));
    let pages = pages.map(|(p, items)| {
        let was = view.pages.get(p).map_or(&[][..], |page| page);
        let place = |i| cell_at(i, view.columns, width);
        let mut later = 0.0;
        let cells = items.iter().enumerate().map(|(i, item)| {
            let (x, y) = place(i);
            // It moves from where it was on this page.
            let from = was.iter().position(|w| w == item).unwrap_or(i);
            let (left, top) = place(from);
            let mut motion = Anim::from(shell::tween(MOVE_TIME, shell::EASE_OUT_QUAD));
            if from != i {
                motion = motion.delay(later);
                later += shell::time(MOVE_LATER);
            }
            cell(g, item, held)
                .absolute(left, top)
                .offset(direction::along(x - left), y - top)
                .offset_motion(motion)
        });
        let mut page = el().children(cells);
        // What is dragged keeps the pointer on the page it was on, wherever it goes.
        if let Some(held) = held.filter(|h| p == g.from && !items.contains(&h.item))
            && let Some(at) = was.iter().position(|w| *w == held.item)
        {
            let (x, y) = place(at);
            let source = cell(g, &held.item, Some(held)).opacity(0.0);
            page = page.child(source.a11y_hidden().absolute(x, y));
        }
        (p, page)
    });
    let mut all = el()
        .size(width, height)
        .on_wheel(|g: &mut Grid, w, tx| {
            g.wheel(w, tx);
            true
        })
        .on_drag(|g: &mut Grid, d, tx| _ = g.swiped(d, false, tx))
        .claims_drag_axis(true)
        .drag_threshold(FINGERS_ONLY)
        .child(strip((width, height), g.page, &g.turning, pages))
        .child(
            dots(shown.len(), g.page, &g.turning, Grid::turn_to)
                .w(width)
                .absolute(0.0, height - DOTS),
        );
    let middle = (height - DOTS - ARROW) / 2.0;
    let arrow = |key, label, icon, on: bool, x: f32| {
        let arrow = shell::page_arrow(key, label, icon)
            .on_press(move |g: &mut Grid, tx: &mut Tx| g.turn(on, tx))
            .absolute(x, middle.max(0.0));
        shell::arrow_fading(arrow)
    };
    if g.page > 0 {
        let icon = "go-previous-symbolic";
        all = all.child(arrow("previous-page", "Previous Page", icon, false, 6.0));
    }
    if g.page + 1 < shown.len() {
        let icon = "go-next-symbolic";
        all = all.child(arrow(
            "next-page",
            "Next Page",
            icon,
            true,
            width - ARROW - 6.0,
        ));
    }
    // From below the screen, which the dash is in front of.
    let away = height + BOTTOM;
    let all = all.key("pages");
    let all = match g.pull {
        Some((part, seconds)) => shell::grid_pulled(all, part, shell::settling(seconds), away),
        None => {
            let all = shell::grid_moving(all, g.shown, g.way, away, g.faint);
            match g.way {
                // With nothing to move it stays where it is, and only rune-adwaita's fade shows.
                GridWay::Apps => all.offset_motion(shell::tween(SLIDE_TIME, SLIDE_EASE)),
                GridWay::Search => all,
            }
        }
    };
    let page = direction::read(el().size(width, height).child(all));
    match g.shown || g.pull.is_some() {
        true => page.hit(),
        // The pointer is for what comes in its place.
        false => page.a11y_hidden(),
    }
}

/// One item with all that can be done with it.
fn cell(g: &Grid, item: &Item, held: Option<&drag::Held>) -> El {
    let mut tile = tile(&g.session, item, ICON);
    if let Some(held) = held {
        if held.item == *item {
            tile = tile.opacity(0.3);
        }
        if held.target == Some(Target::Onto(item.clone())) {
            tile = tile.fill(shell::tint(0.1));
        }
    }
    let own = item.clone();
    let tile = tile
        .click_slop(drag::FAR)
        .on_drag(move |g: &mut Grid, d, tx| g.dragged(&own, d, tx));
    match item {
        Item::App(id) => {
            let open = Cmd::OpenApp(id.clone());
            let new = Cmd::LaunchApp(id.clone());
            menu(
                tile,
                id,
                |g: &Grid| {
                    let (on, what) = (Spot::primary(g.session.screen), zoom::What::Tile(ICON));
                    (
                        on,
                        [0.0, top(g.session.screen)],
                        app_menu::Side::Beside,
                        what,
                    )
                },
                |g| &g.cmds,
            )
            .on_press(launching(id, open, false))
            .on_middle_press(launching(id, new, true))
        }
        Item::Folder(folder) => {
            let open = Cmd::Launcher(Do::OpenFolder(folder.id.clone()));
            let away = g.session.launcher.folder.as_ref() == Some(&folder.id);
            shell::folder_icon(tile, away).on_press(move |g: &mut Grid| g.cmds.send(open.clone()))
        }
    }
}

/// Opens an app, or a `new` window of it.
fn launching(id: &str, cmd: Cmd, new: bool) -> impl Fn(&mut Grid, &mut Tx) + 'static {
    let id = id.to_owned();
    move |g, tx| {
        let origin = [0.0, top(g.session.screen)];
        let what = zoom::What::Tile(ICON);
        zoom::launch::<Grid>(
            &format!("app-{id}"),
            (Spot::primary(g.session.screen), origin),
            &g.session,
            (&id, new),
            what,
            tx,
        );
        g.cmds.send(cmd.clone());
    }
}

/// The monitor of a surface, where on it that is, and on which side of what a menu goes.
type Origin = (Spot, [f32; 2], app_menu::Side, zoom::What);

/// Opens the menu of an app on a secondary press, a long touch and the keys for it.
pub fn menu<S: 'static>(tile: El, id: &str, place: fn(&S) -> Origin, cmds: fn(&S) -> &Cmds) -> El {
    let open = {
        let id = id.to_owned();
        move |s: &mut S, p: PointerEvent, tx: &mut Tx| {
            let (on, [left, top], side, what) = place(s);
            let icon = [p.window_x - p.x + left, p.window_y - p.y + top, p.w, p.h];
            let at = Anchor {
                on,
                icon,
                what,
                side,
                keyboard: tx.focus_visible(),
            };
            cmds(s).send(Cmd::Launcher(Do::Menu(id.clone(), at)));
        }
    };
    tile.has_popup(HasPopup::Menu)
        .on_secondary_press_local(open.clone())
        .on_long_press(open)
        .long_press_pointer_kinds([PointerKind::Touch])
}
