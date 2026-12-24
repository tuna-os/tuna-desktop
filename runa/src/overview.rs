//! The overview's search and dash, and what lies over the window previews. The compositor
//! draws the workspaces and window previews behind them, and takes their
//! clicks and drags.

use std::sync::Arc;

use adw::icon::symbolic;
use adw::shell;
use rune::*;

use crate::dash::{self, Names};
use crate::drag::{Dragging, Links, Target};
use crate::keynav::{self, At, Keys, Place, Step};
use crate::launcher::Do;
use crate::launcher_entries::accessible_name;
use crate::session::{App, Cmd, Cmds, DashItem, Session};
use crate::{grid, results};

const SEARCH_WIDTH: f32 = 980.0;

/// The search surface with the entry only.
fn entry_height() -> f32 {
    41.0 + shell::body().line_height
}

/// With one row of apps under it.
pub fn results_height() -> f32 {
    // The entry and the names under the icons.
    202.0 + 2.0 * shell::body().line_height
}

/// GNOME shows one row of apps.
const RESULTS: usize = 5;

/// How big the search surface has to be, for a screen of this height.
pub fn search_size(s: &Session) -> (f32, f32) {
    let width = SEARCH_WIDTH;
    if !s.searching {
        return (width, entry_height());
    }
    let most = s.screen.1 - shell::panel_height() - DASH_MARGIN - shell::dash_size(1, false).1;
    let all = results_height() + results::height(&s.launcher.results);
    (width, all.min(most).max(results_height()))
}

/// An app under its icon, `size` points big.
fn tile(s: &Session, app: &App, size: f32, selected: bool) -> El {
    let picture = s.icon(Some(app));
    shell::app_tile(
        &format!("app-{}", app.id),
        &app.name,
        picture,
        size,
        selected,
    )
}

pub struct Search {
    pub session: Arc<Session>,
    pub cmds: Cmds,
    pub edit: TextEdit,
    pub keys: Keys,
    /// The result that Enter opens: an app, or behind the apps what programs found.
    selected: usize,
}

impl Search {
    pub fn new(cmds: Cmds, keys: Keys) -> Self {
        Self {
            session: Arc::default(),
            cmds,
            keys,
            edit: TextEdit::default(),
            selected: 0,
        }
    }

    pub fn set(&mut self, session: Arc<Session>) {
        let reset = self.session.search_clears != session.search_clears;
        if reset || (self.session.overview && !session.overview) {
            self.clear();
        }
        self.session = session;
    }

    /// Puts the caret in the entry. For every time the overview opens.
    pub fn focus(&mut self, tx: &mut Tx) {
        tx.focus("search", false);
    }

    /// The keyboard comes back, maybe with something typed on another surface.
    pub fn enter(&mut self, at: At, tx: &mut Tx) {
        if let At::Typing(text) = at {
            self.edit = TextEdit::new(format!("{}{text}", self.edit.text));
            self.edited();
        }
        self.focus(tx);
    }

    fn clear(&mut self) {
        if !self.edit.text.is_empty() {
            self.edit = TextEdit::default();
            self.edited();
        }
    }

    fn edited(&mut self) {
        self.selected = 0;
        let text = self.edit.text.trim();
        self.cmds.send(Cmd::Searching(!text.is_empty()));
        self.cmds.send(Cmd::Launcher(Do::Find(text.to_owned())));
    }

    fn escape(&mut self) {
        if !self.edit.text.is_empty() {
            self.clear();
        } else if self.session.app_grid {
            self.cmds.send(Cmd::AppGrid(false));
        } else {
            self.cmds.send(Cmd::CloseOverview);
        }
    }

    fn open_selected(&mut self) {
        let found = self.session.search(&self.edit.text, RESULTS);
        if let Some(app) = found.get(self.selected) {
            return self.cmds.send(Cmd::OpenApp(app.id.clone()));
        }
        let behind = self.selected - found.len();
        if let Some((program, hit)) = results::listed(&self.session).nth(behind) {
            let open = Do::Result(program, hit.id.clone());
            self.cmds.send(Cmd::Launcher(open));
        }
    }

