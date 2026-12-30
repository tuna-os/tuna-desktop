//! Notifications: what is known of each, how they are grouped, and the date menu's list of them
//! with the media players on top. A banner is in `banner.rs`.
//!
//! What they say is private: nothing in here can be printed by accident, and nothing is logged.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::ops::Range;

use adw::icon::symbolic;
use adw::shell;
use rune::edit::Key;
use rune::*;

use crate::dates::ago;
use crate::lock_notifications::MediaAction;
use crate::panel::MenuState;
use crate::session::{Cmd, Same, Session};
use crate::words::{ptr, tr};

/// An icon another program asked for, once it is loaded.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Icon {
    #[default]
    Missing,
    /// The name of a symbolic icon.
    Symbolic(String),
    Picture(Same<Pixels>),
}

/// Text with parts in other styles.
#[derive(Clone, Default, PartialEq)]
pub struct Styled {
    pub text: String,
    pub marks: Vec<Mark>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub range: Range<usize>,
    pub style: Style,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Style {
    Bold,
    Italic,
    Underline,
    /// Its address.
    Link(String),
}

impl Styled {
    /// Reads the markup that `Notification::body_pango` writes: these four tags, always closed.
    pub fn read(markup: &str) -> Self {
        let mut styled = Self::default();
        let mut open: Vec<(usize, Style)> = Vec::new();
        let mut rest = markup;
        while let Some(at) = rest.find('<') {
            styled.text.push_str(&unescape(&rest[..at]));
            let Some((tag, after)) = rest[at + 1..].split_once('>') else {
                break;
            };
            rest = after;
            let style = match tag {
                "b" => Style::Bold,
                "i" => Style::Italic,
                "u" => Style::Underline,
                _ if tag.starts_with('/') => {
                    if let Some((start, style)) = open.pop()
                        && start < styled.text.len()
                    {
                        let range = start..styled.text.len();
                        styled.marks.push(Mark { range, style });
                    }
                    continue;
                }
                link => {
                    let address = link.strip_prefix("a href=\"").unwrap_or_default();
                    Style::Link(unescape(address.trim_end_matches('"')))
                }
            };
            open.push((styled.text.len(), style));
        }
        styled.text.push_str(&unescape(rest));
        styled
    }

    /// The text, at most `lines` lines of it. Its links open when `live`.
    pub fn draw<S: Sends>(&self, lines: usize, live: bool) -> El {
        let link_color = Color::srgb(0x99c1f1);
        let mut spans = Vec::new();
        let mut links = Vec::new();
        for Mark { range, style } in &self.marks {
            let span = Span::new(range.start, range.end);
            spans.push(match style {
                Style::Bold => span.bold(),
                Style::Italic => span.italic(),
                Style::Underline => span.underline(Color::WHITE),
                Style::Link(address) => {
                    links.push(Link::new(range.clone(), address.clone()).href(address.clone()));
                    span.color(link_color).underline(link_color)
                }
            });
        }
        let text = shell::message_text(self.text.clone(), spans, lines);
        if !live || links.is_empty() {
            return text;
        }
        let text = links.into_iter().fold(text, El::link);
        text.on_link(|s: &mut S, address: &str, tx| s.open_link(address, tx))
    }
}

/// The state of a surface that shows notifications.
pub trait Sends: 'static {
    fn send(&self, cmd: Cmd);

    fn open_link(&mut self, address: &str, _: &mut Tx) {
        self.send(Cmd::OpenLink(address.into()));
    }
}

impl Sends for MenuState {
    fn send(&self, cmd: Cmd) {
        self.cmds.send(cmd);
    }

    fn open_link(&mut self, address: &str, tx: &mut Tx) {
        self.send(Cmd::OpenLink(address.into()));
        self.close(tx);
    }
}

