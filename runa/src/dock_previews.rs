//! Dash to Dock's menu of an app's windows, which the click actions with previews open beside its
//! icon in the dock: a picture of each window over its title, with a button that closes it.
//!
//! The compositor draws the pictures over everything, as it does for Alt+Tab, so the close button
//! is beside the title and not on the picture's corner. The menu is on the surface of
//! [`crate::sheet`]. [`Follow`] says where the pictures go.

use std::time::Instant;

use adw::icon::symbolic;
use adw::shell;
use rune::*;
use tuna_shell_control::{MAX_SWITCHER_THUMBNAILS, SwitcherThumbnail};

use crate::app_menu::{Anchor, Side};
use crate::direction;
use crate::keynav::{self, Way};
use crate::launcher::Do;
use crate::session::{Cmd, Window};
use crate::sheet::Sheet;
use crate::spot::Spot;
use crate::switcher::Ease;
use crate::words::tr;

/// How big a window is at most (`PREVIEW_MAX_WIDTH` and `PREVIEW_MAX_HEIGHT`).
const PICTURE: (f32, f32) = (250.0, 150.0);
/// Around the picture and the title of a window, and between the two.
const AROUND: f32 = 12.0;
const GAP: f32 = 6.0;
const CLOSE: f32 = 24.0;
/// The border and padding of the menu, and the space beside the icon.
const PADDING: f32 = 7.0;
const AWAY: f32 = 6.0;
/// How much of the monitor's length the windows take before they scroll.
const MOST: f32 = 0.9;

/// The open menu.
#[derive(Clone, Debug, PartialEq)]
pub struct Open {
    /// Another one each time it is opened.
    pub id: u32,
    pub app: String,
    pub at: Anchor,
    /// The app's windows and their titles, in the order they were opened in.
    pub windows: Vec<(u64, String)>,
    /// It was opened over the overview.
    pub overview: bool,
}

/// The windows of an app that the menu lists.
pub fn windows(app: &str, all: &[Window]) -> Vec<(u64, String)> {
    let own = all.iter().filter(|w| w.app.as_deref() == Some(app));
    let mut own: Vec<_> = own.map(|w| (w.id, w.title.clone())).collect();
    own.sort_unstable_by_key(|(id, _)| *id);
    own.truncate(MAX_SWITCHER_THUMBNAILS);
    own
}

fn title_height() -> f32 {
    shell::body().line_height.max(CLOSE)
}

/// How big a window's place in the menu is.
fn item() -> (f32, f32) {
    let height = PICTURE.1 + GAP + title_height();
    (PICTURE.0 + 2.0 * AROUND, height + 2.0 * AROUND)
}

fn item_key(window: u64) -> String {
    format!("window-{window}")
}

fn close_key(window: u64) -> String {
    format!("close-{window}")
}

impl Open {
    /// Beside a dock at the left or right the windows are one below the other.
    fn stacked(&self) -> bool {
        matches!(self.at.side, Side::Beside | Side::Left)
    }

    /// How big all windows are together.
    fn content(&self) -> (f32, f32) {
        let ((width, height), count) = (item(), self.windows.len() as f32);
        match self.stacked() {
            true => (width, height * count),
            false => (width * count, height),
        }
    }

    /// How much of that is seen.
    fn view(&self) -> (f32, f32) {
        let ((width, height), screen) = (self.content(), self.at.on.size);
        match self.stacked() {
            true => (width, height.min((screen.1 * MOST).floor())),
            false => (width.min((screen.0 * MOST).floor()), height),
        }
    }

    /// Where it is on its monitor: x, y, width and height.
    fn card(&self) -> [f32; 4] {
        let (Spot { size: screen, .. }, view) = (&self.at.on, self.view());
        let (width, height) = (view.0 + 2.0 * PADDING, view.1 + 2.0 * PADDING);
        let [x, y, w, h] = self.at.icon;
        let (middle, center) = (x + (w - width) / 2.0, y + (h - height) / 2.0);
        let (left, top) = match self.at.side {
            Side::Above => (middle, y - height - AWAY),
            Side::Below => (middle, y + h + AWAY),
            Side::Beside => (x + w + AWAY, center),
            Side::Left => (x - width - AWAY, center),
        };
        let fit = |at: f32, size: f32, from: f32, to: f32| at.min(to - size).max(from).floor();
        [
            fit(left, width, 0.0, screen.0),
            fit(top, height, self.at.on.top(), screen.1),
            width,
            height,
        ]
    }

