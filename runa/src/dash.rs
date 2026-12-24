//! What the dash does besides opening apps: menus, dragging, names over its items, and the
//! keyboard. How it looks is in `overview.rs`.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use adw::shell;
use rune::*;

use crate::drag::{self, Target};
use crate::grid;
use crate::keynav::{self, At, Place, Way};
use crate::launcher::Item;
use crate::overview::{DASH_MARGIN, Dash, dash_size};
use crate::session::Session;

/// How long the pointer rests on an item before its name shows (`DASH_ITEM_HOVER_TIMEOUT`).
const REST: Duration = Duration::from_millis(300);

/// The name of an item, and the middle of the item on the screen from the left.
#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub name: String,
    pub at: f32,
    /// Where the dash starts from the top.
    pub over: f32,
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

/// Where the dash is on the screen.
fn origin(s: &Session, room: bool) -> [f32; 2] {
    let (width, height) = dash_size(s);
    let width = width + if room { shell::DASH_ITEM } else { 0.0 };
    [
        ((s.screen.0 - width) / 2.0).floor(),
        s.screen.1 - DASH_MARGIN - height,
    ]
}

impl Dash {
    /// Makes room for an app that is dragged over it.
    fn room(&self) -> Option<usize> {
        match self.over {
            Some(Target::Dash(slot)) => Some(slot),
            _ => None,
        }
    }

    /// How big the surface has to be now.
    pub fn size(&self) -> (f32, f32) {
        let (width, height) = dash_size(&self.session);
        let room = if self.room().is_some() {
            shell::DASH_ITEM
        } else {
            0.0
        };
        (width + room, height)
    }

    /// The keyboard comes in from another surface.
    pub fn enter(&mut self, tx: &mut Tx) {
        let first = self
            .session
            .dash()
            .first()
            .map(|i| format!("dash-{}", i.app));
        tx.focus_when_shown(first.unwrap_or_else(|| "show-apps".into()), true);
    }

    fn dragged(&mut self, app: &str, d: &mut Drag, tx: &mut Tx) {
        if d.phase == Phase::Down {
            self.names.show(None);
        }
        let session = self.session.clone();
        let origin = origin(&session, self.room().is_some());
        let item = || (Item::App(app.to_owned()), None);
        let aim = |held: &drag::Held, at| drag::dash_at(&session, held, at);
        let then = self.drag.follow(&session, d, origin, item, aim);
        drag::finish(then, &self.cmds, tx);
    }
}

/// Adds a menu, dragging and a name to an item.
pub fn item(tile: El, id: &str, name: &str, middle: f32, d: &Dash) -> El {
    let app = id.to_owned();
    let mut tile = tile;
    if d.drag
        .held
        .as_ref()
        .is_some_and(|h| h.item == Item::App(app.clone()))
    {
        tile = tile.opacity(0.3);
    }
    let place = |d: &Dash| (origin(&d.session, false), true);
    let menu = grid::menu(tile, id, place, |d| &d.cmds)
        .click_slop(drag::FAR)
        .on_drag(move |d: &mut Dash, drag, tx| d.dragged(&app, drag, tx));
    named(menu, name, middle)
}

/// Shows the name of an item while the pointer rests on it. `middle` is that of the item in the
/// dash.
pub fn named(item: El, name: &str, middle: f32) -> El {
    let name = name.to_owned();
    item.hover_delays(REST, Duration::ZERO)
        .on_hover_change(move |d: &mut Dash, on, tx| {
            tx.live_only();
            let [left, over] = origin(&d.session, false);
            let shown = on && d.drag.held.is_none() && d.session.launcher.menu.is_none();
            let named = Named {
                name: name.clone(),
                at: left + middle,
                over,
            };
            d.names.show(shown.then_some(named));
        })
}

pub fn key(d: &mut Dash, key: &KeyEvent, tx: &mut Tx) -> bool {
    if d.keys.typed(key) {
        return true;
    }
    if key.key == Key::Escape {
        d.keys.go(Place::Search, At::First);
        return true;
    }
    let Some(way) = keynav::way(key) else {
        return false;
    };
    let items = d.session.dash();
    let mut keys: Vec<String> = items.iter().map(|i| format!("dash-{}", i.app)).collect();
    keys.push("show-apps".into());
    let focused = tx.focused().and_then(|k| k.rsplit('/').next());
    let at = keys.iter().position(|k| Some(k.as_str()) == focused);
    let at = at.unwrap_or_default();
    let to = match way {
        Way::Left | Way::Previous if at > 0 => at - 1,
        Way::Right | Way::Next if at + 1 < keys.len() => at + 1,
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

/// Where a name goes on the screen: x, y, width and height.
pub fn name_rect(named: &Named) -> [f32; 4] {
    let left = (named.at - NAME_WIDTH / 2.0).floor();
    [
        left,
        named.over - shell::DASH_LABEL - 6.0,
        NAME_WIDTH,
        shell::DASH_LABEL,
    ]
}

/// The name of an item.
pub fn name(named: &Option<Named>, _: &mut Cx<Option<Named>>) -> El {
    let Some(named) = named else { return el() };
    // The item has the same name for screen readers.
    let label = shell::dash_label(&named.name).max_w(NAME_WIDTH);
    row()
        .w_full()
        .h_full()
        .justify_center()
        .a11y_hidden()
        .child(label)
}
