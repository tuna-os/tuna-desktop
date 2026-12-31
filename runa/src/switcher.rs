//! Alt+Tab: GNOME's lists of apps and of windows. The compositor has the keys and draws the
//! windows; here is where everything goes, for the surfaces and for the compositor.

use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::shell;
use gio::prelude::*;
use rune::*;
use tuna_shell_control::gsettings::settings;
use tuna_shell_control::{MAX_SWITCHER_THUMBNAILS, SwitcherThumbnail};
use tuna_shell_host::control::ControlClient;
use tuna_shell_host::model::SwitcherWorkspacePolicy;

use crate::core::has;
use crate::direction;
use crate::dock_previews;
use crate::live_settings::watch_and_apply;
use crate::logic::switcher_icon_size;
use crate::popups::Popup;
use crate::session::Session;
use crate::words::tr;

/// How long an app is chosen before its windows show (altTab.js `THUMBNAIL_POPUP_TIME`).
pub const WAIT: Duration = Duration::from_millis(500);
/// A window in the list of windows (`WINDOW_PREVIEW_SIZE`), and its app's icon.
const PREVIEW: f32 = 128.0;
const SMALL_ICON: f32 = 48.0;
/// How wide a window below the list of apps is, and how high at most (`THUMBNAIL_DEFAULT_SIZE`).
const THUMBNAIL: f32 = 256.0;
/// Between the list of apps and the windows below it.
const SPACING: f32 = 24.0;
/// The card's border and padding.
const PADDING: f32 = 13.0;
/// Around the card, for its shadow.
const MARGIN: f32 = 16.0;

/// The lists, while they are up.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Switcher {
    /// A window for each app, and how many its app has. Or every window.
    pub items: Vec<(u64, usize)>,
    pub chosen: Option<u64>,
    /// It lists windows, not apps.
    pub all: bool,
    /// The windows of the chosen app, once they show.
    pub windows: Vec<u64>,
    /// The one of them that is chosen.
    pub window: Option<usize>,
    /// Where the list is, and what is below it. [`Follow`] says so.
    pub list: Card,
    pub strip: Option<Card>,
}

impl Switcher {
    pub fn of(control: &ControlClient) -> Option<Self> {
        let model = control.model();
        model.is_switcher_open().then(|| {
            let items = model.switcher_items().into_iter();
            let chosen = model.switcher_app();
            let all = model.switcher_all_windows();
            Self {
                items: items.map(|id| (id, model.app_window_count(id))).collect(),
                windows: chosen
                    .filter(|_| !all)
                    .map_or_else(Vec::new, |app| model.app_windows(app)),
                chosen,
                all,
                window: model.switcher_window(),
                ..Default::default()
            }
        })
    }

    /// The window that letting go of the keys goes to.
    pub fn selected(&self) -> Option<u64> {
        let window = self.window.and_then(|at| self.windows.get(at));
        window.copied().or(self.chosen)
    }
}

/// Tells which windows the user wants to see, now and whenever that changes.
pub fn watch(tell: impl Fn(SwitcherWorkspacePolicy) + 'static) {
    const KEY: &str = "current-workspace-only";
    let read = |schema| settings(schema).filter(|s| has(s, KEY));
    let apps = read("org.gnome.shell.app-switcher");
    let windows = read("org.gnome.shell.window-switcher");
    let both = [apps.clone(), windows.clone()];
    let tell = Rc::new(move || {
        let usual = SwitcherWorkspacePolicy::default();
        let on = |s: &Option<gio::Settings>, usual| s.as_ref().map_or(usual, |s| s.boolean(KEY));
        tell(SwitcherWorkspacePolicy {
            applications_current_workspace_only: on(
                &apps,
                usual.applications_current_workspace_only,
            ),
            windows_current_workspace_only: on(&windows, usual.windows_current_workspace_only),
        });
    });
    watch_and_apply(both.iter().flatten(), Some(KEY), tell);
    // For their signals, as long as the shell runs.
    std::mem::forget(both);
}