fn unescape(text: &str) -> String {
    // Last, as it is what the others are written with.
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

/// A notification, as a banner or in the date menu's list.
#[derive(Clone, Default, PartialEq)]
pub struct Notice {
    pub id: u64,
    pub app: String,
    /// The app's.
    pub icon: Icon,
    /// What it is grouped by: its app, and the conversation it belongs to.
    pub source: String,
    pub thread: Option<String>,
    /// Its own picture.
    pub picture: Icon,
    pub title: String,
    pub body: Styled,
    pub received: u64,
    /// `(key, label)`, without the default action and the reply.
    pub actions: Vec<(String, String)>,
    /// Those of them that can still be used in the list.
    pub listed: Vec<(String, String)>,
    pub has_default: bool,
    /// It can be answered in place: `(key, label)` of the button for that.
    pub reply: Option<(String, String)>,
    /// Its banner shows all of it at once.
    pub expanded: bool,
}

impl fmt::Debug for Notice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Notice({})", self.id)
    }
}

/// A media player that can play.
#[derive(Clone, Default, PartialEq)]
pub struct Player {
    /// Its name on the bus.
    pub id: String,
    pub app: String,
    pub icon: Icon,
    pub title: String,
    pub artists: String,
    pub cover: Icon,
    pub playing: bool,
    pub previous: bool,
    pub next: bool,
}

impl fmt::Debug for Player {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Player({})", self.id)
    }
}

/// Notifications shown as one until they are opened.
pub struct Group<'a> {
    /// Which it is, for as long as it is there.
    pub key: String,
    /// It is one conversation of an app, rather than all it has sent.
    pub conversation: bool,
    /// The newest first.
    pub notices: Vec<&'a Notice>,
}

/// One group for each app, and one for each conversation of two or more, by their newest.
pub fn groups(newest_first: &[Notice]) -> Vec<Group<'_>> {
    let same = |a: &Notice, b: &Notice| a.source == b.source && a.thread == b.thread;
    let mut groups: Vec<Group> = Vec::new();
    for n in newest_first {
        let listed = newest_first.iter().filter(|other| same(n, other)).count();
        let conversation = n.thread.as_ref().filter(|_| listed > 1);
        let key = match conversation {
            Some(thread) => format!("{}\n{thread}", n.source),
            None => n.source.clone(),
        };
        match groups.iter_mut().find(|g| g.key == key) {
            Some(group) => group.notices.push(n),
            None => groups.push(Group {
                key,
                conversation: conversation.is_some(),
                notices: vec![n],
            }),
        }
    }
    groups
}

fn now() -> u64 {
    jiff::Timestamp::now().as_second().max(0) as u64
}

/// The app's icon, before its name.
fn source_icon(icon: &Icon) -> Option<El> {
    match icon {
        Icon::Missing => None,
        Icon::Symbolic(name) => Some(symbolic(name, 16.0, shell::secondary())),
        Icon::Picture(picture) => Some(shell::app_icon(Some(picture), 16.0)),
    }
}

/// What a notification says, for its card in the menu and its banner.
pub fn message<'a>(n: &'a Notice, time: &'a str) -> shell::Message<'a> {
    shell::Message {
        source: &n.app,
        icon: source_icon(&n.icon),
        time,
        picture: match &n.picture {
            Icon::Missing => None,
            Icon::Symbolic(name) => Some(shell::message_icon(name)),
            Icon::Picture(picture) => Some(shell::app_icon(Some(picture), 48.0)),
        },
        title: &n.title,
        ..Default::default()
    }
}

/// How many lines of its text an open message shows.
const LINES: usize = 6;

/// The text of a notification, one line of it or as much as fits. `told` hears how high the whole
/// is.
pub fn text<S: Sends>(n: &Notice, open: bool, high: f32, told: fn(&mut S, u64, f32)) -> El {
    let id = n.id;
    let all = n.body.draw::<S>(LINES, true);
    // A scroll moves the text every frame, which reports its layout; only a new height is news.
    let all = all
        .key(format!("text-{id}"))
        .on_layout_tx(move |s: &mut S, [_, _, _, now], tx| {
            if (now - high).abs() < 0.5 {
                tx.live_only();
            } else {
                told(s, id, now);
            }
        });
    shell::expanding_text(n.body.draw::<S>(1, true), all, open, high)
}

