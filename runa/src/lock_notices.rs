//! Notifications and media players on the lock screen. What may show there is GNOME's rule, which
//! `NotificationCenter::lock_screen` applies on the session thread: only that is read here, so
//! nothing else gets to the lock screen's surfaces.

use std::fmt;
use std::rc::Rc;

use adw::icon::symbolic;
use adw::shell;
use rune::*;
use tuna_shell_host::notification_policy::LockSource;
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
    /// Which source it is: two may have the same name. Never shown.
    pub key: String,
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

/// How the card of each source was filled when it was built, those that are hidden too. GNOME fills
/// it anew only with a new source, or when its lines are shown or hidden: a card with only a number
/// stays as it is while that changes.
#[derive(Debug, Default)]
pub struct Fills(Vec<(String, bool)>);

impl Fills {
    fn follow(&mut self, sources: &mut [LockSource]) {
        let plain = sources.iter_mut().filter(|s| s.details.is_none());
        let now = plain.map(|source| {
            if let Some((_, critical)) = self.0.iter().find(|(key, _)| *key == source.key) {
                source.critical = *critical;
            }
            (source.key.clone(), source.critical)
        });
        self.0 = now.collect();
    }
}

/// What the settings allow, the newest first.
pub fn read(
    center: &NotificationCenter,
    pictures: &Rc<Pictures>,
    fills: &mut Fills,
) -> Vec<LockNotice> {
    let mut sources = center.lock_screen();
    fills.follow(&mut sources);
    let one_line = |text: &str| text.replace('\n', " ");
    let shown = sources
        .into_iter()
        .filter(|s| s.visible)
        .filter_map(|source| {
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
                key: source.key,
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
            .any(|old| old.key == n.key && old.count == n.count)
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
        .role("group")
        .label("Notifications")
        .absolute((width - mine) / 2.0, bottom - shown + EDGE)
        .size(mine, shown - 2.0 * EDGE)
        .gap(GAP)
        .children(v.players.iter().map(player))
        .children(cards);
    Some(shell::scrolling(list, "lock-notices", 0.0))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn source(key: &str, critical: bool, lines: bool) -> LockSource {
        LockSource {
            key: key.into(),
            visible: true,
            newest: 1,
            count: 1,
            critical,
            details: lines.then(Vec::new),
        }
    }

    /// Whether the cards are filled as critical ones after these went over into those.
    fn filled(fills: &mut Fills, sources: &[LockSource]) -> Vec<bool> {
        let mut sources = sources.to_vec();
        fills.follow(&mut sources);
        sources.iter().map(|s| s.critical).collect()
    }

    #[test]
    fn a_card_with_a_number_keeps_the_fill_it_was_built_with() {
        let mut f = Fills::default();
        let (mail, other) = (source("mail", false, false), source("other", true, false));
        assert_eq!(
            filled(&mut f, &[mail.clone(), other.clone()]),
            [false, true]
        );
        assert_eq!(
            filled(
                &mut f,
                &[source("mail", true, false), source("other", false, false)]
            ),
            [false, true]
        );
        // Hidden and back again.
        let hidden = LockSource {
            visible: false,
            ..mail
        };
        assert_eq!(filled(&mut f, &[hidden]), [false]);
        assert_eq!(filled(&mut f, &[source("mail", true, false)]), [false]);
        // With its lines it is another card, and so it is without them again.
        assert_eq!(filled(&mut f, &[source("mail", true, true)]), [true]);
        assert_eq!(filled(&mut f, &[source("mail", true, false)]), [true]);
        // The one that went is new when it comes back.
        assert_eq!(filled(&mut f, &[other]), [true]);
    }
}
