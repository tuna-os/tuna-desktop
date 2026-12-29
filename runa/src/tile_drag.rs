//! Editing the toggles of quick settings where they are. Holding a toggle or dragging it picks it
//! up; letting go puts it before the toggle under it, or hides it on the tray of hidden toggles.
//! The same is done with a menu of the toggle, by keys. The pointer stays with the toggle that was
//! pressed, so what is under it comes from where the toggles were laid out, and the picked up copy
//! moves without anything being built again.

use std::collections::HashMap;
use std::time::Duration;

use adw::shell;
use rune::edit::{Key, KeyEvent};
use rune::*;

use crate::drag::FAR;
use crate::panel::{MenuState, TILE_DRAG, available, toggles};
use crate::quick_layout::QsMove;
use crate::session::{Cmd, Session};
use crate::tiles::{self, Tile, Tiles};
use crate::words::tr;

const HOLD: Duration = Duration::from_millis(400);
const MENU_WIDTH: f32 = 200.0;
const MENU_PADDING: f32 = 6.0;
const TRAY_GAP: f32 = 2.0;
const PICKED_UP: f32 = 0.3;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Slot(usize),
    Hide,
}

struct Held {
    id: String,
    from_tray: bool,
    by_hold: bool,
    grab: [f32; 2],
    size: [f32; 2],
    at: Live<[f32; 2]>,
    target: Option<Target>,
}

struct Menu {
    id: String,
    element: String,
    at: [f32; 2],
}

#[derive(Default)]
pub struct Editing {
    held: Option<Held>,
    menu: Option<Menu>,
    rects: HashMap<String, [f32; 4]>,
    tray: [f32; 4],
}

impl Editing {
    pub fn dragging(&self) -> bool {
        self.held.is_some()
    }
}

#[derive(Clone, Copy)]
enum Act {
    Move(QsMove),
    Hide(bool),
}

impl Act {
    fn words(self) -> String {
        match self {
            Self::Move(QsMove::Earlier) => "Move Earlier".into(),
            Self::Move(QsMove::Later) => "Move Later".into(),
            Self::Hide(true) => tr("Hide"),
            Self::Hide(false) => "Show".into(),
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Move(QsMove::Earlier) => "move-earlier",
            Self::Move(QsMove::Later) => "move-later",
            Self::Hide(true) => "hide-tile",
            Self::Hide(false) => "show-tile",
        }
    }
}

fn registered(s: &Session) -> Vec<String> {
    tiles::registered(&available(s))
}

fn id_of(tile: &Tile) -> String {
    tile.id().map(String::from).unwrap_or_default()
}

fn hidden(s: &Session) -> Vec<Tile> {
    let hidden = |t: &Tile| s.tiles.hidden.contains(&id_of(t));
    available(s).into_iter().filter(hidden).collect()
}

pub fn tray_height(s: &Session, dragging: bool) -> Option<f32> {
    let n = hidden(s).len();
    if !s.tiles.editable || (n == 0 && !dragging) {
        return None;
    }
    let rows = 1 + n.max(1);
    Some(rows as f32 * shell::quick_row_height() + (rows - 1) as f32 * TRAY_GAP)
}

/// The toggles as they are shown, with the picked up one where it would land.
pub fn previewed(m: &MenuState) -> Vec<Tile> {
    let mut shown = toggles(&m.session);
    let Some(Held {
        id,
        from_tray: false,
        target: Some(Target::Slot(slot)),
        ..
    }) = &m.edit.held
    else {
        return shown;
    };
    if let Some(at) = shown.iter().position(|t| id_of(t) == *id) {
        let tile = shown.remove(at);
        let slot = usize::min(*slot, shown.len());
        shown.insert(slot, tile);
    }
    shown
}