    /// Down and Tab go on, first along the apps and then down the rest; the ends stop. Without
    /// a search they leave the entry. The caret stays in it, so a screen reader is told where this is.
    fn step(&mut self, forward: bool, tx: &mut Tx) {
        if self.edit.text.trim().is_empty() {
            let place = match self.session.app_grid {
                true => Place::Grid,
                false => Place::Previews,
            };
            return self
                .keys
                .go(place, if forward { At::First } else { At::Last });
        }
        let found = self.session.search(&self.edit.text, RESULTS);
        let count = found.len() + results::listed(&self.session).count();
        self.selected = match forward {
            true => (self.selected + 1).min(count.saturating_sub(1)),
            false => self.selected.saturating_sub(1),
        };
        let behind = self.selected.checked_sub(found.len());
        let name = match behind {
            None => found.get(self.selected).map(|app| app.name.clone()),
            Some(n) => results::listed(&self.session)
                .nth(n)
                .map(|(_, hit)| hit.name.clone()),
        };
        if let Some(name) = name {
            tx.announce(name, LiveRegion::Polite);
        }
    }
}

/// Keys that go to the overview rather than the text.
fn search_key(s: &mut Search, key: &KeyEvent, tx: &mut Tx) -> bool {
    match key.key {
        Key::Escape => {
            s.escape();
            // Rune takes the caret out of a field on Escape.
            s.focus(tx);
        }
        Key::Down => s.step(true, tx),
        Key::Tab => s.step(!key.mods.shift, tx),
        Key::Up if !s.edit.text.is_empty() => s.step(false, tx),
        Key::PageUp | Key::PageDown if s.session.app_grid && !s.session.searching => {
            let on = key.key == Key::PageDown;
            s.keys.go(Place::Grid, At::Page(on));
        }
        _ => return false,
    }
    true
}

pub fn search(s: &Search, cx: &mut Cx<Search>) -> El {
    shell::focus_ring(cx);
    let typed = !s.edit.text.trim().is_empty();
    let color = shell::search_color(typed);
    let entry = shell::search_entry(typed)
        .w(370.0)
        .mt(12.0)
        .hit()
        .child(symbolic("edit-find-symbolic", 16.0, color))
        .child(
            text_input(&s.edit, shell::body())
                .key("search")
                .label("Search")
                .single_line()
                .grow(1.0)
                .color(color)
                // It waits for text out of sight.
                .caret_color(if typed { color } else { Color::TRANSPARENT })
                .placeholder("Type to search", color.alpha(0.5))
                .on_edit(|s: &mut Search| &mut s.edit)
                .on_input_change(|s: &mut Search, _| s.edited())
                .on_submit(|s: &mut Search, _| s.open_selected())
                .on_key_preview(|s: &mut Search, key, tx| search_key(s, key, tx)),
        );
    let page = col().w_full().h_full().items_center();
    if !typed {
        return page.child(entry);
    }
    let clear = el()
        .key("clear-search")
        .role("button")
        .label("Clear search")
        .mr(6.0)
        .on_press(|s: &mut Search, tx: &mut Tx| {
            s.clear();
            s.focus(tx);
        })
        .child(symbolic("edit-clear-symbolic", 16.0, color));
    let page = page.child(entry.child(clear));
    let found = s.session.search(&s.edit.text, RESULTS);
    let others = !s.session.launcher.results.is_empty();
    if found.is_empty() && !others {
        return page.child(shell::line("No Results", shell::large(700.0)).mt(48.0));
    }
    let apps = found.len();
    let tiles = found.into_iter().enumerate().map(|(i, app)| {
        let id = app.id.clone();
        let tile = tile(&s.session, app, 96.0, i == s.selected);
        grid::menu(
            tile,
            &app.id,
            |s: &Search| {
                (
                    [
                        (s.session.screen.0 - SEARCH_WIDTH) / 2.0,
                        shell::panel_height(),
                    ],
                    false,
                )
            },
            |s: &Search| &s.cmds,
        )
        .on_press(move |s: &mut Search| s.cmds.send(Cmd::OpenApp(id.clone())))
    });
    let mut page = page;
    if apps > 0 {
        page = page.child(row().mt(18.0).gap(30.0).hit().children(tiles));
    }
    if !others {
        return page;
    }
    let above = if apps > 0 {
        results_height()
    } else {
        entry_height()
    };
    let room = cx.window_size().1 - above;
    page.child(results::view(
        &s.session,
        s.selected.checked_sub(apps),
        room,
    ))
}