/// Tells whether scroll mode's floating windows are listed apart, now and
/// whenever that changes.
pub fn watch_layers(tell: impl Fn(bool) + 'static) {
    const KEY: &str = "switcher-floating-separately";
    let Some(strip) = settings("org.tuna.shell.strip").filter(|s| has(s, KEY)) else {
        return;
    };
    let read = strip.clone();
    watch_and_apply(
        [&strip],
        Some(KEY),
        Rc::new(move || tell(read.boolean(KEY))),
    );
    // For its signals, as long as the shell runs.
    std::mem::forget(strip);
}

/// A card with a row of things in it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Card {
    /// `[x, y, w, h]` on the screen, without the room for its shadow.
    pub at: [f32; 4],
    /// The size of an item.
    pub item: (f32, f32),
    /// The size of the picture in it.
    pub picture: (f32, f32),
    /// How far the row has gone back to where reading starts, when it is wider than the screen.
    pub scroll: f32,
}

impl Card {
    /// Where the left end of an item is on the screen.
    fn left(&self, item: usize) -> f32 {
        let step = self.item.0 + shell::SWITCHER_GAP;
        let along = PADDING - self.scroll + item as f32 * step;
        self.at[0] + direction::place(along, self.item.0, self.at[2])
    }

    /// The part of the row that is seen.
    fn view(&self) -> f32 {
        self.at[2] - 2.0 * PADDING
    }

    /// The surface it is on.
    pub fn surface(&self) -> [f32; 4] {
        let [x, y, w, h] = self.at;
        [x - MARGIN, y - MARGIN, w + 2.0 * MARGIN, h + 2.0 * MARGIN]
    }

    /// The pictures in the row that are all to be seen, for the compositor.
    fn frames(&self, windows: &[u64], opacity: f32) -> Vec<SwitcherThumbnail> {
        let (width, height) = self.picture;
        let pad = (self.item.0 - width) / 2.0;
        let start = self.at[0] + PADDING;
        let shown = windows.iter().enumerate().filter_map(|(i, window)| {
            let x = self.left(i) + pad;
            (x >= start && x + width <= start + self.view()).then(|| SwitcherThumbnail {
                window: *window,
                x: x as i32,
                y: (self.at[1] + PADDING + pad) as i32,
                width: width as i32,
                height: height as i32,
                opacity: (opacity.clamp(0.0, 1.0) * 255.0).round() as u8,
            })
        });
        shown.take(MAX_SWITCHER_THUMBNAILS).collect()
    }
}

fn row_width(count: usize, item: f32) -> f32 {
    let n = count.max(1) as f32;
    n * item + (n - 1.0) * shell::SWITCHER_GAP
}

/// How far a row goes so that all of `chosen` is seen (`SwitcherList._scrollToLeft` and
/// `_scrollToRight`), from where it was.
fn scrolled(from: f32, chosen: Option<usize>, item: f32, view: f32, row: f32) -> f32 {
    let most = (row - view).max(0.0);
    let Some(at) = chosen else {
        return from.clamp(0.0, most);
    };
    let left = at as f32 * (item + shell::SWITCHER_GAP);
    from.min(left).max(left + item - view).clamp(0.0, most)
}

/// The list in the middle of the screen. `from` is how far it was scrolled.
pub fn list(s: &Switcher, screen: (f32, f32), from: f32) -> Card {
    let line = shell::body().line_height;
    let (item, picture, more) = if s.all {
        let item = PREVIEW + 12.0;
        ((item, item), (PREVIEW, PREVIEW), 12.0 + line)
    } else {
        let icon = switcher_icon_size(s.items.len(), screen.0 as i32) as f32;
        let item = shell::switcher_item_size(icon);
        ((item, item), (icon, icon), 0.0)
    };
    let row = row_width(s.items.len(), item.0);
    let width = (row + 2.0 * PADDING).min(screen.0);
    let height = item.1 + more + 2.0 * PADDING;
    let middle = |room: f32, size: f32| ((room - size) / 2.0).floor();
    let chosen = s.items.iter().position(|(id, _)| Some(*id) == s.chosen);
    Card {
        at: [
            middle(screen.0, width),
            middle(screen.1, height),
            width,
            height,
        ],
        item,
        picture,
        scroll: scrolled(from, chosen, item.0, width - 2.0 * PADDING, row),
    }
}