/// Whether text this high is more than a line.
pub fn long(high: f32) -> bool {
    high > shell::body().line_height * 1.5
}

/// The button that shows all of a notification, which keeps its place when there is no more to
/// see: `more`. A banner's is `seen` only under the pointer, but is there without it too.
pub fn expander(key: &str, open: bool, more: bool, seen: bool, press: impl FnOnce(El) -> El) -> El {
    if !more && !open {
        return el().size(28.0, 28.0);
    }
    let label = if open { "Collapse" } else { "Expand" };
    let arrow = match seen {
        true => shell::message_button(key, label, "notification-expand-symbolic"),
        false => shell::message_button_unseen(key, label),
    };
    shell::expanding_arrow(press(arrow.expanded(open)), open)
}

/// How long ago a notification came.
pub fn age(n: &Notice) -> String {
    ago(now(), n.received)
}

/// The date menu's column of messages.
pub fn list(m: &MenuState) -> El {
    let s = &*m.session;
    let some = !s.notices.is_empty();
    let clear = shell::text_button("clear", &tr("Clear"), some)
        // GNOME 51's accessible name; the drawn text stays "Clear".
        .label(ptr("action", "Clear all notifications"))
        .on_press(|m: &mut MenuState| m.cmds.send(Cmd::ClearNotices));
    let controls = row().px(12.0).pt(12.0).pb(9.0).child(clear);
    let list = if some || !s.players.is_empty() {
        let players = s.players.iter().map(|p| player(m, p).mb(12.0));
        let groups = groups(&s.notices);
        let groups = groups.iter().map(|g| group(m, g).mb(12.0));
        let list = col().grow(1.0).min_h(0.0).pr(12.0);
        shell::scrolling(list.children(players).children(groups), "notices", 12.0)
    } else {
        // In the middle of the whole column, as if Clear weren't there.
        shell::placeholder("no-notifications-symbolic", &tr("No Notifications")).pt(49.0)
    };
    col().w(425.0).h_full().child(list).child(controls)
}

fn group(m: &MenuState, g: &Group) -> El {
    let newest = g.notices[0];
    let count = g.notices.len();
    if count == 1 {
        return card(m, newest);
    }
    let name = match g.conversation {
        true => format!("{}: {}", newest.app, newest.title),
        false => newest.app.clone(),
    };
    let number = g.conversation.then(|| shell::message_count(count));
    let place = col().key(format!("place-{}", g.key)).w_full();
    if !m.open_groups.contains(&g.key) {
        return place
            .child(stack(m, g, &name, number))
            .child(shell::group_place(false, None));
    }
    let key = g.key.clone();
    let collapse = shell::message_button(
        &format!("collapse-{}", newest.id),
        "Collapse",
        "group-collapse-symbolic",
    )
    .on_press(move |m: &mut MenuState| _ = m.open_groups.remove(&key));
    let cards = g.notices.iter().map(|n| card(m, n));
    place
        .role("group")
        .label(name)
        .w_full()
        .child(shell::message_group(
            &newest.app,
            number.into_iter().chain([collapse]),
        ))
        .child(shell::group_place(true, cards))
}