/// Makes a toggle something that can be picked up and has a menu.
pub fn grab(m: &MenuState, tile: &Tile, view: El) -> El {
    if !m.session.tiles.editable {
        return view;
    }
    let id = id_of(tile);
    let picked_up = m.edit.held.as_ref().is_some_and(|h| h.id == id);
    editable(view, &id, tile.element(), false).opacity(if picked_up { PICKED_UP } else { 1.0 })
}

fn editable(view: El, id: &str, element: String, from_tray: bool) -> El {
    let (own, held) = (id.to_owned(), id.to_owned());
    let (placed, menu) = (id.to_owned(), id.to_owned());
    view.click_slop(FAR)
        .on_drag(move |m: &mut MenuState, d, tx| dragged(m, &own, from_tray, false, d, tx))
        .on_long_press_drag(move |m: &mut MenuState, d, tx| {
            dragged(m, &held, from_tray, true, d, tx)
        })
        .long_press_delay(HOLD)
        .has_popup(HasPopup::Menu)
        .on_secondary_press_local(move |m: &mut MenuState, p, _| {
            let at = [p.window_x, p.window_y];
            let element = element.clone();
            m.edit.menu = Some(Menu {
                id: menu.clone(),
                element,
                at,
            });
        })
        .on_layout_tx(move |m: &mut MenuState, at, tx| {
            m.edit.rects.insert(placed.clone(), at);
            tx.live_only();
        })
}

fn dragged(m: &mut MenuState, id: &str, from_tray: bool, by_hold: bool, d: &mut Drag, tx: &mut Tx) {
    if !m.session.tiles.editable {
        return;
    }
    match d.phase {
        Phase::Down if by_hold => pick_up(m, id, (from_tray, true), d),
        Phase::Down => {}
        Phase::Move => {
            if m.edit.held.is_none() && !by_hold && d.dx.hypot(d.dy) >= FAR {
                pick_up(m, id, (from_tray, false), d);
            }
            follow(m, d, from_tray, tx);
        }
        Phase::Up => finish(m, d, by_hold, tx),
    }
}

fn pick_up(m: &mut MenuState, id: &str, (from_tray, by_hold): (bool, bool), d: &Drag) {
    let origin = [d.window[0] - d.x, d.window[1] - d.y];
    m.edit.menu = None;
    m.edit.held = Some(Held {
        id: id.to_owned(),
        from_tray,
        by_hold,
        grab: [d.x, d.y],
        size: [d.w, d.h],
        at: Live::new(origin),
        target: None,
    });
    tell_panel(m, true);
}

fn tell_panel(m: &MenuState, dragging: bool) {
    if let Some(sender) = &m.sender {
        sender.emit_with(TILE_DRAG, if dragging { "1" } else { "0" }.to_owned());
    }
}

fn follow(m: &mut MenuState, d: &Drag, from_tray: bool, tx: &mut Tx) {
    let Some(held) = &m.edit.held else { return };
    held.at
        .set([d.window[0] - held.grab[0], d.window[1] - held.grab[1]]);
    let target = aim(m, from_tray, d.window);
    let Some(held) = &mut m.edit.held else { return };
    if target == held.target {
        tx.live_only();
    } else {
        held.target = target;
        tx.animated();
    }
}

fn contains([x, y, w, h]: [f32; 4], p: [f32; 2]) -> bool {
    (x..x + w).contains(&p[0]) && (y..y + h).contains(&p[1])
}

fn distance([x, y, w, h]: [f32; 4], p: [f32; 2]) -> f32 {
    (x + w / 2.0 - p[0]).hypot(y + h / 2.0 - p[1])
}

