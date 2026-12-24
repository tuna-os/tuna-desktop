//! Dragging apps: along the dash, from the grid to the dash, in the grid and out of a folder. The
//! surface where a drag starts keeps getting the pointer, so it works out what is under it from
//! where things are on the screen. The dragged icon is on a surface of its own, and moves without
//! anything being built again.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use adw::shell;
use rune::*;

use crate::app_favorites::{beside_itself, desktop_id, drop_position, placeholder_slot};
use crate::grid;
use crate::launcher::{Do, Item, Side};
use crate::logic::{DropEdge, drop_edge};
use crate::overview;
use crate::session::{Cmd, Session};

/// How far the pointer goes before a press is a drag.
pub const FAR: f32 = 8.0;
/// How long the pointer rests at the side of the grid before the page turns, and turns again.
pub const TURN: Duration = Duration::from_secs(1);
/// At the very edge of the screen it turns at once.
const EDGE: f32 = 20.0;

/// Where something can be let go.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// In the dash, before this item.
    Dash(usize),
    /// On Show Apps, which unpins it.
    Unpin,
    /// Beside this item of the grid.
    Beside(String, Side),
    /// On this item of the grid, which makes a folder or fills one.
    Onto(Item),
    /// At the side of the grid, where the page turns: back or on.
    Turn { on: bool, now: bool },
    /// Outside of the folder it came from.
    Out,
}

/// What is dragged.
pub struct Held {
    pub item: Item,
    /// The folder it came from.
    pub folder: Option<String>,
    pub target: Option<Target>,
    /// The middle of its icon on the screen.
    at: Live<[f32; 2]>,
}

/// The dragged icon, for its surface.
#[derive(Clone)]
pub struct Carried {
    pub session: Arc<Session>,
    pub item: Item,
    pub at: Live<[f32; 2]>,
}

/// What other surfaces hear about a drag.
pub enum Tell {
    Carry(Option<Carried>),
    /// Where the dash makes room, or that it would unpin.
    Dash(Option<Target>),
}

type Teller = Box<dyn Fn(Tell) + Send + Sync>;

/// The drags of one surface.
#[derive(Clone, Default)]
pub struct Links(Arc<OnceLock<Teller>>);

impl Links {
    pub fn connect(&self, tell: impl Fn(Tell) + Send + Sync + 'static) {
        let _ = self.0.set(Box::new(tell));
    }

    fn tell(&self, what: Tell) {
        if let Some(tell) = self.0.get() {
            tell(what);
        }
    }
}

/// A drag in progress, or none.
#[derive(Default)]
pub struct Dragging {
    pub held: Option<Held>,
    pub links: Links,
}

/// What a surface has to do after a move or the end of a drag.
#[derive(Debug, PartialEq)]
pub enum Then {
    /// Nothing it draws has changed.
    Nothing,
    /// The target is another one.
    Changed,
    Send(Do),
}

impl Dragging {
    pub fn new(links: Links) -> Self {
        Self { held: None, links }
    }

    /// Follows a drag of `item`. `origin` is where the surface is on the screen, and `aim` finds
    /// what is at a point of the screen.
    pub fn follow(
        &mut self,
        session: &Arc<Session>,
        drag: &Drag,
        origin: [f32; 2],
        item: impl FnOnce() -> (Item, Option<String>),
        aim: impl FnOnce(&Held, [f32; 2]) -> Option<Target>,
    ) -> Then {
        let at = [origin[0] + drag.window[0], origin[1] + drag.window[1]];
        match drag.phase {
            Phase::Down => Then::Nothing,
            Phase::Move => {
                let started = self.held.is_none();
                if started && drag.dx.hypot(drag.dy) < FAR {
                    return Then::Nothing;
                }
                if started {
                    let (item, folder) = item();
                    let live = Live::new(at);
                    self.links.tell(Tell::Carry(Some(Carried {
                        session: session.clone(),
                        item: item.clone(),
                        at: live.clone(),
                    })));
                    self.held = Some(Held {
                        item,
                        folder,
                        target: None,
                        at: live,
                    });
                }
                let Some(held) = &mut self.held else {
                    return Then::Nothing;
                };
                held.at.set(at);
                let target = aim(held, at);
                if target == held.target {
                    return if started {
                        Then::Changed
                    } else {
                        Then::Nothing
                    };
                }
                let dash = |t: &Option<Target>| {
                    let of_dash = |t: &&Target| matches!(t, Target::Dash(_) | Target::Unpin);
                    t.as_ref().filter(of_dash).cloned()
                };
                if dash(&target) != dash(&held.target) {
                    self.links.tell(Tell::Dash(dash(&target)));
                }
                held.target = target;
                Then::Changed
            }
            Phase::Up => {
                let Some(held) = self.held.take() else {
                    return Then::Nothing;
                };
                self.links.tell(Tell::Carry(None));
                self.links.tell(Tell::Dash(None));
                let does = held.target.filter(|_| !drag.cancelled());
                let does = does.and_then(|t| drop(session, held.item, held.folder, t));
                does.map_or(Then::Changed, Then::Send)
            }
        }
    }
}