    /// The pictures that are seen whole, as the compositor doesn't cut them off. `scroll` is how far
    /// the windows have gone back to where reading starts, and up.
    pub fn frames(&self, scroll: [f32; 2], opacity: f32) -> Vec<SwitcherThumbnail> {
        let ([x, y, ..], view, (step_x, step_y)) = (self.card(), self.view(), item());
        let stacked = self.stacked();
        let inside = |at: f32, size: f32, view: f32| at >= -0.5 && at + size <= view + 0.5;
        let frames = self.windows.iter().enumerate().filter_map(|(i, (id, _))| {
            let i = i as f32;
            let (left, top) = match stacked {
                true => (0.0, i * step_y - scroll[1]),
                false => {
                    let along = i * step_x - scroll[0];
                    (direction::place(along, step_x, view.0), 0.0)
                }
            };
            let (left, top) = (left + AROUND, top + AROUND);
            let seen = inside(left, PICTURE.0, view.0) && inside(top, PICTURE.1, view.1);
            // The compositor counts from the corner of the primary monitor.
            let [x, y] = self.at.on.out([x + PADDING + left, y + PADDING + top]);
            seen.then(|| SwitcherThumbnail {
                window: *id,
                x: x.round() as i32,
                y: y.round() as i32,
                width: PICTURE.0 as i32,
                height: PICTURE.1 as i32,
                opacity: (opacity.clamp(0.0, 1.0) * 255.0).round() as u8,
            })
        });
        frames.collect()
    }

    /// What gets the keyboard when it is opened with a key.
    pub fn first(&self) -> Option<String> {
        self.windows.first().map(|(id, _)| item_key(*id))
    }

    /// What a key goes to from what has the keyboard. Tab goes through the close buttons too, and
    /// the arrows from one window to the next.
    pub fn step(&self, focused: &str, way: Way) -> Option<String> {
        let count = self.windows.len();
        let keys = [item_key, close_key];
        let all = (0..count).flat_map(|i| [(i, 0), (i, 1)]);
        let at = all.clone().find(|(i, n)| {
            let (id, _) = self.windows[*i];
            keys[*n](id) == focused
        });
        let on = match (way, self.stacked()) {
            (Way::Next | Way::Previous, _) => {
                let step = if way == Way::Next { 1 } else { 2 * count - 1 };
                let from = at.map(|(i, n)| 2 * i + n);
                let last = if way == Way::Next { 0 } else { 2 * count - 1 };
                let to = from.map_or(last, |from| (from + step) % (2 * count));
                return self.key_of(to / 2, keys[to % 2]);
            }
            (Way::Down, true) => true,
            (Way::Up, true) => false,
            (way, false) if matches!(way, Way::Left | Way::Right) => {
                keynav::reading(way) == Way::Right
            }
            // There is nothing that way: only the first press goes in.
            _ if at.is_some() => return None,
            _ => return self.key_of(0, item_key),
        };
        let (i, kind) = match at {
            Some((i, n)) if on => ((i + 1) % count, keys[n]),
            Some((i, n)) => ((i + count - 1) % count, keys[n]),
            None if on => (0, keys[0]),
            None => (count - 1, keys[0]),
        };
        self.key_of(i, kind)
    }

    fn key_of(&self, at: usize, key: fn(u64) -> String) -> Option<String> {
        self.windows.get(at).map(|(id, _)| key(*id))
    }
}

/// Follows the menu over time: which windows the compositor draws where, and how they fade with it.
#[derive(Default)]
pub struct Follow {
    /// The last one stays while it fades.
    open: Option<Open>,
    scroll: [f32; 2],
    opacity: Ease,
}

impl Follow {
    pub fn follow(&mut self, open: Option<&Open>, now: Instant, still: bool) {
        let Some(open) = open else {
            return self.opacity.go(0.0, now, still);
        };
        if self.open.as_ref().is_none_or(|o| o.id != open.id) {
            self.scroll = [0.0; 2];
        }
        self.open = Some(open.clone());
        self.opacity.go(1.0, now, still);
    }

    /// The menu with this id has been scrolled to here.
    pub fn scrolled(&mut self, id: u32, to: [f32; 2]) {
        if self.open.as_ref().is_some_and(|o| o.id == id) {
            self.scroll = to;
        }
    }

    /// Whether it fades, now that it is this late.
    pub fn moves(&mut self, now: Instant) -> bool {
        let moves = self.opacity.moves(now);
        if !moves && self.opacity.is_at(0.0) {
            self.open = None;
        }
        moves
    }

    pub fn frames(&self, now: Instant) -> Vec<SwitcherThumbnail> {
        let open = self.open.as_ref();
        open.map_or_else(Vec::new, |o| o.frames(self.scroll, self.opacity.value(now)))
    }
}