/// A closed group: one button that opens it.
fn stack(m: &MenuState, g: &Group, name: &str, number: Option<El>) -> El {
    let newest = g.notices[0];
    let ids: Vec<u64> = g.notices.iter().map(|n| n.id).collect();
    let close = closing(newest.id, ids.clone());
    let time = age(newest);
    let mut message = message(newest, &time);
    // It opens the group with its first message open.
    let (key, id) = (g.key.clone(), newest.id);
    let more = !newest.listed.is_empty() || long(m.high(id));
    let expand = expander(&format!("expand-{id}"), false, more, true, |e| {
        e.on_press(move |m: &mut MenuState, tx: &mut Tx| {
            m.open_groups.insert(key.clone());
            m.open_notices.insert(id);
            tx.animated();
        })
    });
    message.buttons = [expand].into_iter().chain(number).chain([close]).collect();
    message.body = body(m, newest, false).map(El::inert);
    let top = shell::message(message).radius(shell::MESSAGE_RADIUS);
    let count = ids.len() as u64;
    let said = match count {
        1 => "1 notification".to_owned(),
        n => format!("{n} notifications"),
    };
    let key = g.key.clone();
    shell::message_stack(top, g.notices.len())
        .key(format!("stack-{}", newest.id))
        .role("button")
        .label(name.to_owned())
        .description(format!("{said}, {}", spoken(newest)))
        .expanded(false)
        .focusable(true)
        .on_press(move |m: &mut MenuState| _ = m.open_groups.insert(key.clone()))
        .on_key(move |m: &mut MenuState, key, _| closes(m, key, &ids))
}

fn body(m: &MenuState, n: &Notice, open: bool) -> Option<El> {
    let told = |m: &mut MenuState, id, high| _ = m.heights.insert(id, high);
    let some = !n.body.text.is_empty();
    some.then(|| text(n, open, m.high(n.id), told))
}

fn spoken(n: &Notice) -> String {
    match n.body.text.is_empty() {
        true => n.title.clone(),
        false => format!("{}: {}", n.title, n.body.text),
    }
}

fn closing(id: u64, ids: Vec<u64>) -> El {
    shell::message_button(
        &format!("close-{id}"),
        &tr("Close"),
        "window-close-symbolic",
    )
    .on_press(move |m: &mut MenuState| ids.iter().for_each(|id| m.send(Cmd::Dismiss(*id))))
}

/// Delete and Backspace close the message that the keyboard is on.
fn closes(m: &MenuState, key: &KeyEvent, ids: &[u64]) -> bool {
    let plain = key.mods == Default::default();
    let close = plain && matches!(key.key, Key::Delete | Key::Backspace);
    if close {
        ids.iter().for_each(|id| m.send(Cmd::Dismiss(*id)));
    }
    close
}

fn card(m: &MenuState, n: &Notice) -> El {
    let id = n.id;
    let time = age(n);
    let mut message = message(n, &time);
    let open = m.open_notices.contains(&id);
    let more = !n.listed.is_empty() || long(m.high(id));
    let expand = expander(&format!("expand-{id}"), open, more, true, |e| {
        e.on_press(move |m: &mut MenuState, tx: &mut Tx| {
            if !m.open_notices.remove(&id) {
                m.open_notices.insert(id);
            }
            tx.animated();
        })
    });
    message.buttons = vec![expand, closing(id, vec![id])];
    message.body = body(m, n, open);
    let actions = n.listed.iter().take(3).map(|(action, name)| {
        let button = shell::message_action(&format!("does-{id}-{action}"), name, true).shrink();
        let action = action.clone();
        button.on_press(move |m: &mut MenuState| m.send(Cmd::Invoke(id, action.clone())))
    });
    let actions = row().w_full().gap(6.0).children(actions);
    let actions = (!n.listed.is_empty()).then(|| shell::expanding_rows(actions, open));
    let card = shell::message(message)
        .children(actions)
        .radius(shell::MESSAGE_RADIUS)
        .key(format!("notice-{id}"))
        .label(n.title.clone())
        .description(n.body.text.clone())
        .focusable(true)
        .on_key(move |m: &mut MenuState, key, _| closes(m, key, &[id]));
    let card = shell::message_coming(card);
    let used = match n.has_default {
        true => Cmd::Invoke(id, "default".into()),
        false => Cmd::Activate(id),
    };
    m.does(card.role("button"), used)
}

