//! What comes up by itself: the window switcher, the on-screen display
//! and the workspace popup. Banners are in `banner.rs`.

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

const SWITCHER_ICON: f32 = 96.0;
/// The card's border and padding.
const SWITCHER_PADDING: f32 = 13.0;
/// Around the card, for its shadow.
const SWITCHER_MARGIN: f32 = 16.0;

/// The width of the switcher's card for `count` items on a screen `width` wide, and how much
/// the icons shrink to fit.
fn switcher_fit(count: usize, width: f32) -> (f32, f32) {
    let n = count.max(1) as f32;
    let around = (n - 1.0) * shell::SWITCHER_GAP + 2.0 * SWITCHER_PADDING;
    // What an item has besides its icon.
    let more = shell::switcher_item_size(0.0);
    let room = (width - 2.0 * 24.0 - around) / n;
    let icon = (room - more).floor().clamp(16.0, SWITCHER_ICON);
    (n * (icon + more) + around, icon)
}

/// `[x, y, w, h]` of the switcher, in the middle of the screen, with room for its shadow.
pub fn switcher_rect(s: &Session) -> [f32; 4] {
    let count = s.switcher.as_ref().map_or(0, |(items, _)| items.len());
    let (w, icon) = switcher_fit(count, s.screen.0);
    let h = shell::switcher_item_size(icon) + 2.0 * SWITCHER_PADDING;
    let (w, h) = (w + 2.0 * SWITCHER_MARGIN, h + 2.0 * SWITCHER_MARGIN);
    let middle = |room: f32, size: f32| ((room - size) / 2.0).floor();
    [middle(s.screen.0, w), middle(s.screen.1, h), w, h]
}

pub fn switcher(p: &Popup, cx: &mut Cx<Popup>) -> El {
    shell::focus_ring(cx);
    let s = &*p.session;
    let Some((items, chosen)) = &s.switcher else {
        return el();
    };
    let (_, icon) = switcher_fit(items.len(), s.screen.0);
    let cells = items.iter().map(|id| {
        let on = Some(*id) == *chosen;
        let key = format!("switch-{id}");
        let window = s.window(*id);
        let words = crate::a11y::window_words(s, *id);
        let id = window.and_then(|w| w.app.as_deref()).unwrap_or_default();
        let app = s.app(id);
        let name = app.map_or(id, |a| &a.name);
        shell::switcher_item(&key, &words, name, s.icon(app), icon, on)
    });
    let row = row().gap(shell::SWITCHER_GAP).children(cells);
    col()
        .w_full()
        .h_full()
        .padding(SWITCHER_MARGIN)
        .child(shell::switcher().w_full().child(row))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switcher_shrinks_to_fit_the_screen() {
        assert_eq!(
            switcher_fit(3, 1280.0),
            (3.0 * 127.0 + 2.0 * 12.0 + 26.0, 96.0)
        );
        let (w, icon) = switcher_fit(12, 1280.0);
        assert!(w <= 1280.0 - 48.0 && icon < 96.0, "{w} {icon}");
    }
}