/// The menu, on a surface as big as its monitor.
pub fn view(open: &Open) -> El {
    let ([x, y, width, height], view) = (open.card(), open.view());
    let list = if open.stacked() { col() } else { row() };
    let list = direction::read(list)
        .key(format!("windows-{}", open.id))
        .size(view.0, view.1)
        .items_start()
        .children(open.windows.iter().map(|(id, title)| window(*id, title)));
    let list = match open.stacked() {
        true => list.scroll(ScrollSpec::default()),
        false => list.scroll_x().scroll_x_wheel(true),
    };
    let id = open.id;
    let list = list.on_scroll_offset_state(move |s: &mut Sheet, at: ScrollPos, tx| {
        tx.live_only();
        s.cmds
            .send(Cmd::Launcher(Do::PreviewsScrolled(id, at.offset)));
    });
    let card = shell::app_menu(&tr("Windows"))
        .key("dock-previews")
        .absolute(x, y)
        .size(width, height)
        .child(list);
    // The pictures fade in the same time.
    shell::fading(card).modal(true, |s: &mut Sheet| {
        s.cmds.send(Cmd::Launcher(Do::ClosePreviews));
    })
}

fn window(id: u64, title: &str) -> El {
    let (width, height) = item();
    let high = shell::look().high_contrast;
    let lit = Color::srgb(if high { 0x4d4d4d } else { 0x535359 });
    let words = shell::line(title, shell::body()).a11y_hidden();
    let beside = CLOSE + GAP;
    let words = row()
        .size(PICTURE.0, title_height())
        .px(beside)
        .items_center()
        .justify_center()
        .child(
            row()
                .max_w(PICTURE.0 - 2.0 * beside)
                .child(words.dir_by_paragraph()),
        );
    let picture = el().size(PICTURE.0, PICTURE.1);
    let item = col()
        .key(item_key(id))
        .role("menuitem")
        .label(title.to_owned())
        .focusable(true)
        .size(width, height)
        .padding(AROUND)
        .gap(GAP)
        .radius(12.0)
        .group_fill(lit)
        .focus_fill(lit)
        .no_focus_ring()
        .child(picture)
        .child(words)
        .on_press(move |s: &mut Sheet| s.cmds.send(Cmd::Launcher(Do::Preview(id))));
    let close = col()
        .key(close_key(id))
        .role("button")
        .label(format!("Close {title}"))
        .focusable(true)
        .size(CLOSE, CLOSE)
        .items_center()
        .justify_center()
        .radius(CLOSE / 2.0)
        .fill(shell::tint(if high { 0.3 } else { 0.15 }))
        .hover_fill(shell::tint(if high { 0.4 } else { 0.25 }))
        .group_opacity(0.0, 1.0)
        .child(symbolic("window-close-symbolic", 16.0, shell::tint(1.0)))
        .on_press(move |s: &mut Sheet| s.cmds.send(Cmd::CloseWindow(id)));
    let left = direction::place(width - AROUND - CLOSE, CLOSE, width);
    let top = height - AROUND - (title_height() + CLOSE) / 2.0;
    // What is placed here is placed on the screen, whichever way the user reads.
    el().key(format!("place-{id}"))
        .dir(Direction::Ltr)
        .size(width, height)
        .hover_group()
        .child(item)
        .child(close.absolute(left, top.floor()))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::zoom::What;

    fn open(side: Side, count: u64) -> Open {
        Open {
            id: 1,
            app: "editor".into(),
            at: Anchor {
                on: Spot::primary((1280.0, 800.0)),
                icon: match side {
                    Side::Beside => [18.0, 360.0, 64.0, 64.0],
                    Side::Left => [1198.0, 360.0, 64.0, 64.0],
                    Side::Below => [608.0, 42.0, 64.0, 64.0],
                    Side::Above => [608.0, 718.0, 64.0, 64.0],
                },
                what: What::Icon(48.0),
                side,
                keyboard: false,
            },
            windows: (1..=count).map(|id| (id, format!("Window {id}"))).collect(),
            overview: false,
        }
    }

    fn places(o: &Open, scroll: [f32; 2]) -> Vec<(u64, i32, i32)> {
        let frames = o.frames(scroll, 1.0).into_iter();
        frames.map(|f| (f.window, f.x, f.y)).collect()
    }

    #[test]
    fn the_menu_opens_toward_the_inside_of_the_screen() {
        let above = open(Side::Above, 2);
        let [x, y, width, height] = above.card();
        assert_eq!((x, width), (359.0, 2.0 * 274.0 + 14.0));
        assert_eq!(y + height, 718.0 - AWAY);
        let (first, top) = (359 + 19, y as i32 + 19);
        assert_eq!(
            places(&above, [0.0; 2]),
            [(1, first, top), (2, first + 274, top)]
        );
        assert_eq!(open(Side::Below, 2).card()[1], 42.0 + 64.0 + AWAY);
        // One below the other beside a dock.
        let beside = open(Side::Beside, 2);
        assert_eq!(beside.card()[0], 18.0 + 64.0 + AWAY);
        let at = places(&beside, [0.0; 2]);
        assert_eq!((at[0].1, at[1].2 - at[0].2), (at[1].1, item().1 as i32));
        let [x, _, width, _] = open(Side::Left, 1).card();
        assert_eq!(x + width, 1198.0 - AWAY);
    }

    #[test]
    fn a_long_menu_scrolls_and_only_whole_pictures_are_drawn() {
        let many = open(Side::Above, 8);
        let [x, _, width, _] = many.card();
        assert_eq!((x, width), (57.0, 1152.0 + 14.0));
        let ids = |scroll| {
            let all = places(&many, [scroll, 0.0]).into_iter();
            all.map(|(id, ..)| id).collect::<Vec<_>>()
        };
        assert_eq!(ids(0.0), [1, 2, 3, 4]);
        assert_eq!(ids(20.0), [2, 3, 4]);
        assert_eq!(ids(8.0 * 274.0 - 1152.0), [5, 6, 7, 8]);
    }

    #[test]
    fn it_is_mirrored_where_people_read_from_the_right() {
        direction::FORCED.set(Some(true));
        let two = open(Side::Above, 2);
        let at = places(&two, [0.0; 2]);
        assert_eq!(at[0].1 - at[1].1, 274);
        // A long one starts at its right end.
        let many = open(Side::Above, 8);
        let at = places(&many, [0.0; 2]);
        assert_eq!(at.iter().map(|a| a.0).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert_eq!(at[0].1 as f32, 57.0 + 7.0 + 1152.0 - 262.0);
        let on = places(&many, [274.0, 0.0]);
        assert_eq!((on[0].0, on[0].1), (2, at[0].1));
        let to = two.step("window-1", Way::Left);
        direction::FORCED.set(None);
        assert_eq!(to.as_deref(), Some("window-2"));
    }

    #[test]
    fn pictures_on_another_monitor_are_counted_from_the_primary_one() {
        let mut there = open(Side::Above, 1);
        let here = places(&there, [0.0; 2])[0];
        there.at.on.at = [1280.0, -100.0];
        assert_eq!(places(&there, [0.0; 2]), [(1, here.1 + 1280, here.2 - 100)]);
    }

    #[test]
    fn keys_go_from_window_to_window_and_tab_to_the_close_buttons() {
        let o = open(Side::Above, 2);
        let to = |from: &str, way| o.step(from, way).unwrap_or_default();
        assert_eq!(to("", Way::Right), "window-1");
        assert_eq!(to("window-1", Way::Right), "window-2");
        assert_eq!(to("window-2", Way::Right), "window-1");
        assert_eq!(to("close-1", Way::Left), "close-2");
        assert_eq!(to("window-1", Way::Next), "close-1");
        assert_eq!(to("close-2", Way::Next), "window-1");
        assert_eq!(to("window-1", Way::Previous), "close-2");
        assert_eq!(to("window-1", Way::Down), "");
        let o = open(Side::Beside, 2);
        assert_eq!(o.step("window-1", Way::Down).as_deref(), Some("window-2"));
        assert_eq!(o.step("window-1", Way::Right), None);
    }

    #[test]
    fn windows_are_listed_in_the_order_they_were_opened_in() {
        let mut all = crate::tests::session().windows;
        all.reverse();
        let own = windows("editor", &all);
        assert_eq!(own, [(1, "One".to_owned()), (2, "Two".to_owned())]);
        assert!(windows("calc", &all).is_empty());
    }

    #[test]
    fn the_pictures_fade_with_the_menu() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let mut f = Follow::default();
        let o = open(Side::Above, 8);
        f.follow(Some(&o), start, false);
        assert!(f.moves(start));
        assert_eq!(f.frames(start)[0].opacity, 0);
        assert_eq!(f.frames(after(50))[0].opacity, 191);
        assert!(!f.moves(after(100)));
        assert_eq!(f.frames(after(100))[0].opacity, 255);
        f.scrolled(1, [274.0, 0.0]);
        assert_eq!(f.frames(after(100))[0].window, 2);
        // Something late about another menu.
        f.scrolled(7, [0.0; 2]);
        assert_eq!(f.frames(after(100))[0].window, 2);
        f.follow(None, after(200), false);
        assert!(f.moves(after(250)));
        assert_eq!(f.frames(after(250))[0].opacity, 64);
        assert!(!f.moves(after(300)));
        assert!(f.frames(after(300)).is_empty());
        // The next one starts at its first window.
        f.follow(Some(&Open { id: 2, ..o }), after(400), true);
        assert_eq!(f.frames(after(400))[0].window, 1);
        assert_eq!(f.frames(after(400))[0].opacity, 255);
    }
}