/// The chosen app's windows, below its icon in `list` and as high as there is room for
/// (altTab.js `vfunc_allocate` and `addClones`).
pub fn strip(s: &Switcher, list: &Card, screen: (f32, f32), from: f32) -> Card {
    // Around a window: 6 for the item, and 2 more.
    let around = 2.0 * 8.0;
    let under = 6.0 + shell::body().line_height;
    let row = row_width(s.windows.len(), THUMBNAIL + around);
    let width = (row + 2.0 * PADDING).min(screen.0);
    let chosen = s.items.iter().position(|(id, _)| Some(*id) == s.chosen);
    let center = list.left(chosen.unwrap_or(0)) + list.item.0 / 2.0;
    let x = (center - width / 2.0).floor();
    let y = list.at[1] + list.at[3] + SPACING;
    let more = around + under + 2.0 * PADDING;
    let frame = (screen.1 - y - more).clamp(1.0, THUMBNAIL);
    let item = THUMBNAIL + around;
    Card {
        at: [x.min(screen.0 - width).max(0.0), y, width, frame + more],
        item: (item, frame + around + under),
        picture: (THUMBNAIL, frame),
        scroll: scrolled(from, s.window, item, width - 2.0 * PADDING, row),
    }
}

/// Something that goes from one number to another in GNOME's 100 ms, slowing down.
#[derive(Clone, Copy, Debug, Default)]
pub struct Ease {
    from: f32,
    to: f32,
    since: Option<Instant>,
}

impl Ease {
    fn at(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            since: None,
        }
    }

    /// Whether it ends, or has ended, here.
    pub fn is_at(&self, value: f32) -> bool {
        self.to == value
    }

    pub fn value(&self, now: Instant) -> f32 {
        let Some(since) = self.since else {
            return self.to;
        };
        let part = now.saturating_duration_since(since).as_secs_f32() / shell::time(shell::FADE);
        let left = 1.0 - part.min(1.0);
        self.to + (self.from - self.to) * left * left
    }

    pub fn go(&mut self, to: f32, now: Instant, still: bool) {
        if to != self.to {
            let from = self.value(now);
            let since = (!still).then_some(now);
            *self = Self { from, to, since };
        }
    }

    pub fn moves(&mut self, now: Instant) -> bool {
        let over = |since: Instant| now.saturating_duration_since(since).as_secs_f32();
        if self
            .since
            .is_some_and(|since| over(since) >= shell::time(shell::FADE))
        {
            self.since = None;
        }
        self.since.is_some()
    }
}

/// A row of windows that comes, goes and scrolls.
struct Pictures {
    windows: Vec<u64>,
    card: Card,
    opacity: Ease,
    scroll: Ease,
}

impl Pictures {
    fn frames(&self, now: Instant) -> Vec<SwitcherThumbnail> {
        let card = Card {
            scroll: self.scroll.value(now),
            ..self.card.clone()
        };
        card.frames(&self.windows, self.opacity.value(now))
    }
}

/// Follows the switcher over time: when the windows of an app show, and what the compositor draws
/// where. The surfaces fade in the same time.
#[derive(Default)]
pub struct Follow {
    /// The app that is chosen, and since when.
    since: Option<(u64, Instant)>,
    /// How far the list and what is below it are scrolled.
    scrolls: (f32, f32),
    pictures: Option<Pictures>,
    /// The menu of the dock whose windows are drawn while the switcher's aren't.
    pub dock: dock_previews::Follow,
    sent: Vec<SwitcherThumbnail>,
}