fn aim(m: &MenuState, from_tray: bool, p: [f32; 2]) -> Option<Target> {
    let tray = m.edit.tray;
    if tray[3] > 0.0 && p[1] >= tray[1] {
        return (!from_tray).then_some(Target::Hide);
    }
    let shown = previewed(m);
    let rects: Vec<_> = shown
        .iter()
        .enumerate()
        .filter_map(|(i, t)| Some((i, *m.edit.rects.get(&id_of(t))?)))
        .collect();
    let under = rects.iter().find(|(_, r)| contains(*r, p));
    let (at, rect) = under.or_else(|| {
        rects
            .iter()
            .min_by(|a, b| distance(a.1, p).total_cmp(&distance(b.1, p)))
    })?;
    let past = p[1] >= rect[1] + rect[3] || p[0] > rect[0] + rect[2] / 2.0;
    let after = from_tray && past != crate::direction::right_to_left();
    Some(Target::Slot(at + usize::from(after)))
}

fn finish(m: &mut MenuState, d: &Drag, by_hold: bool, tx: &mut Tx) {
    if m.edit.held.as_ref().is_none_or(|h| h.by_hold != by_hold) {
        return;
    }
    let Some(held) = m.edit.held.take() else {
        return;
    };
    tell_panel(m, false);
    tx.animated();
    if d.cancelled() {
        return;
    }
    let (registered, tiles) = (registered(&m.session), &m.session.tiles);
    let next = match held.target {
        Some(Target::Slot(slot)) => tiles.dropped(&registered, &held.id, slot),
        Some(Target::Hide) => tiles.with_hidden(&held.id, true),
        None => return,
    };
    arrange(m, next);
}

fn arrange(m: &mut MenuState, tiles: Tiles) {
    if tiles == m.session.tiles {
        return;
    }
    std::sync::Arc::make_mut(&mut m.session).tiles = tiles.clone();
    m.cmds.send(Cmd::ArrangeTiles(tiles));
}

fn act(m: &mut MenuState, id: &str, what: Act, tx: &mut Tx) {
    let tiles = &m.session.tiles;
    let next = match what {
        Act::Move(way) => tiles.shifted(&registered(&m.session), id, way),
        Act::Hide(hide) => Some(tiles.with_hidden(id, hide)),
    };
    let element = m.edit.menu.take().map(|menu| menu.element);
    if let Some(next) = next {
        arrange(m, next);
    }
    if let Act::Move(_) = what {
        announce(m, id, tx);
    }
    if let Some(element) = element {
        tx.focus(element, true);
    }
}

fn announce(m: &MenuState, id: &str, tx: &mut Tx) {
    let shown = toggles(&m.session);
    let title = shown.iter().find(|t| id_of(t) == id).map(Tile::title);
    let at = shown.iter().position(|t| id_of(t) == id);
    if let (Some(title), Some(at)) = (title, at) {
        let words = format!("{title}, {} of {}", at + 1, shown.len());
        tx.announce(words, LiveRegion::Polite);
    }
}

fn close_menu(m: &mut MenuState, tx: &mut Tx) {
    if let Some(menu) = m.edit.menu.take() {
        tx.focus(menu.element, true);
    }
}

/// The tray of hidden toggles: there while one is dragged, and while one is hidden.
pub fn tray(m: &MenuState) -> Option<El> {
    let s = &*m.session;
    tray_height(s, m.edit.dragging())?;
    let held = m.edit.held.as_ref();
    let over = held.is_some_and(|h| h.target == Some(Target::Hide));
    let tiles = hidden(s);
    let heading = shell::quick_label("Hidden")
        .role("heading")
        .h(shell::quick_row_height());
    let mut tray = col().gap(TRAY_GAP).child(heading);
    if tiles.is_empty() {
        let hint = shell::quick_hint("Drop a toggle here to hide it");
        tray = tray.child(hint.h(shell::quick_row_height()));
    }
    for tile in &tiles {
        let (id, title) = (id_of(tile), tile.title());
        let key = format!("hidden-{id}");
        let row = shell::quick_row(&key, &title)
            .child(shell::quick_label(&title))
            .child(shell::quick_hint("Show"));
        let row = editable(row, &id, key, true);
        let picked_up = held.is_some_and(|h| h.id == id);
        let row = row.opacity(if picked_up { PICKED_UP } else { 1.0 });
        let show = id.clone();
        let row = row.on_press(move |m: &mut MenuState, _: &mut Tx| {
            let next = m.session.tiles.with_hidden(&show, false);
            arrange(m, next);
        });
        tray = tray.child(row);
    }
    let tray = tray.on_layout_tx(|m: &mut MenuState, at, tx| {
        m.edit.tray = at;
        tx.live_only();
    });
    Some(
        match over {
            true => tray.fill(shell::tint(0.1)).radius(12.0),
            false => tray,
        }
        .key("hidden-tray"),
    )
}