fn player(m: &MenuState, p: &Player) -> El {
    let button = |name: &str, label: &str, icon: &str, enabled, action| {
        let id = p.id.clone();
        let key = format!("{name}-{id}");
        shell::message_control(&key, label, icon, enabled).on_press(move |m: &mut MenuState| {
            m.send(Cmd::Media(id.clone(), action));
        })
    };
    let (label, icon) = match p.playing {
        true => ("Pause", "media-playback-pause-symbolic"),
        false => ("Play", "media-playback-start-symbolic"),
    };
    use MediaAction::{Next, PlayPause, Previous};
    let controls = row()
        .child(button(
            "previous",
            "Previous",
            "media-skip-backward-symbolic",
            p.previous,
            Previous,
        ))
        .child(button("play", label, icon, true, PlayPause))
        .child(button(
            "next",
            "Next",
            "media-skip-forward-symbolic",
            p.next,
            Next,
        ));
    let artists = shell::message_text(p.artists.clone(), Vec::new(), 1);
    let card = shell::message(shell::Message {
        source: &p.app,
        icon: source_icon(&p.icon),
        picture: Some(shell::message_cover(match &p.cover {
            Icon::Picture(cover) => Some(cover),
            _ => None,
        })),
        title: &p.title,
        body: Some(artists),
        end: Some(controls),
        ..Default::default()
    });
    let card = card
        .radius(shell::MESSAGE_RADIUS)
        .key(format!("player-{}", p.id))
        .role("button")
        .label(p.title.clone())
        .description(p.artists.clone())
        .focusable(true);
    m.does(card, Cmd::RaisePlayer(p.id.clone()))
}

/// The notifications that are still there, of those that were open.
pub fn still_there(s: &Session, open: &mut HashSet<u64>, heights: &mut HashMap<u64, f32>) {
    let there = |id: &u64| s.notices.iter().any(|n| n.id == *id);
    open.retain(there);
    heights.retain(|id, _| there(id));
}

/// The groups that are still there, of those that were open.
pub fn still_open(s: &Session, open: &mut HashSet<String>) {
    if !open.is_empty() {
        let groups = groups(&s.notices);
        open.retain(|key| groups.iter().any(|g| g.key == *key && g.notices.len() > 1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_becomes_styles() {
        let read = Styled::read(
            "a &lt;b&gt; <b>bold <i>both</i></b> <a href=\"https://x.org/?a&amp;b\">link</a> &amp;lt;",
        );
        assert_eq!(read.text, "a <b> bold both link &lt;");
        let marks: Vec<_> = read
            .marks
            .iter()
            .map(|m| (&read.text[m.range.clone()], m.style.clone()))
            .collect();
        assert_eq!(
            marks,
            [
                ("both", Style::Italic),
                ("bold both", Style::Bold),
                ("link", Style::Link("https://x.org/?a&b".into())),
            ]
        );
        // What the service lets through is all that arrives here.
        for odd in ["<b", "<b>", "</b>", "<b></b>", "<", ">"] {
            assert!(Styled::read(odd).marks.is_empty(), "{odd}");
        }
    }

    fn from(id: u64, source: &str, thread: Option<&str>) -> Notice {
        Notice {
            id,
            source: source.into(),
            thread: thread.map(Into::into),
            ..Default::default()
        }
    }

    #[test]
    fn notifications_group_by_app_and_conversation() {
        let all = [
            from(6, "chat", Some("room")),
            from(5, "mail", None),
            from(4, "chat", Some("alone")),
            from(3, "chat", Some("room")),
            from(2, "chat", None),
            from(1, "mail", None),
        ];
        let ids: Vec<Vec<u64>> = groups(&all)
            .iter()
            .map(|g| g.notices.iter().map(|n| n.id).collect())
            .collect();
        assert_eq!(ids, [vec![6, 3], vec![5, 1], vec![4, 2]]);
    }

    #[test]
    fn a_notification_never_prints_what_it_says() {
        let n = Notice {
            title: "private".into(),
            ..from(3, "private", None)
        };
        assert_eq!(format!("{n:?}"), "Notice(3)");
    }
}