impl Follow {
    /// Leaves out of the switcher the windows that don't show yet, and says where the rest goes.
    /// Returns how long until the windows show, if they will.
    pub fn follow(&mut self, s: &mut Session, now: Instant) -> Option<Duration> {
        let (screen, still) = (s.screen, s.look.still);
        if s.locked {
            // The compositor has let go of them itself.
            *self = Self::default();
            return None;
        }
        self.dock.follow(s.launcher.previews.as_ref(), now, still);
        let Some(switcher) = &mut s.switcher else {
            self.since = None;
            self.scrolls = (0.0, 0.0);
            self.picture(None, now, still);
            return None;
        };
        if self.since.map(|(app, _)| app) != switcher.chosen {
            self.since = switcher.chosen.map(|app| (app, now));
        }
        let since = self.since.map_or(now, |(_, since)| since);
        let left = WAIT.saturating_sub(now.saturating_duration_since(since));
        let several = switcher.windows.len() > 1;
        if switcher.window.is_none() && !(several && left.is_zero()) {
            switcher.windows.clear();
        }
        let card = list(switcher, screen, self.scrolls.0);
        let below =
            (!switcher.windows.is_empty()).then(|| strip(switcher, &card, screen, self.scrolls.1));
        self.scrolls = (card.scroll, below.as_ref().map_or(0.0, |c| c.scroll));
        let wanted = if switcher.all {
            // They come with their list, which is there at once.
            let windows = switcher.items.iter().map(|(id, _)| *id).collect();
            Some((windows, card.clone(), 1.0))
        } else {
            let below = below.clone();
            below.map(|below| (switcher.windows.clone(), below, 0.0))
        };
        (switcher.list, switcher.strip) = (card, below);
        self.picture(wanted, now, still);
        (several && switcher.windows.is_empty()).then_some(left)
    }

    /// Goes on to these windows, which come in from this opacity, or to none.
    fn picture(&mut self, wanted: Option<(Vec<u64>, Card, f32)>, now: Instant, still: bool) {
        match (wanted, &mut self.pictures) {
            (Some((windows, card, _)), Some(p)) if p.windows == windows => {
                p.opacity.go(1.0, now, still);
                p.scroll.go(card.scroll, now, still);
                p.card = card;
            }
            (Some((windows, card, from)), pictures) => {
                let mut opacity = Ease::at(from);
                opacity.go(1.0, now, still);
                *pictures = Some(Pictures {
                    windows,
                    opacity,
                    scroll: Ease::at(card.scroll),
                    card,
                });
            }
            (None, Some(p)) => p.opacity.go(0.0, now, still),
            (None, None) => {}
        }
    }

    /// Whether anything moves, now that it is this late.
    pub fn moves(&mut self, now: Instant) -> bool {
        let docks = self.dock.moves(now);
        let Some(p) = &mut self.pictures else {
            return docks;
        };
        // Both, as this also ends them.
        let moves = p.opacity.moves(now) | p.scroll.moves(now);
        if !moves && p.opacity.to == 0.0 {
            self.pictures = None;
        }
        moves || docks
    }

    /// The windows to draw now.
    fn frames(&self, now: Instant) -> Vec<SwitcherThumbnail> {
        match &self.pictures {
            Some(pictures) => pictures.frames(now),
            None => self.dock.frames(now),
        }
    }

    /// Tells the compositor which windows to draw where, when that has changed.
    pub fn send(&mut self, control: &mut ControlClient, now: Instant) {
        let frames = self.frames(now);
        if frames != self.sent && control.set_switcher_thumbnails(frames.clone()).is_ok() {
            self.sent = frames;
        }
    }
}

/// What an app is called: its name, or its id when it isn't installed.
fn app_name(s: &Session, window: u64) -> &str {
    let id = s.window(window).and_then(|w| w.app.as_deref());
    let id = id.unwrap_or_default();
    s.app(id).map_or(id, |app| &app.name)
}

