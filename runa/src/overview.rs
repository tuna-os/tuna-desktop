//! The overview's search and dash, and what lies over the window previews. The compositor
//! draws the workspaces and window previews behind them, and takes their
//! clicks and drags.

use std::sync::Arc;

use adw::icon::symbolic;
use adw::shell::{self, DashLook, Mark};
use rune::*;
use tuna_shell_control::features::overview_preview_glide::PreviewGlide;
use tuna_shell_control::{preview_hover_growth_of_grown, preview_hover_travel};

use crate::app_menu::Side;
use crate::dash::{self, Names};
use crate::dash_places::{Places, Room};
use crate::direction;
use crate::dock::{self, Scroll};
use crate::drag::{Dragging, Links, Target};
use crate::keynav::{self, At, Keys, Place, Step};
use crate::launcher::Do;
use crate::launcher_entries::accessible_name;
use crate::search_extras;
use crate::session::{App, Cmd, Cmds, Session, Window};
use crate::spot::Spot;
use crate::words::{tr, tr_or};
use crate::{grid, results, zoom};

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
    // The dash at full size: a shrunk one is lower and leaves this room too.
    let (_, dash) = DashLook::default().size(0, false);
    let most = s.screen.1 - crate::panel::panel_height() - dash - dash::MARGIN;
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
    /// There is text to look for.
    looks: bool,
    /// False before it comes in when the session starts.
    pub here: bool,
}

impl Search {
    pub fn new(cmds: Cmds, keys: Keys) -> Self {
        Self {
            session: Arc::default(),
            cmds,
            keys,
            edit: TextEdit::default(),
            selected: 0,
            looks: false,
            here: true,
        }
    }

    /// Whether what was found goes away with it.
    pub fn set(&mut self, session: Arc<Session>) -> bool {
        let reset = self.session.search_clears != session.search_clears;
        let closed = self.session.overview && !session.overview;
        self.session = session;
        if !(reset || closed) || self.edit.text.is_empty() {
            return false;
        }
        self.edit = TextEdit::default();
        self.changed()
    }

    /// Puts the caret in the entry. For every time the overview opens.
    pub fn focus(&mut self, tx: &mut Tx) {
        tx.focus("search", false);
    }

    /// The keyboard comes back, maybe with something typed on another surface.
    pub fn enter(&mut self, at: At, tx: &mut Tx) {
        if let At::Typing(text) = at {
            self.edit = TextEdit::new(format!("{}{text}", self.edit.text));
            self.edited(tx);
        }
        self.focus(tx);
    }

    fn clear(&mut self, tx: &mut Tx) {
        if !self.edit.text.is_empty() {
            self.edit = TextEdit::default();
            self.edited(tx);
        }
    }

    /// What was found fades in and out: that doesn't wait for the next key.
    fn edited(&mut self, tx: &mut Tx) {
        if self.changed() {
            tx.animated();
        }
    }

    /// Whether a search has begun or ended with it.
    fn changed(&mut self) -> bool {
        self.selected = 0;
        let text = self.edit.text.trim();
        let looks = !text.is_empty();
        self.cmds.send(Cmd::Searching(looks));
        self.cmds.send(Cmd::Launcher(Do::Find(text.to_owned())));
        std::mem::replace(&mut self.looks, looks) != looks
    }

    fn escape(&mut self, tx: &mut Tx) {
        if !self.edit.text.is_empty() {
            self.clear(tx);
        } else if self.session.app_grid {
            self.cmds.send(Cmd::AppGrid(false));
        } else {
            self.cmds.send(Cmd::CloseOverview);
        }
    }

    /// Where its surface is on the screen.
    fn origin(s: &Session) -> [f32; 2] {
        let left = (s.screen.0 - SEARCH_WIDTH) / 2.0;
        [left, crate::panel::panel_height()]
    }

