//! The overview's three surfaces: search, app grid and dash. The compositor
//! draws the workspaces and window previews behind them, and takes their
//! clicks and drags.

use std::sync::Arc;

use adw::icon::symbolic;
use adw::shell;
use rune::*;

use crate::popups::Popup;
use crate::session::{App, Cmd, Cmds, DashItem, Session};

/// The search surface with the entry only, and with results under it.
pub fn search_size(results: bool) -> (f32, f32) {
    // The entry and the names under the icons.
    let text = shell::body().line_height - 19.0;
    match results {
        true => (980.0, 240.0 + 2.0 * text),
        false => (980.0, 60.0 + text),
    }
}
/// GNOME shows one row of apps.
const RESULTS: usize = 5;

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
    /// The result that Enter opens.
    selected: usize,
}

impl Search {
    pub fn new(cmds: Cmds) -> Self {
        Self {
            session: Arc::default(),
            cmds,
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

    fn clear(&mut self) {
        if !self.edit.text.is_empty() {
            self.edit = TextEdit::default();
            self.edited();
        }
    }

    fn edited(&mut self) {
        self.selected = 0;
        self.cmds
            .send(Cmd::Searching(!self.edit.text.trim().is_empty()));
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
            self.cmds.send(Cmd::OpenApp(app.id.clone()));
        }
    }

    /// Down and Tab go right, as there is one row; the ends stop. The caret stays in the entry, so
    /// a screen reader is told where this is.
    fn step(&mut self, forward: bool, tx: &mut Tx) {
        let found = self.session.search(&self.edit.text, RESULTS);
        let count = found.len();
        self.selected = match forward {
            true => (self.selected + 1).min(count.saturating_sub(1)),
            false => self.selected.saturating_sub(1),
        };
        if let Some(app) = found.get(self.selected) {
            tx.announce(app.name.as_str(), LiveRegion::Polite);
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
        Key::Up => s.step(false, tx),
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
    if found.is_empty() {
        return page.child(shell::line("No Results", shell::large(700.0)).mt(48.0));
    }
    let tiles = found.into_iter().enumerate().map(|(i, app)| {
        let id = app.id.clone();
        tile(&s.session, app, 96.0, i == s.selected)
            .on_press(move |s: &mut Search| s.cmds.send(Cmd::OpenApp(id.clone())))
    });
    page.child(row().mt(18.0).gap(30.0).hit().children(tiles))
}

pub struct Grid {
    pub session: Arc<Session>,
    pub cmds: Cmds,
}

const CELL_GAP: f32 = 12.0;

/// The other applications, by name. It scrolls; GNOME's grid has pages.
pub fn grid(g: &Grid, cx: &mut Cx<Grid>) -> El {
    shell::focus_ring(cx);
    let width = cx.window_size().0;
    let cell = shell::app_tile_size(64.0);
    let columns = (((width - 2.0 * 48.0 + CELL_GAP) / (cell + CELL_GAP)) as usize).clamp(1, 8);
    // As in GNOME, what is pinned to the dash is only there.
    let pinned = &g.session.favorites;
    let apps = g.session.apps.iter().filter(|a| !pinned.contains(&a.id));
    let cells = apps.map(|app| {
        let id = app.id.clone();
        tile(&g.session, app, 64.0, false)
            .on_press(move |g: &mut Grid| g.cmds.send(Cmd::OpenApp(id.clone())))
    });
    let inner = columns as f32 * (cell + CELL_GAP) - CELL_GAP;
    col()
        .w_full()
        .h_full()
        .items_center()
        .scroll(ScrollSpec::default())
        .py(24.0)
        .child(row().w(inner).flex_wrap().gap(CELL_GAP).children(cells))
}

/// What the shell adds to the previews that the compositor draws: each window's app, and the
/// title and close button of the one under the pointer.
pub fn previews(p: &Popup, cx: &mut Cx<Popup>) -> El {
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
        if s.hovered != Some(window.id) {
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

        let id = window.id;
        let (x, y, ..) = preview.close_button();
        let close = shell::window_close(&format!("close-{id}"), "Close window")
            .on_press(move |p: &mut Popup| p.cmds.send(Cmd::CloseWindow(id)))
            .hit();
        page = page.child(close.absolute(x as f32, y as f32));
    }
    page
}

pub struct Dash {
    pub session: Arc<Session>,
    pub cmds: Cmds,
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
    for (i, item) in items.into_iter().enumerate() {
        if line == Some(i) {
            bar = bar.child(shell::dash_separator());
        }
        let app = s.app(&item.app);
        let picture = shell::app_icon(s.icon(app), shell::DASH_ICON);
        let name = app.map_or(item.app.as_str(), |a| &a.name);
        let running = !item.windows.is_empty();
        let (id, new) = (item.app.clone(), item.app.clone());
        let icon = shell::dash_item(&format!("dash-{id}"), name, picture, running, false)
            .on_press(move |d: &mut Dash| d.cmds.send(Cmd::OpenApp(id.clone())))
            .on_middle_press(move |d: &mut Dash| d.cmds.send(Cmd::LaunchApp(new.clone())));
        bar = bar.child(icon);
    }
    let shown = s.app_grid;
    let picture = symbolic(
        "view-app-grid-symbolic",
        shell::DASH_ICON,
        shell::search_color(true),
    );
    bar.child(
        shell::dash_item("show-apps", "Show Apps", picture, false, shown)
            .checked(shown)
            .on_press(move |d: &mut Dash| d.cmds.send(Cmd::AppGrid(!shown))),
    )
}