fn title(s: &Session, window: u64) -> &str {
    s.window(window).map_or("", |w| &w.title)
}

/// What is chosen, and what to say of it. Two windows can have the same title.
pub fn words(s: &Session) -> Option<(u64, bool, String)> {
    let switcher = s.switcher.as_ref()?;
    let window = switcher.selected()?;
    let one = switcher.all || switcher.window.is_some();
    let words = match one {
        true => title(s, window),
        false => app_name(s, window),
    };
    (!words.is_empty()).then(|| (window, one, words.to_owned()))
}

/// A card with room for its shadow, that comes and goes in this way.
fn card(p: &Popup, look: fn() -> El, at: &Card, moving: fn(El) -> El, content: El) -> El {
    let [_, _, width, height] = at.at;
    let page = direction::read(el().w_full().h_full().padding(MARGIN));
    if !p.shown {
        return page;
    }
    let card = look()
        .size(width, height)
        .label(tr("Windows"))
        .child(content);
    page.child(moving(card.key("switcher")))
}

/// The apps or windows to choose from.
pub fn view(p: &Popup, cx: &mut Cx<Popup>) -> El {
    shell::focus_ring(cx);
    let s = &*p.session;
    let Some(switcher) = &s.switcher else {
        return el();
    };
    let at = &switcher.list;
    let items = switcher.items.iter().map(|(id, windows)| {
        let on = Some(*id) == switcher.chosen;
        let key = format!("switch-{id}");
        if switcher.all {
            return shell::switcher_window(&key, title(s, *id), at.picture, None, on);
        }
        let name = app_name(s, *id);
        let icon = app_icon(s, *id);
        let item = shell::switcher_item(&key, name, name, icon, at.picture.0, on);
        let arrow = (*windows > 1).then(|| shell::switcher_arrow(at.item.0, on));
        el().size(at.item.0, at.item.1).child(item).children(arrow)
    });
    // The arrows are below the apps.
    let height = if switcher.all {
        at.item.1
    } else {
        at.item.1 + 12.0
    };
    let row = shell::switcher_row((at.view(), height), direction::along(at.scroll), items);
    if !switcher.all {
        return card(p, shell::switcher, at, shell::fading_out, row);
    }
    let words = switcher.chosen.map_or("", |id| title(s, id));
    let words = shell::switcher_title(words, at.view());
    let content = col().gap(12.0).child(row).child(words);
    card(p, shell::switcher, at, shell::fading_out, content)
}

fn app_icon(s: &Session, window: u64) -> Option<&Pixels> {
    let id = s.window(window).and_then(|w| w.app.as_deref());
    s.icon(id.and_then(|id| s.app(id)))
}

/// The icons over the windows of the list, which the compositor draws between the two.
pub fn icons(p: &Popup, _: &mut Cx<Popup>) -> El {
    let s = &*p.session;
    let shown = s.switcher.as_ref().filter(|s| s.all && p.shown);
    let Some(switcher) = shown else {
        return el();
    };
    let at = &switcher.list;
    let corner = 6.0 + PREVIEW - SMALL_ICON;
    let items = switcher.items.iter().map(|(id, _)| {
        let icon = shell::app_icon(app_icon(s, *id), SMALL_ICON);
        let item = el().size(at.item.0, at.item.1);
        item.child(icon.absolute(corner, corner))
    });
    let row = shell::switcher_row((at.view(), at.item.1), direction::along(at.scroll), items);
    let page = direction::read(el().w_full().h_full().a11y_hidden());
    let row = row
        .key("icons")
        .absolute(MARGIN + PADDING, MARGIN + PADDING);
    page.child(shell::fading_out(row))
}