/// The picked up toggle, under the pointer.
pub fn carried(m: &MenuState, accent: Option<Color>) -> Option<El> {
    let held = m.edit.held.as_ref()?;
    let tile = available(&m.session)
        .into_iter()
        .find(|t| id_of(t) == held.id)?;
    let view = match (&tile, held.from_tray) {
        (Tile::Own(q), false) => crate::panel::toggle(m, q, accent),
        (Tile::Extension(item), false) => crate::ext_view::toggle(m, item, accent),
        (_, true) => shell::quick_row("carried", &tile.title())
            .child(shell::quick_label(&tile.title()))
            .fill(shell::tint(0.2)),
    };
    let copy = view.w(held.size[0]).a11y_hidden().key("carried");
    Some(
        el().w_full()
            .h_full()
            .a11y_hidden()
            .child(copy.absolute(0.0, 0.0).live_offset(&held.at)),
    )
}

/// The menu of a toggle, for the keys and a secondary press.
pub fn menu(m: &MenuState, (width, height): (f32, f32)) -> Option<El> {
    let menu = m.edit.menu.as_ref()?;
    let s = &*m.session;
    let acts: Vec<(Act, bool)> = match s.tiles.hidden.contains(&menu.id) {
        true => vec![(Act::Hide(false), true)],
        false => {
            let ids = registered(s);
            let can = |way| s.tiles.shifted(&ids, &menu.id, way).is_some();
            vec![
                (Act::Move(QsMove::Earlier), can(QsMove::Earlier)),
                (Act::Move(QsMove::Later), can(QsMove::Later)),
                (Act::Hide(true), true),
            ]
        }
    };
    let first = acts.iter().position(|(_, on)| *on);
    let rows = acts.iter().enumerate().map(|(i, (what, on))| {
        let words = what.words();
        let row = shell::quick_row(what.key(), &words).child(shell::quick_label(&words));
        if !on {
            return row.aria_disabled(true).opacity(0.5);
        }
        let (id, what) = (menu.id.clone(), *what);
        let row = row.on_press(move |m: &mut MenuState, tx: &mut Tx| act(m, &id, what, tx));
        if Some(i) == first {
            row.autofocus()
        } else {
            row
        }
    });
    let rows = col()
        .role("menu")
        .label("Toggle Menu")
        .directional_focus()
        .on_key(|m: &mut MenuState, key: &KeyEvent, tx: &mut Tx| {
            let escape = key.key == Key::Escape;
            if escape {
                close_menu(m, tx);
            }
            escape
        })
        .children(rows);
    let content = (MENU_WIDTH, acts.len() as f32 * shell::quick_row_height());
    let (w, h) = shell::menu_size(content, MENU_PADDING);
    let x = menu.at[0].min(width - w).max(0.0);
    let y = menu.at[1].min(height - h).max(0.0);
    let card = shell::dimmed_menu(12.0, MENU_PADDING, rows);
    Some(
        el().w_full()
            .h_full()
            .absolute(0.0, 0.0)
            .child(el().w(w).h(h).absolute(x, y).child(card))
            .modal_tx(true, |m: &mut MenuState, tx: &mut Tx| close_menu(m, tx)),
    )
}

#[cfg(test)]
#[path = "tile_drag_tests.rs"]
mod tests;