/// What letting go of something on a target does.
fn drop(session: &Session, item: Item, folder: Option<String>, target: Target) -> Option<Do> {
    match (target, item) {
        (Target::Dash(slot), Item::App(app)) => {
            let dash = session.dash();
            let items: Vec<_> = dash.iter().map(|i| Some(desktop_id(&i.app))).collect();
            let favorites: Vec<_> = session.favorites.iter().map(|id| desktop_id(id)).collect();
            let at = drop_position(&items, slot, &favorites, &desktop_id(&app));
            Some(Do::Pin(app, Some(at)))
        }
        (Target::Unpin, Item::App(app)) => Some(Do::Unpin(app)),
        (Target::Beside(id, side), item) => Some(Do::Move(item.id(), id, side)),
        (Target::Onto(onto), Item::App(app)) => Some(Do::Into(app, onto)),
        (Target::Out, Item::App(app)) => Some(Do::Out(folder?, app)),
        _ => None,
    }
}

/// What of the dash is at a point of the screen. It is wider while it makes room.
pub fn dash_at(s: &Session, held: &Held, [x, y]: [f32; 2]) -> Option<Target> {
    let Item::App(app) = &held.item else {
        return None;
    };
    let (mut width, height) = overview::dash_size(s);
    if let Some(Target::Dash(_)) = held.target {
        width += shell::DASH_ITEM;
    }
    let left = ((s.screen.0 - width) / 2.0).floor();
    let top = s.screen.1 - overview::DASH_MARGIN - height;
    if !s.launcher.pins || x < left || x >= left + width || y < top {
        return None;
    }
    let items = s.dash();
    let pinned = items.iter().filter(|i| i.favorite).count();
    let own = items.iter().position(|i| i.favorite && i.app == *app);
    if x >= left + width - 10.0 - shell::DASH_ITEM {
        return own.map(|_| Target::Unpin);
    }
    let row = items.len() as f32 * shell::DASH_ITEM;
    let slot = placeholder_slot(
        f64::from(x - left - 10.0),
        f64::from(row),
        items.len(),
        pinned,
        items.is_empty(),
    );
    (!beside_itself(slot, own)).then_some(Target::Dash(slot))
}

/// What of the grid's `page` is at a point of the screen.
pub fn grid_at(s: &Session, page: usize, item: &Item, at: [f32; 2]) -> Option<Target> {
    let [x, y] = at;
    let top = grid::top(s.screen);
    if y < top || y >= top + grid::height(s.screen) {
        return None;
    }
    let width = s.screen.0;
    let pages = &s.launcher.pages;
    // The grid has a tenth of its width at both sides for turning pages.
    let side = (width - grid::inner(s.launcher.columns)) / 2.0;
    let side = side.min(width / 10.0).max(EDGE);
    if x < side && page > 0 {
        return Some(Target::Turn {
            on: false,
            now: x < EDGE,
        });
    }
    if x >= width - side && page + 1 < pages.len() {
        return Some(Target::Turn {
            on: true,
            now: x >= width - EDGE,
        });
    }
    let items = pages.get(page)?;
    let found = items.iter().enumerate().find_map(|(i, other)| {
        let (left, above) = grid::cell_at(i, s.launcher.columns, width);
        let (x, y) = (x - left, y - top - above);
        // The space between two belongs to the one after it.
        let in_row = (0.0..grid::CELL + grid::GAP).contains(&y);
        (in_row && (-grid::GAP..grid::CELL).contains(&x)).then_some((other, x))
    });
    let Some((other, x)) = found else {
        // Behind the last one.
        let last = items.last().filter(|last| *last != item)?;
        return Some(Target::Beside(last.id(), Side::After));
    };
    if other == item {
        return None;
    }
    Some(match drop_edge(f64::from(x), f64::from(grid::CELL)) {
        DropEdge::Start => Target::Beside(other.id(), Side::Before),
        DropEdge::End => Target::Beside(other.id(), Side::After),
        DropEdge::OnIcon if matches!(item, Item::App(_)) => Target::Onto(other.clone()),
        DropEdge::OnIcon => return None,
    })
}

/// Draws the dragged icon.
pub fn carried(c: &Option<Carried>, _: &mut Cx<Option<Carried>>) -> El {
    let Some(c) = c else { return el() };
    let half = grid::ICON / 2.0;
    let icon = grid::picture(&c.session, &c.item, grid::ICON);
    el().w_full()
        .h_full()
        .a11y_hidden()
        .child(icon.absolute(-half, -half).live_offset(&c.at))
}

/// Sends what comes of a drag, and says whether to draw again.
pub fn finish(then: Then, cmds: &crate::session::Cmds, tx: &mut Tx) {
    match then {
        Then::Nothing => tx.live_only(),
        Then::Changed => {}
        Then::Send(what) => cmds.send(Cmd::Launcher(what)),
    }
}