/// The windows of the chosen app.
pub fn windows(p: &Popup, cx: &mut Cx<Popup>) -> El {
    shell::focus_ring(cx);
    let s = &*p.session;
    let Some((switcher, at)) = s
        .switcher
        .as_ref()
        .and_then(|s| Some((s, s.strip.as_ref()?)))
    else {
        return el();
    };
    let items = switcher.windows.iter().enumerate().map(|(i, id)| {
        let title = title(s, *id);
        let on = Some(i) == switcher.window;
        let key = format!("window-{id}");
        shell::switcher_window(&key, title, at.picture, Some(title), on)
    });
    let row = shell::switcher_row((at.view(), at.item.1), direction::along(at.scroll), items);
    card(p, shell::switcher, at, shell::fading, row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Window;

    const SCREEN: (f32, f32) = (1280.0, 800.0);

    /// Two windows of a mail program and `more` of others, with the first one chosen.
    fn session(more: u64) -> Session {
        let window = |id: u64| Window {
            id,
            title: format!("Window {id}"),
            app: Some(if id <= 2 {
                "mail".into()
            } else {
                format!("app{id}")
            }),
            focused: false,
        };
        let others = (3..3 + more).map(|id| (id, 1));
        let mut s = Session {
            screen: SCREEN,
            windows: (1..3 + more).map(window).collect(),
            ..Session::default()
        };
        s.switcher = Some(Switcher {
            items: [(1, 2)].into_iter().chain(others).collect(),
            chosen: Some(1),
            windows: vec![1, 2],
            ..Switcher::default()
        });
        s
    }

    fn after(at: Instant, ms: u64) -> Instant {
        at + Duration::from_millis(ms)
    }

    fn shown(s: &Session) -> &[u64] {
        &s.switcher.as_ref().unwrap().windows
    }

    #[test]
    fn another_window_of_the_same_title_is_something_new_to_say() {
        let mut s = session(1);
        s.windows.iter_mut().for_each(|w| w.title = "Inbox".into());
        let mut said = |window| {
            s.switcher.as_mut().unwrap().window = window;
            words(&s).unwrap()
        };
        assert_eq!(said(Some(0)).2, "Inbox");
        assert_eq!(said(Some(1)).2, "Inbox");
        assert_ne!(said(Some(0)), said(Some(1)));
        // Its app's name is said again on the way back.
        assert_ne!(said(None), said(Some(0)));
    }

    #[test]
    fn the_windows_of_an_app_come_after_half_a_second() {
        let start = Instant::now();
        let mut f = Follow::default();
        let mut s = session(1);
        assert_eq!(f.follow(&mut s, start), Some(WAIT));
        assert!(shown(&s).is_empty() && f.frames(start).is_empty());

        let mut s = session(1);
        let then = after(start, 500);
        assert_eq!(f.follow(&mut s, then), None);
        assert_eq!(shown(&s), [1, 2]);
        // They come in, slowing down.
        assert!(f.moves(then));
        let opacity = |f: &Follow, at| f.frames(at)[0].opacity;
        assert_eq!(opacity(&f, then), 0);
        assert_eq!(opacity(&f, after(start, 550)), 191);
        assert!(!f.moves(after(start, 600)));
        assert_eq!(opacity(&f, after(start, 600)), 255);

        // Another app waits again, while they go.
        let mut s = session(1);
        s.switcher.as_mut().unwrap().chosen = Some(3);
        s.switcher.as_mut().unwrap().windows = vec![3];
        assert_eq!(f.follow(&mut s, after(start, 700)), None);
        assert!(shown(&s).is_empty());
        assert_eq!(opacity(&f, after(start, 750)), 64);
        assert!(!f.moves(after(start, 800)));
        assert!(f.frames(after(start, 800)).is_empty());
    }

    #[test]
    fn a_chosen_window_shows_at_once() {
        let mut f = Follow::default();
        let mut s = session(0);
        s.switcher.as_mut().unwrap().window = Some(1);
        s.look.still = true;
        let now = Instant::now();
        assert_eq!(f.follow(&mut s, now), None);
        assert_eq!(shown(&s), [1, 2]);
        assert!(!f.moves(now), "nothing moves for who wants that");
        assert_eq!(f.frames(now)[1].opacity, 255);
        assert_eq!(s.switcher.as_ref().unwrap().selected(), Some(2));
        assert_eq!(words(&s).unwrap().2, "Window 2");
        s.locked = true;
        f.follow(&mut s, now);
        assert!(f.frames(now).is_empty());
    }

    /// As the GTK shell has it at this size: the list ends at 476 and the windows start at 500.
    #[test]
    fn windows_go_below_their_app() {
        let s = session(2);
        let s = s.switcher.as_ref().unwrap();
        let list = list(s, SCREEN, 0.0);
        assert_eq!(list.at[2], 3.0 * 127.0 + 2.0 * 12.0 + 26.0);
        assert_eq!(list.at[1] + list.at[3], 476.0);
        let below = strip(s, &list, SCREEN, 0.0);
        assert_eq!(below.at[1], 500.0);
        assert_eq!(below.at[1] + below.at[3], 800.0);
        assert!(below.picture.1 < 256.0);
        assert_eq!(below.at[0] + below.at[2] / 2.0, list.left(0) + 63.5 - 0.5);
        let frames = below.frames(&s.windows, 1.0);
        assert_eq!(frames.len(), 2);
        assert_eq!((frames[0].width, frames[0].y), (256, 521));
        assert_eq!(frames[1].x - frames[0].x, 272 + 12);
        // With room to spare they are as high as GNOME's.
        let below = strip(s, &list, (1280.0, 1440.0), 0.0);
        assert_eq!(below.picture, (256.0, 256.0));
    }

    #[test]
    fn rows_wider_than_the_screen_go_to_what_is_chosen() {
        let mut s = session(0).switcher.unwrap();
        s.windows = (1..=6).collect();
        s.window = Some(0);
        let list = list(&s, SCREEN, 0.0);
        let at = strip(&s, &list, SCREEN, 0.0);
        assert_eq!((at.at[0], at.at[2], at.scroll), (0.0, 1280.0, 0.0));
        assert_eq!(at.frames(&s.windows, 1.0).len(), 4);
        s.window = Some(5);
        let end = strip(&s, &list, SCREEN, at.scroll);
        assert_eq!(end.scroll, 6.0 * 284.0 - 12.0 - 1254.0);
        assert_eq!(end.frames(&s.windows, 1.0).last().unwrap().window, 6);
        // It stays there as long as what is chosen is seen.
        s.window = Some(3);
        assert_eq!(strip(&s, &list, SCREEN, end.scroll).scroll, end.scroll);
    }

    #[test]
    fn a_list_of_windows_has_their_pictures() {
        let mut s = session(1);
        let switcher = s.switcher.as_mut().unwrap();
        switcher.all = true;
        switcher.items = vec![(1, 1), (2, 1), (3, 1)];
        switcher.windows.clear();
        assert_eq!(words(&s).unwrap().2, "Window 1");
        let mut f = Follow::default();
        let now = Instant::now();
        assert_eq!(f.follow(&mut s, now), None);
        let frames = f.frames(now);
        assert_eq!(frames.len(), 3);
        assert_eq!((frames[0].width, frames[0].height), (128, 128));
        assert_eq!(frames[0].opacity, 255, "they are there with their list");
        // The compositor fades them with it.
        s.switcher = None;
        f.follow(&mut s, now);
        assert!(f.moves(after(now, 50)));
        assert_eq!(f.frames(after(now, 50))[0].opacity, 64);
    }

    #[test]
    fn many_apps_get_smaller_icons() {
        let s = session(11).switcher.unwrap();
        let list = list(&s, SCREEN, 0.0);
        assert_eq!(list.picture.0, 48.0);
        assert!(list.at[2] <= SCREEN.0);
    }
}
