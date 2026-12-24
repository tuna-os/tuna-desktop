//! What comes up by itself: the on-screen display and the workspace popup. Banners are in
//! `banner.rs`, and Alt+Tab in `switcher.rs`.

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
}

/// GNOME's OSDs and the workspace popup float this far above the bottom edge.
pub const OSD_MARGIN: f32 = 59.0;
/// With room for a label above a level.
pub fn osd_size() -> (f32, f32) {
    (600.0, shell::osd_height() + 5.0)
}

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
    let mut words = col().items_center().gap(8.0).pr(6.0);
    if !o.label.is_empty() {
        let label = shell::line(o.label.clone(), shell::bold());
        words = words.child(label.h(19.0).a11y_hidden());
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
    floating(shell::workspace_switcher(
        count.min(12) as usize,
        index as usize,
    ))
}