/// What the shell adds to the previews that the compositor draws: each window's app, and the
/// title and close button of the one under the pointer or with the keyboard.
pub struct Previews {
    pub session: Arc<Session>,
    pub cmds: Cmds,
    pub keys: Keys,
    /// The window with the keyboard.
    pub focused: Option<u64>,
}

impl Previews {
    fn windows(&self) -> impl Iterator<Item = (u64, [f32; 4])> {
        let all = self.session.previews.iter();
        all.map(|p| (p.window, [p.x, p.y, p.width, p.height].map(|v| v as f32)))
    }

    /// The keyboard comes in from another surface.
    pub fn enter(&mut self, at: At, tx: &mut Tx) {
        let window = match at {
            At::Last => self.windows().last(),
            _ => self.windows().next(),
        };
        if window.is_none() {
            return self.leave(Place::Dash);
        }
        self.focus(window.map(|w| w.0), tx);
    }

    fn focus(&mut self, window: Option<u64>, tx: &mut Tx) {
        self.focused = window;
        if let Some(window) = window {
            tx.focus_when_shown(format!("preview-{window}"), true);
        }
    }

    fn leave(&mut self, place: Place) {
        self.focused = None;
        self.keys.go(place, At::First);
    }
}

pub fn preview_key(p: &mut Previews, key: &KeyEvent, tx: &mut Tx) -> bool {
    if p.keys.typed(key) {
        p.focused = None;
        return true;
    }
    if key.key == Key::Escape {
        p.leave(Place::Search);
        return true;
    }
    let Some(way) = keynav::way(key) else {
        return false;
    };
    let (ids, rects): (Vec<_>, Vec<_>) = p.windows().unzip();
    // Its window may have been closed.
    let Some(at) = p.focused.and_then(|w| ids.iter().position(|id| *id == w)) else {
        p.enter(At::First, tx);
        return true;
    };
    match keynav::nearest(&rects, at, way) {
        Step::To(_, at) => p.focus(ids.get(at).copied(), tx),
        Step::Before => p.leave(Place::Search),
        Step::After => p.leave(Place::Dash),
        Step::Stay => {}
    }
    true
}

pub fn previews(p: &Previews, cx: &mut Cx<Previews>) -> El {
    shell::focus_ring(cx);
    let s = &*p.session;
    let width = cx.window_size().0;
    let mut page = el().w_full().h_full();
    for preview in &s.previews {
        let Some(window) = s.window(preview.window) else {
            continue;
        };
        let at = [preview.x, preview.y, preview.width, preview.height].map(|v| v as f32);
        let app = window.app.as_deref().and_then(|a| s.app(a));
        let (x, y) = shell::window_icon_at(at);
        page = page.child(shell::app_icon(s.icon(app), shell::WINDOW_ICON).absolute(x, y));
        let id = window.id;
        let named = app.map_or(window.title.as_str(), |a| match window.title.is_empty() {
            true => &a.name,
            false => &window.title,
        });
        // The pointer goes through to the compositor, which has the window.
        let target = el()
            .key(format!("preview-{id}"))
            .role("button")
            .label(named.to_owned())
            .focusable(true)
            .size(at[2], at[3])
            .radius(12.0)
            .on_press(move |p: &mut Previews| p.cmds.send(Cmd::Launcher(Do::Raise(id))));
        page = page.child(target.absolute(at[0], at[1]));
        if s.hovered != Some(id) && p.focused != Some(id) {
            continue;
        }
        // Centred under the icon, as far as the screen goes.
        let room = 2.0 * (x + shell::WINDOW_ICON / 2.0).min(width - x - shell::WINDOW_ICON / 2.0);
        let caption = row()
            .w(room)
            .justify_center()
            .child(shell::window_caption(&window.title).max_w(room - 24.0));
        let left = x + (shell::WINDOW_ICON - room) / 2.0;
        page = page.child(caption.absolute(left, y + shell::WINDOW_ICON + 6.0));

        let (x, y, ..) = preview.close_button();
        let close = shell::window_close(&format!("close-{id}"), "Close window")
            .on_press(move |p: &mut Previews| p.cmds.send(Cmd::CloseWindow(id)))
            .hit();
        page = page.child(close.absolute(x as f32, y as f32));
    }
    page
}

