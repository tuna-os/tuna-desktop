//! The app grid: pages of apps and folders, turned by the wheel, the keyboard, the arrows at the
//! sides and the dots below.

use std::sync::Arc;

use adw::shell;
use rune::*;
use tuna_shell_control::app_grid::grid_top;

use crate::app_menu::{self, Anchor};
use crate::drag::{self, Dragging, Links, TURN, Target};
use crate::keynav::{self, At, Keys, Place, Step};
use crate::launcher::{Do, Item, Side, View};
use crate::session::{Cmd, Cmds, Session};

/// An item's size and the space between two.
pub const CELL: f32 = 113.0;
pub const GAP: f32 = 12.0;
pub const ICON: f32 = 64.0;
/// Over the first row, and under the last one for the dots.
const ABOVE: f32 = 24.0;
const DOTS: f32 = 30.0;
/// Space GNOME leaves under the grid, for the dash.
pub const BOTTOM: f32 = 127.0;
/// The arrows with the space around them.
const ARROW: f32 = 60.0;
const ARROW_ROOM: f32 = ARROW + 12.0;

/// How far fingers go on a touchpad for a page, and how long a page stays when a wheel turns.
const SMOOTH_STEP: f32 = 30.0;
const REST: f64 = 0.15;
const PAGE_TIME: f32 = 0.3;

/// Where the grid starts on the screen, and how high it is.
pub fn top(screen: (f32, f32)) -> f32 {
    screen.1 - BOTTOM - height(screen)
}