    fn open(&self, id: &str, tx: &mut Tx) {
        let (key, origin) = (format!("app-{id}"), Self::origin(&self.session));
        let what = zoom::What::Tile(96.0);
        let from = (Spot::primary(self.session.screen), origin);
        zoom::launch::<Search>(&key, from, &self.session, (id, false), what, tx);
        self.cmds.send(Cmd::OpenApp(id.to_owned()));
    }

    fn open_selected(&mut self, tx: &mut Tx) {
        let found = self.session.search(&self.edit.text, RESULTS);
        if let Some(app) = found.get(self.selected) {
            let id = app.id.clone();
            return self.open(&id, tx);
        }
        let after_apps = self.selected - found.len();
        let extras = search_extras::found(&self.session, &self.edit.text);
        if let Some(extra) = extras.get(after_apps) {
            extra
                .cmds(&self.session)
                .into_iter()
                .for_each(|cmd| self.cmds.send(cmd));
            return;
        }
        let behind = after_apps - extras.len();
        if let Some((program, hit)) = results::listed(&self.session).nth(behind) {
            let open = Do::Result(program.clone(), hit.id.clone());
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
        let extras = search_extras::found(&self.session, &self.edit.text);
        let count = found.len() + extras.len() + results::listed(&self.session).count();
        self.selected = match forward {
            true => (self.selected + 1).min(count.saturating_sub(1)),
            false => self.selected.saturating_sub(1),
        };
        let after_apps = self.selected.checked_sub(found.len());
        let behind = after_apps.and_then(|n| n.checked_sub(extras.len()));
        let name = match (after_apps, behind) {
            (None, _) => found.get(self.selected).map(|app| app.name.clone()),
            (Some(n), None) => extras.get(n).map(|e| e.title(&self.session)),
            (_, Some(n)) => results::listed(&self.session)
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
            s.escape(tx);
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
    let hint = match shell::glass().overview {
        Some(_) => color,
        None => color.alpha(0.5),
    };
    // As high as GNOME 51's, not `shell::search_entry`'s 40. What is under it stays where it was.
    let text = shell::body().line_height + 14.0;
    let high = text.max(37.0);
    let entry = shell::search_entry(typed)
        .w(370.0)
        .h(high)
        .radius(high / 2.0)
        .mt(12.0)
        .mb(text.max(40.0) - high)
        .hit()
        .child(symbolic("edit-find-symbolic", 16.0, color))
        .child(
            text_input(&s.edit, shell::body())
                .key("search")
                .label(tr("Search"))
                .single_line()
                .grow(1.0)
                .color(color)
                // It waits for text out of sight.
                .caret_color(if typed { color } else { Color::TRANSPARENT })
                .placeholder(tr("Type to search"), hint)
                .on_edit(|s: &mut Search| &mut s.edit)
                .on_input_change(|s: &mut Search, tx| s.edited(tx))
                .on_submit(|s: &mut Search, tx: &mut Tx| s.open_selected(tx))
                .on_key_preview(|s: &mut Search, key, tx| search_key(s, key, tx)),
        );
    // GNOME's falls from above the screen.
    let entry = shell::starting(
        entry,
        s.here,
        -entry_height() - crate::panel::panel_height(),
        false,
    );
    let page = direction::read(col().w_full().h_full().items_center());
    let clear = el()
        .key("clear-search")
        .role("button")
        .label("Clear search")
        .mr(6.0)
        .on_press(|s: &mut Search, tx: &mut Tx| {
            s.clear(tx);
            s.focus(tx);
        })
        .child(symbolic("edit-clear-symbolic", 16.0, color));
    let height = cx.window_size().1;
    let found = typed.then(|| shell::results_fading(found(s, height)));
    page.child(entry.children(typed.then_some(clear)))
        .children(found)
}

/// The best apps, and what programs found, on a surface this high.
fn found(s: &Search, height: f32) -> El {
    let page = col().key("found").w_full().items_center();
    let found = s.session.search(&s.edit.text, RESULTS);
    let others = !s.session.launcher.results.is_empty();
    let extras = search_extras::found(&s.session, &s.edit.text);
    if found.is_empty() && extras.is_empty() && !others {
        return page
            .child(shell::line(tr_or("No results", "No Results"), shell::large(700.0)).mt(48.0));
    }
    let apps = found.len();
    let tiles = found.into_iter().enumerate().map(|(i, app)| {
        let id = app.id.clone();
        let tile = tile(&s.session, app, 96.0, i == s.selected);
        grid::menu(
            tile,
            &app.id,
            |s: &Search| {
                let (on, what) = (Spot::primary(s.session.screen), zoom::What::Tile(96.0));
                (on, Search::origin(&s.session), Side::Beside, what)
            },
            |s: &Search| &s.cmds,
        )
        .on_press(move |s: &mut Search, tx: &mut Tx| s.open(&id, tx))
    });
    let extra_tiles = extras.iter().enumerate().map(|(i, extra)| {
        let extra = *extra;
        let selected = s.selected == apps + i;
        let title = extra.title(&s.session);
        let picture = extra.picture(&s.session);
        shell::app_tile(&extra.key(), &title, picture.as_ref(), 96.0, selected).on_press(
            move |s: &mut Search, _: &mut Tx| {
                let cmds = extra.cmds(&s.session);
                cmds.into_iter().for_each(|cmd| s.cmds.send(cmd));
            },
        )
    });
    let mut page = page;
    let tiles_shown = apps + extras.len();
    if tiles_shown > 0 {
        page = page.child(
            row()
                .mt(18.0)
                .gap(30.0)
                .hit()
                .children(tiles.chain(extra_tiles)),
        );
    }
    if !others {
        return page;
    }
    let above = if apps > 0 {
        results_height()
    } else {
        entry_height()
    };
    page.child(results::view(
        &s.session,
        s.selected.checked_sub(tiles_shown),
        height - above,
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
        tx.animated();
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

/// Whether there is something to draw over the previews.
pub fn drawn_over_previews(s: &Session) -> bool {
    // The one that is held isn't among them, and may be the only window.
    s.overview && !s.locked && !s.searching && (!s.previews.is_empty() || s.glide.is_some())
}

/// The app icon of a preview that is off its slot. GNOME's is a child of the preview, so it keeps
/// its place on the bottom edge and takes its scale. It is where the compositor says at once.
fn gliding_icon(s: &Session, window: &Window, glide: &PreviewGlide) -> El {
    let app = window.app.as_deref().and_then(|a| s.app(a));
    let [x, y, w, h, scale] =
        [glide.x, glide.y, glide.width, glide.height, glide.scale].map(|v| v as f32);
    let size = shell::WINDOW_ICON * scale;
    // As `shell::window_icon_at` puts it on a preview at rest.
    let (x, y) = (x + (w - size) / 2.0, y + h - size * 0.7);
    let icon = shell::app_icon(s.icon(app), size).key(format!("icon-{}", window.id));
    icon.absolute(x, y)
        .frame_motion(Anim::INSTANT)
        .offset_motion(Curve::Instant)
        .opacity_motion(Curve::Instant)
        .opacity(icon_opacity(s, window.id))
}

fn icon_opacity(s: &Session, window: u64) -> f32 {
    let faded = s.faded.iter().find(|(id, _)| *id == window);
    faded.map_or(1.0, |(_, alpha)| f32::from(*alpha) / 255.0)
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
        let [x, y, w, h] = [preview.x, preview.y, preview.width, preview.height];
        let id = window.id;
        let grown = s.hovered == Some(id);
        let on = grown || p.focused == Some(id);
        // The compositor says where it is once it has grown. What is on it is placed where it
        // rests, and goes with it.
        let (gx, gy) = match grown {
            true => preview_hover_growth_of_grown(w, h),
            false => (0, 0),
        };
        let rest = [x + gx, y + gy, w - 2 * gx, h - 2 * gy];
        let (across, down) = preview_hover_travel(rest[2], rest[3], 1.0);
        let (across, down) = (across as f32, down as f32);
        let at = [x, y, w, h].map(|v| v as f32);
        let rest = rest.map(|v| v as f32);
        let app = window.app.as_deref().and_then(|a| s.app(a));
        let (x, y) = shell::window_icon_at(rest);
        let icon = match s.glide.filter(|g| g.window == id) {
            Some(glide) => gliding_icon(s, window, &glide),
            None => {
                let icon = shell::app_icon(s.icon(app), shell::WINDOW_ICON);
                let icon = icon.key(format!("icon-{id}")).absolute(x, y);
                shell::preview_growing(icon, [0.0, down], grown)
                    .opacity_motion(Curve::Instant)
                    .opacity(icon_opacity(s, id))
            }
        };
        page = page.child(icon);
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
            .frame_motion(Anim::INSTANT)
            .on_press(move |p: &mut Previews| p.cmds.send(Cmd::Launcher(Do::Raise(id))));
        page = page.child(target.absolute(at[0], at[1]));
        // Centred under the icon, as far as the screen goes.
        let room = 2.0 * (x + shell::WINDOW_ICON / 2.0).min(width - x - shell::WINDOW_ICON / 2.0);
        let caption = row()
            .key(format!("caption-{id}"))
            .w(room)
            .justify_center()
            .child(shell::window_caption(&window.title).max_w(room - 24.0));
        let left = x + (shell::WINDOW_ICON - room) / 2.0;
        let caption = caption.absolute(left, y + shell::WINDOW_ICON + 6.0);
        page = page.child(shell::preview_overlay(caption, [0.0, down], grown, on));

        let half = shell::WINDOW_CLOSE / 2.0;
        let mut close = shell::window_close(&format!("close-{id}"), "Close window");
        if on {
            let press = move |p: &mut Previews| p.cmds.send(Cmd::CloseWindow(id));
            close = close.on_press(press).hit();
        } else {
            close = close.focusable(false);
        }
        let close = close.absolute(rest[0] + rest[2] - half, rest[1] - half);
        page = page.child(shell::preview_overlay(close, [across, -down], grown, on));
    }
    // A held preview has only its icon, over the others' as its drag actor is in GNOME.
    let listed = |id| s.previews.iter().any(|p| p.window == id);
    if let Some(glide) = s.glide.filter(|g| !listed(g.window))
        && let Some(window) = s.window(glide.window)
    {
        page = page.child(gliding_icon(s, window, &glide));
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
    /// A dock comes and goes with a fade, except with the overview.
    pub shown: bool,
    pub fades: bool,
    /// How far fingers have gone on a touchpad.
    pub scrolled: f32,
    /// False before it comes in when the session starts.
    pub here: bool,
    pub places: Places,
    /// The room for a dragged app.
    pub places_room: Room,
    /// Its surface.
    pub own: Option<OverlayHandle<Dash>>,
    /// The connector of the monitor it is a further dock on. That one has everything but the
    /// keyboard and dragging.
    pub further: Option<String>,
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
            shown: true,
            fades: false,
            scrolled: 0.0,
            here: true,
            places: Places::default(),
            places_room: Room::default(),
            own: None,
            further: None,
        }
    }
}

/// The room before what is at `at`, which is as wide as an icon when an app is dragged there. It is
/// always in the dash, so that it has a width to grow from.
fn dash_room(
    d: &Dash,
    look: DashLook,
    at: usize,
    open: Option<usize>,
    closing: Option<usize>,
) -> El {
    let here = open == Some(at);
    let long = if here { look.icon } else { 0.0 };
    let motion = match d.places_room.jumps(at) {
        true => Curve::Instant,
        false => shell::tween(shell::DASH_ITEM_MOVES, shell::EASE_OUT_QUAD),
    };
    let room = match look.vertical() {
        true => col().w(look.item()).animated_height(long, motion),
        false => row().h(look.item()).animated_width(long, motion),
    };
    let room = room
        .key(format!("room-{at}"))
        .items_center()
        .justify_center()
        // The mark in it is as wide as an item: it is seen no wider than the room is now.
        .clip_rounded(0.0)
        .frame_motion(Anim::INSTANT);
    match here || closing == Some(at) {
        true => room.child(shell::dash_room(look)),
        false => room,
    }
}

/// How big the dash's surface has to be.
#[cfg(test)]
pub fn dash_size(s: &Session) -> (f32, f32) {
    let [_, _, width, height] = dash::layout(s, false).at;
    (width, height)
}

pub fn dash_view(d: &Dash, cx: &mut Cx<Dash>) -> El {
    shell::focus_ring(cx);
    if !d.shown {
        return el();
    }
    let s = &*d.session;
    let l = d.layout();
    let look = l.look;
    let (open, closing) = (d.room(), d.places_room.closing());
    let dock = s.dock.as_ref();
    let places = dock.map_or(&[][..], |d| &d.places);
    let items = s.dash();
    let count = items.len();
    let mut all = Vec::new();
    let going = |at: usize| {
        d.places.going(at).map(|app| {
            let picture = shell::app_icon(s.icon(s.app(app)), look.icon);
            let picture = shell::dash_place_icon(picture, look, false);
            let item = shell::dash_item(
                look,
                &format!("dash-{app}"),
                "",
                picture,
                (Mark::Dot, 0),
                false,
            );
            shell::dash_place(item.a11y_hidden(), look, false).key(format!("place-of-{app}"))
        })
    };
    for (i, item) in items.into_iter().enumerate() {
        all.extend(going(i));
        all.push(dash_room(
            d,
            look,
            i,
            open.map(|slot| slot.min(count)),
            closing,
        ));
        if l.line == Some(i) {
            all.push(shell::dash_separator(look));
        }
        let app = s.app(&item.app);
        let picture = shell::app_icon(s.icon(app), look.icon);
        let name = app.map_or(item.app.as_str(), |a| &a.name);
        let said = s.marks(&item.app);
        let badge = said.badge();
        let picture = match said == Default::default() {
            true => picture,
            false => shell::dash_marked(
                picture,
                look.icon,
                shell::DashMarks {
                    badge: badge.as_deref(),
                    progress: said.bar().map(|done| done as f32),
                    urgent: said.urgent,
                },
            ),
        };
        let there = d.places.there(&item.app);
        let picture = shell::dash_place_icon(picture, look, there);
        let spoken = accessible_name(name, badge.map_or(0, |_| said.count));
        let windows = item.windows.len();
        let marks = dock.map_or((Mark::Dot, windows.min(1)), |d| d.prefs.marked(windows));
        let (id, new, over) = (item.app.clone(), item.app.clone(), item.app.clone());
        let mut icon =
            shell::dash_item(look, &format!("dash-{id}"), &spoken, picture, marks, false)
                .on_press(move |d: &mut Dash, tx: &mut Tx| d.press(&id, false, tx))
                .on_middle_press(move |d: &mut Dash, tx: &mut Tx| d.press(&new, true, tx));
        if dock.is_some_and(|d| d.prefs.scroll == Scroll::CycleWindows) {
            icon = icon.on_wheel(move |d: &mut Dash, w, tx| d.wheel(Some(&over), w, tx));
        }
        let icon = dash::item(icon, &item.app, name, i, d);
        all.push(shell::dash_place(icon, look, there).key(format!("place-of-{}", item.app)));
    }
    all.extend(going(count));
    all.push(dash_room(
        d,
        look,
        count,
        open.map(|slot| slot.min(count)),
        closing,
    ));
    for (i, place) in places.iter().enumerate() {
        if l.line == Some(count + i) {
            all.push(shell::dash_separator(look));
        }
        let picture = shell::app_icon(place.icon.as_ref().or(s.no_icon.as_ref()), look.icon);
        let open = place.open.clone();
        let key = format!("place-{i}");
        let item = shell::dash_item(look, &key, &place.name, picture, (Mark::Dot, 0), false)
            .on_press(move |d: &mut Dash| d.cmds.send(Cmd::Dock(open.clone())));
        all.push(dash::named(item, &place.name, Some(count + i)));
    }
    if l.show_apps {
        let shown = s.app_grid;
        let color = shell::dash_text();
        let picture = symbolic("view-app-grid-symbolic", look.icon, color);
        let unpin = d.over == Some(Target::Unpin);
        let label = &if unpin { tr("Unpin") } else { tr("Show Apps") };
        let on = shown || unpin;
        let button = shell::dash_item(look, "show-apps", label, picture, (Mark::Dot, 0), on)
            .checked(shown)
            .on_press(move |d: &mut Dash| d.cmds.send(Cmd::AppGrid(!shown)));
        let at = if l.apps_first { 0 } else { all.len() };
        all.insert(at, dash::named(button, label, None));
    }
    let [x, y, width, height] = l.bar;
    // Beside the room, the others move with it and no later.
    let roomy = open.is_some() || closing.is_some();
    if roomy {
        all = all
            .into_iter()
            .map(|e| e.frame_motion(Anim::INSTANT))
            .collect();
    }
    let mut bar = shell::dash(look);
    if s.bare.dock {
        bar = bar.fill(Color::BLACK.alpha(0.0));
    }
    let bar = direction::read(bar.children(all));
    let mut bar = shell::dash_dimmed(bar, s.dragging);
    let long = if look.vertical() { height } else { width };
    if l.length > long {
        let sized = match look.vertical() {
            true => bar.h(height),
            false => bar.w(width),
        };
        bar = shell::scrolling_dash(sized, look);
    } else {
        // While apps come and go, or one is dragged over it, it is as long as what is in it, in
        // the middle of its surface.
        let own = (d.places.moving() || roomy) && dock.is_none_or(|d| !d.prefs.extended);
        let line = if look.vertical() { col() } else { row() };
        let line = line.size(width, height).items_center().justify_center();
        let placed = if own { bar } else { bar.size(width, height) };
        bar = line
            .frame_motion(Anim::INSTANT)
            .child(placed.frame_motion(Anim::INSTANT));
    }
    // GNOME's rises from below the screen.
    let away = if dock.is_some() {
        0.0
    } else {
        l.at[3] + dash::MARGIN
    };
    // In the middle of the surface it has: that gets shorter a little after what is in it.
    let line = match look.vertical() {
        true => col().h_full().pl(x),
        false => row().w_full().pt(y),
    };
    let bar = line.justify_center().child(
        el().size(width, height)
            .frame_motion(Anim::INSTANT)
            .child(bar),
    );
    let bar = shell::starting(bar, d.here, away, dock.is_none());
    let Some(dock) = dock else {
        return bar;
    };
    let mut page = el()
        .w_full()
        .h_full()
        .key("dock")
        .on_hover_change(|d: &mut Dash, on, _| {
            let output = d.on().output;
            d.cmds.send(Cmd::Dock(dock::Do::Over(output, on)));
        })
        // To a window that was clicked, say. A menu of an app gives it back.
        .on_window_focus(|d: &mut Dash, on, _| {
            let has = d.session.dock.as_ref().is_some_and(|d| d.keys);
            if !on && has && d.session.launcher.anchor().is_none() {
                d.cmds.send(Cmd::Dock(dock::Do::Leave));
            }
        })
        .child(bar);
    if dock.prefs.scroll == Scroll::SwitchWorkspace {
        page = page.on_wheel(|d: &mut Dash, w, tx| d.wheel(None, w, tx));
    }
    match d.fades {
        true => shell::fading_for(page, dock.prefs.animation.as_secs_f32()),
        false => page,
    }
}
