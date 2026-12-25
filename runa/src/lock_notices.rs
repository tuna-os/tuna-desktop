//! Notifications and media players on the lock screen. What may show there is GNOME's rule, which
//! `NotificationCenter::lock_screen` applies on the session thread: only that is read here, so
//! nothing else gets to the lock screen's surfaces.

use std::fmt;
use std::rc::Rc;

use adw::icon::symbolic;
use adw::shell;
use rune::*;
use tuna_shell_host::notifications::NotificationCenter;

use crate::lock::LockScreen;
use crate::lock_notifications::MediaAction;
use crate::logic;
use crate::messages;
use crate::mpris::{Mpris, media_visible};
use crate::notices::{Icon, Player};
use crate::pictures::Pictures;
use crate::session::Cmd;

const ICON: u32 = 32;
const GAP: f32 = 6.0;
const EDGE: f32 = 12.0;

/// What an app has to say.
#[derive(Clone, PartialEq)]
pub struct LockNotice {
    pub app: String,
    pub icon: Icon,
    pub count: usize,
    pub critical: bool,
    /// The title and the rest of each, only where the user wants to see them here.
    pub lines: Option<Vec<(String, String)>>,
}

impl fmt::Debug for LockNotice {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "LockNotice({})", self.count)
    }
}

/// What the settings allow, the newest first.
pub fn read(center: &NotificationCenter, pictures: &Rc<Pictures>) -> Vec<LockNotice> {
    let one_line = |text: &str| text.replace('\n', " ");
    let shown = center.lock_screen().into_iter().filter_map(|source| {
        let newest = center.history().iter().find(|n| n.id == source.newest)?;
        let (app, icon) = messages::source(newest);
        let icon = match pictures.icon(&icon, ICON) {
            Icon::Missing => pictures.icon("application-x-executable", ICON),
            icon => icon,
        };
        let lines = source.details.map(|all| {
            let line = |(title, body): (String, String)| (one_line(&title), one_line(&body));
            all.into_iter().map(line).collect()
        });
        Some(LockNotice {
            app,
            icon,
            count: source.count,
            critical: source.critical,
            lines,
        })
    });
    shown.collect()
}

/// The players that may show here.
pub fn players(mpris: &Rc<Mpris>, pictures: &Rc<Pictures>) -> Vec<Player> {
    messages::players_where(mpris, pictures, |p| media_visible(p, true))
}

/// Whether going from one to the other wakes a dark screen: an app that wasn't there, or another
/// number of notifications.
pub fn wakes(before: &[LockNotice], after: &[LockNotice]) -> bool {
    let known = |n: &LockNotice| {
        before
            .iter()
            .any(|old| old.app == n.app && old.count == n.count)
    };
    !after.iter().all(known)
}

fn height(l: &LockScreen) -> f32 {
    let v = l.view();
    let each = v
        .notices
        .iter()
        .map(|n| 1 + n.lines.as_ref().map_or(0, Vec::len))
        .map(shell::lock_notice_height);
    let players = v.players.iter().map(|_| shell::lock_player_height());
    let all = each.chain(players).map(|h| h + GAP).sum::<f32>();
    (all - GAP).max(0.0)
}

/// Where they go on a screen this high, with what is above them from `top` and `taken` points
/// high: how far that has to go up, and how high they are.
pub fn room(l: &LockScreen, screen: f32, top: f32, taken: f32) -> (f32, f32) {
    let all = match height(l) {
        0.0 => return (0.0, 0.0),
        all => all.ceil() + 2.0 * EDGE,
    };
    let [screen, top, taken, all] = [screen, top, taken, all].map(|n| n as i32);
    let (up, shown) = logic::lock_notifications_layout(screen, top, taken, all);
    // A sliver of the first says nothing.
    match shown as f32 >= shell::lock_notice_height(1).min(all as f32) {
        true => (up as f32, shown as f32),
        false => (up as f32, 0.0),
    }
}

pub fn view(l: &LockScreen, width: f32, bottom: f32, shown: f32) -> Option<El> {
    if shown <= 2.0 * EDGE {
        return None;
    }
    let v = l.view();
    let icon = |icon: &Icon| match icon {
        Icon::Picture(picture) => shell::app_icon(Some(picture), ICON as f32),
        Icon::Symbolic(name) => symbolic(name, ICON as f32, shell::tint(1.0)),
        Icon::Missing => el().size(ICON as f32, ICON as f32),
    };
    let cards = v.notices.iter().map(|n| {
        shell::lock_notice(
            &n.app,
            icon(&n.icon),
            n.count,
            n.lines.as_deref(),
            n.critical,
        )
    });
    let mine = shell::lock_notices_width().min(width - 2.0 * EDGE);
    let list = col()
        .key("lock-notices")
        .role("group")
        .label("Notifications")
        .absolute((width - mine) / 2.0, bottom - shown + EDGE)
        .size(mine, shown - 2.0 * EDGE)
        .gap(GAP)
        .scroll(ScrollSpec::default())
        .children(v.players.iter().map(player))
        .children(cards);
    Some(list)
}

/// Its buttons work here, and nothing opens its app.
fn player(p: &Player) -> El {
    let button = |name: &str, label: &str, icon: &str, enabled, action| {
        let id = p.id.clone();
        let key = format!("{name}-{id}");
        shell::message_control(&key, label, icon, enabled)
            .on_press(move |l: &mut LockScreen| l.cmds.send(Cmd::Media(id.clone(), action)))
    };
    use MediaAction::{Next, PlayPause, Previous};
    let (label, icon) = match p.playing {
        true => ("Pause", "media-playback-pause-symbolic"),
        false => ("Play", "media-playback-start-symbolic"),
    };
    let (back, on) = (
        "media-skip-backward-symbolic",
        "media-skip-forward-symbolic",
    );
    let controls = row()
        .child(button("previous", "Previous", back, p.previous, Previous))
        .child(button("play", label, icon, true, PlayPause))
        .child(button("next", "Next", on, p.next, Next));
    let cover = shell::message_cover(match &p.cover {
        Icon::Picture(cover) => Some(cover),
        _ => None,
    });
    shell::lock_player(&p.title, &p.artists, cover, controls)
}