pub fn height((_, height): (f32, f32)) -> f32 {
    let work = height - shell::panel_height();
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

/// Where an item is in a grid `width` wide.
pub fn cell_at(at: usize, columns: usize, width: f32) -> (f32, f32) {
    let columns = columns.max(1);
    let left = ((width - inner(columns)) / 2.0).floor();
    let place = |n: usize| n as f32 * (CELL + GAP);
    (left + place(at % columns), ABOVE + place(at / columns))
}

pub struct Grid {
    pub session: Arc<Session>,
    pub cmds: Cmds,
    pub keys: Keys,
    pub page: usize,
    pub drag: Dragging,
    /// The page where the drag started: it is kept, as it is what gets the pointer.
    from: usize,
    /// Since when a wheel may turn a page again, and how far fingers have gone.
    rested: f64,
    scrolled: f32,
}

impl Grid {
    pub fn new(cmds: Cmds, keys: Keys, links: Links) -> Self {
        Self {
            session: Arc::default(),
            cmds,
            keys,
            page: 0,
            drag: Dragging::new(links),
            from: 0,
            rested: 0.0,
            scrolled: 0.0,
        }
    }

    pub fn set(&mut self, session: Arc<Session>) {
        // It starts over each time, as GNOME's does.
        if !session.overview {
            self.page = 0;
        }
        self.session = session;
        self.page = self.page.min(self.view().pages.len().saturating_sub(1));
    }

    fn view(&self) -> &View {
        &self.session.launcher
    }

    fn counts(&self) -> Vec<usize> {
        self.view().pages.iter().map(Vec::len).collect()
    }

    pub fn turn_to(&mut self, page: usize, tx: &mut Tx) {
        let page = page.min(self.view().pages.len().saturating_sub(1));
        if page != self.page {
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
        let item = self.view().pages.get(page).and_then(|p| p.get(at));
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
        let by = if w.dy.abs() > w.dx.abs() { w.dy } else { w.dx };
        if w.phase == GesturePhase::Ended {
            self.scrolled = 0.0;
            return;
        }
        if w.precise {
            self.scrolled += by;
            if self.scrolled.abs() < SMOOTH_STEP {
                return tx.live_only();
            }
        }
        self.scrolled = 0.0;
        let now = tx.clock();
        if by == 0.0 || now < self.rested {
            return tx.live_only();
        }
        self.rested = now + REST;
        // The content goes up when the wheel goes down.
        self.turn(by < 0.0, tx);
    }

    fn dragged(&mut self, item: &Item, d: &mut Drag, tx: &mut Tx) {
        let session = self.session.clone();
        let page = self.page;
        let was = self.drag.held.as_ref().and_then(|h| h.target.clone());
        let origin = [0.0, top(session.screen)];
        let aim = |held: &drag::Held, at| {
            let dash = drag::dash_at(&session, held, at);
            dash.or_else(|| drag::grid_at(&session, page, &held.item, at))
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
        drag::finish(then, &self.cmds, tx);
    }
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
            let items = g.view().pages.get(g.page);
            let at = items.and_then(|p| p.iter().position(|i| Some(i.key()) == focused));
            let Some(at) = at else {
                g.focus(g.page, 0, tx);
                return true;
            };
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
pub fn tile(s: &Session, item: &Item, icon: f32) -> El {
    match item {
        Item::App(id) => {
            let app = s.app(id);
            let name = app.map_or(id.as_str(), |a| &a.name);
            shell::app_tile(&item.key(), name, s.icon(app), icon, false).help(name)
        }
        Item::Folder(folder) => {
            shell::folder_tile(&item.key(), &folder.name, picture(s, item, icon), icon)
                .has_popup(HasPopup::Dialog)
                .help(&*folder.name)
        }
    }
}

/// Pages side by side, of which `page` is seen. The ones beside it are drawn too, so that turning
/// the page only moves them.
pub fn strip(size: (f32, f32), page: usize, pages: impl IntoIterator<Item = (usize, El)>) -> El {
    let (width, height) = size;
    let ease = Curve::tween(PAGE_TIME, Easing::cubic(0.215, 0.61, 0.355, 1.0));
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
        .offset(-(page as f32) * width, 0.0)
        .offset_motion(ease)
        .children(pages);
    el().size(width, height).clip_soft(0.0).child(all)
}

/// A dot for each page. There are none when there is one page.
pub fn dots<S: 'static>(
    count: usize,
    page: usize,
    turn: impl Fn(&mut S, usize, &mut Tx) + Clone + 'static,
) -> El {
    if count < 2 {
        return el();
    }
    row().justify_center().children((0..count).map(|i| {
        let turn = turn.clone();
        shell::page_dot(&format!("dot-{i}"), &format!("Page {}", i + 1), i == page)
            .on_press(move |s: &mut S, tx: &mut Tx| turn(s, i, tx))
    }))
}

pub fn grid(g: &Grid, cx: &mut Cx<Grid>) -> El {
    shell::focus_ring(cx);
    let view = g.view();
    let (width, height) = cx.window_size();
    let held = g.drag.held.as_ref();
    let near = |i: usize| i.abs_diff(g.page) <= 1 || (held.is_some() && i == g.from);
    let pages = view.pages.iter().enumerate().filter(|(i, _)| near(*i));
    let pages = pages.map(|(p, items)| {
        let cells = items.iter().enumerate().map(|(i, item)| {
            let (x, y) = cell_at(i, view.columns, width);
            cell(g, item, held).absolute(x, y)
        });
        let mut page = el().children(cells);
        if p == g.page
            && let Some(bar) =
                held.and_then(|h| beside(items, h.target.as_ref()?, view.columns, width))
        {
            page = page.child(bar);
        }
        (p, page)
    });
    let mut all = el()
        .size(width, height)
        .on_wheel(|g: &mut Grid, w, tx| {
            g.wheel(w, tx);
            true
        })
        .child(strip((width, height), g.page, pages))
        .child(
            dots(view.pages.len(), g.page, Grid::turn_to)
                .w(width)
                .absolute(0.0, height - DOTS),
        );
    let middle = (height - DOTS - ARROW) / 2.0;
    let arrow = |key, label, icon, on: bool, x: f32| {
        shell::page_arrow(key, label, icon)
            .on_press(move |g: &mut Grid, tx: &mut Tx| g.turn(on, tx))
            .absolute(x, middle.max(0.0))
    };
    if g.page > 0 {
        let icon = "go-previous-symbolic";
        all = all.child(arrow("previous-page", "Previous Page", icon, false, 6.0));
    }
    if g.page + 1 < view.pages.len() {
        let icon = "go-next-symbolic";
        all = all.child(arrow(
            "next-page",
            "Next Page",
            icon,
            true,
            width - ARROW - 6.0,
        ));
    }
    all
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
                |g: &Grid| ([0.0, top(g.session.screen)], app_menu::Side::Beside),
                |g| &g.cmds,
            )
            .on_press(move |g: &mut Grid| g.cmds.send(open.clone()))
            .on_middle_press(move |g: &mut Grid| g.cmds.send(new.clone()))
        }
        Item::Folder(folder) => {
            let open = Cmd::Launcher(Do::OpenFolder(folder.id.clone()));
            tile.on_press(move |g: &mut Grid| g.cmds.send(open.clone()))
        }
    }
}

/// Opens the menu of an app on a secondary press, a long touch and the keys for it. `place` says
/// where the surface is on the screen, and on which side the menu goes.
pub fn menu<S: 'static>(
    tile: El,
    id: &str,
    place: fn(&S) -> ([f32; 2], app_menu::Side),
    cmds: fn(&S) -> &Cmds,
) -> El {
    let open = {
        let id = id.to_owned();
        move |s: &mut S, p: PointerEvent, tx: &mut Tx| {
            let ([left, top], side) = place(s);
            let icon = [p.window_x - p.x + left, p.window_y - p.y + top, p.w, p.h];
            let at = Anchor {
                icon,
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

/// The line where a dragged item would go.
fn beside(items: &[Item], target: &Target, columns: usize, width: f32) -> Option<El> {
    let Target::Beside(id, side) = target else {
        return None;
    };
    let at = items.iter().position(|i| i.id() == *id)?;
    let (x, y) = cell_at(at, columns, width);
    let x = match side {
        Side::Before => x - GAP / 2.0,
        Side::After => x + CELL + GAP / 2.0,
    };
    let line = el()
        .size(4.0, CELL)
        .radius(2.0)
        .fill(shell::overview_text());
    Some(line.key("drop-line").a11y_hidden().absolute(x - 2.0, y))
}