pub struct Dash {
    pub session: Arc<Session>,
    pub cmds: Cmds,
    pub keys: Keys,
    pub names: Names,
    pub drag: Dragging,
    /// What letting go of a dragged app here would do.
    pub over: Option<Target>,
}

impl Dash {
    pub fn new(cmds: Cmds, keys: Keys, names: Names, links: Links) -> Self {
        Self {
            session: Arc::default(),
            cmds,
            keys,
            names,
            drag: Dragging::new(links),
            over: None,
        }
    }
}

/// The margin GNOME keeps under it.
pub const DASH_MARGIN: f32 = 12.0;

/// How big the dash's surface has to be.
pub fn dash_size(s: &Session) -> (f32, f32) {
    let items = s.dash();
    shell::dash_size(items.len() + 1, first_unpinned(&items).is_some())
}

/// Where the line between pinned and other running apps goes, when there are both.
fn first_unpinned(items: &[DashItem]) -> Option<usize> {
    items.iter().position(|i| !i.favorite).filter(|at| *at > 0)
}

pub fn dash_view(d: &Dash, cx: &mut Cx<Dash>) -> El {
    shell::focus_ring(cx);
    let s = &*d.session;
    let items = s.dash();
    let line = first_unpinned(&items);
    let mut bar = shell::dash();
    let room = match d.over {
        Some(Target::Dash(slot)) => Some(slot),
        _ => None,
    };
    let count = items.len();
    // Where the middle of an item is.
    let middle = |i: usize| {
        let lines = if line.is_some_and(|at| at <= i) {
            9.0
        } else {
            0.0
        };
        10.0 + (i as f32 + 0.5) * shell::DASH_ITEM + lines
    };
    for (i, item) in items.into_iter().enumerate() {
        if room == Some(i) {
            bar = bar.child(shell::dash_room());
        }
        if line == Some(i) {
            bar = bar.child(shell::dash_separator());
        }
        let app = s.app(&item.app);
        let picture = shell::app_icon(s.icon(app), shell::DASH_ICON);
        let name = app.map_or(item.app.as_str(), |a| &a.name);
        let marks = s.marks(&item.app);
        let badge = marks.badge();
        let picture = match marks == Default::default() {
            true => picture,
            false => shell::dash_marked(
                picture,
                shell::DashMarks {
                    badge: badge.as_deref(),
                    progress: marks.bar().map(|done| done as f32),
                    urgent: marks.urgent,
                },
            ),
        };
        let spoken = accessible_name(name, badge.map_or(0, |_| marks.count));
        let running = !item.windows.is_empty();
        let (id, new) = (item.app.clone(), item.app.clone());
        let icon = shell::dash_item(&format!("dash-{id}"), &spoken, picture, running, false)
            .on_press(move |d: &mut Dash| d.cmds.send(Cmd::OpenApp(id.clone())))
            .on_middle_press(move |d: &mut Dash| d.cmds.send(Cmd::LaunchApp(new.clone())));
        bar = bar.child(dash::item(icon, &item.app, name, middle(i), d));
    }
    if room.is_some_and(|slot| slot >= count) {
        bar = bar.child(shell::dash_room());
    }
    let shown = s.app_grid;
    let picture = symbolic(
        "view-app-grid-symbolic",
        shell::DASH_ICON,
        shell::search_color(true),
    );
    let unpin = d.over == Some(Target::Unpin);
    let label = if unpin { "Unpin" } else { "Show Apps" };
    let button = shell::dash_item("show-apps", label, picture, false, shown || unpin)
        .checked(shown)
        .on_press(move |d: &mut Dash| d.cmds.send(Cmd::AppGrid(!shown)));
    bar.child(dash::named(button, label, middle(count)))
}
