//! What comes up by itself: the on-screen display and the workspace popup. Banners are in
//! `banner.rs`, and Alt+Tab in `switcher.rs`.

use std::cell::Cell;
use std::sync::Arc;

use adw::icon::symbolic;
use adw::shell;
use rune::*;

use crate::session::{Cmds, Session};

pub struct Popup {
    pub session: Arc<Session>,
    pub cmds: Cmds,
    /// False before it comes in and once it goes away.
    pub shown: bool,
    /// Alt is held.
    pub alt: bool,
}

/// GNOME's OSDs and the workspace popup float this far above the bottom edge.
pub const OSD_MARGIN: f32 = 59.0;
/// With room for a label above a level: the pill's padding, the label, the gap and the level.
pub fn osd_size() -> (f32, f32) {
    let labelled = 26.0 + shell::bold().line_height + 8.0 + 6.0 + 4.0;
    (600.0, (shell::osd_height() + 5.0).max(labelled))
}

/// Where the workspace popup's surface is, and its size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub edge: ScreenEdge,
    /// From that edge.
    pub margin: f32,
    pub size: (f32, f32),
}

/// A row of dots floats as the OSDs do. Dots one above the other stand in the middle of the side
/// that reading goes to, where the overview's thumbnails are then.
pub fn workspace_place(stacked: bool) -> Place {
    if !stacked {
        return Place {
            edge: ScreenEdge::Bottom,
            margin: OSD_MARGIN,
            size: osd_size(),
        };
    }
    let edge = match crate::direction::right_to_left() {
        true => ScreenEdge::Left,
        false => ScreenEdge::Right,
    };
    Place {
        edge,
        margin: 0.0,
        // As high as all the dots, and as wide as the pill with room to the monitor's edge.
        size: (58.0 + 2.0 * SIDE_GAP, 44.0 * MOST_DOTS as f32 + 40.0),
    }
}

/// The place to move and resize the popup's surface to, if it is not the `last` one any more.
pub fn workspace_moved(last: &Cell<Place>, stacked: bool) -> Option<Place> {
    let at = workspace_place(stacked);
    (last.replace(at) != at).then_some(at)
}

const SIDE_GAP: f32 = 12.0;
const MOST_DOTS: u32 = 12;

fn floating(pill: El) -> El {
    let page = crate::direction::read(row())
        .w_full()
        .h_full()
        .items_end()
        .justify_center();
    page.child(shell::fading(pill))
}

pub fn osd_view(p: &Popup, cx: &mut Cx<Popup>) -> El {
    shell::focus_ring(cx);
    let Some(o) = p.session.osd.as_ref().filter(|_| p.shown) else {
        return el();
    };
    let mut pill = shell::osd("osd", &o.spoken);
    if !o.icon.is_empty() {
        pill = pill.child(symbolic(&o.icon, 32.0, shell::tint(1.0)));
    }
    // A name too long for the surface ends in an ellipsis: what is left of it when the pill's
    // padding and border, the icon, the gap after it and the words' own padding are taken away.
    let room = osd_size().0 - 2.0 * 19.0 - 2.0 - 32.0 - 12.0 - 6.0;
    let mut words = col().items_center().gap(8.0).pr(6.0).max_w(room);
    if !o.label.is_empty() {
        let label = shell::line(o.label.clone(), shell::bold());
        words = words.child(label.h(shell::bold().line_height).a11y_hidden());
    }
    if let Some(level) = o.level {
        // A level under a label sits a little higher.
        let below = if o.label.is_empty() { 0.0 } else { 4.0 };
        words = words.child(shell::osd_level_of(level, o.limit).mb(below));
    }
    if o.level.is_some() || !o.label.is_empty() {
        pill = pill.child(words);
    }
    floating(pill)
}

pub fn workspace_view(p: &Popup, cx: &mut Cx<Popup>) -> El {
    shell::focus_ring(cx);
    let Some((index, count)) = p.session.workspace_popup.filter(|_| p.shown) else {
        return el();
    };
    let (count, index) = (count.min(MOST_DOTS) as usize, index as usize);
    if !p.session.strip.stacked {
        return floating(shell::workspace_switcher(count, index));
    }
    let page = row().w_full().h_full().items_center().justify_center();
    page.child(shell::fading(shell::workspace_switcher_stacked(
        count, index,
    )))
}
