//! GNOME 51's MPRIS client (js/ui/mpris.js): every
//! `org.mpris.MediaPlayer2.*` name on the session bus becomes a player,
//! shown once it says `CanPlay`, newest first ([`listed`]). Each player
//! is a `MediaMessage` (js/ui/messageList.js) in two places: the
//! calendar's message list (`MessageView._setupMpris`, above the
//! notifications) and the lock screen's `NotificationsBox`. Either way the
//! message follows its app's notification policy ([`media_visible`]):
//! `enable`, and on the lock screen `show-in-lock-screen` as well.
//! Clicking it in the calendar raises the player ([`raise_target`]).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use tuna_shell_host::apps::AppEntry;
use tuna_shell_host::notification_policy::{GioPolicyStore, PolicyStore, SourcePolicy};

use crate::lock_notifications::{MediaAction, MediaEntry};

/// `MPRIS_PLAYER_PREFIX`.
const PREFIX: &str = "org.mpris.MediaPlayer2.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
/// Most MPRIS names tracked simultaneously ([`Roster`]) and most playable
/// players shown.
const MAX_TRACKED_PLAYERS: usize = 32;
const MAX_SHOWN_PLAYERS: usize = 8;
/// Longest display string kept per track field or player identity, in bytes.
const MAX_TEXT_BYTES: usize = 1024;
/// Longest cover URI or icon name kept; a longer one is dropped whole.
const MAX_NAME_BYTES: usize = 4096;
/// Most artist entries kept per track before joining.
const MAX_ARTISTS: usize = 16;

fn clip(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The properties [`Mpris`] reads. A player's proxies keep no other
/// ([`trim`]).
const PROPERTIES: [&str; 8] = [
    "Identity",
    "DesktopEntry",
    "CanRaise",
    "CanPlay",
    "CanGoPrevious",
    "CanGoNext",
    "PlaybackStatus",
    "Metadata",
];

/// `value` cut to what the shell shows, for the proxy to keep: strings to
/// [`MAX_NAME_BYTES`], `Metadata` to its [`track`]. `None` when it fits as
/// it is.
fn trimmed(value: &glib::Variant) -> Option<glib::Variant> {
    if let Some(text) = value.str() {
        return (text.len() > MAX_NAME_BYTES).then(|| clip(text, MAX_NAME_BYTES).to_variant());
    }
    if value.size() <= MAX_NAME_BYTES {
        return None;
    }
    let track = track(Some(value));
    let kept = glib::VariantDict::new(None);
    kept.insert("xesam:title", track.title);
    kept.insert("xesam:artist", track.artists);
    kept.insert("mpris:artUrl", track.cover_url);
    Some(kept.end())
}

/// Bound what a player's proxy caches of the properties it sent.
fn trim(proxy: &gio::DBusProxy) {
    for name in proxy.cached_property_names() {
        if !PROPERTIES.contains(&name.as_str()) {
            proxy.set_cached_property(&name, None);
        } else if let Some(value) = proxy.cached_property(&name).as_ref().and_then(trimmed) {
            proxy.set_cached_property(&name, Some(&value));
        }
    }
}

/// The players on the bus, at most [`MAX_TRACKED_PLAYERS`]. A name that
/// finds no room is not forgotten: [`leave`](Roster::leave) asks for the
/// bus's names again once there is some.
struct Roster<T> {
    held: HashMap<String, (u64, T)>,
    /// The last serial given out: newer players sit above older ones
    /// (`insert_child_at_index(message, 0)`).
    serial: u64,
    /// A name on the bus may have been left out.
    missed: bool,
}

impl<T> Default for Roster<T> {
    fn default() -> Self {
        Self {
            held: HashMap::new(),
            serial: 0,
            missed: false,
        }
    }
}

impl<T> Roster<T> {
    /// Admit `name`, returning its serial; `None` when it is held already
    /// or there is no room. A newcomer takes the place of the oldest
    /// player that is `idle` (shown nowhere) when there is one.
    fn join(&mut self, name: &str, value: T, idle: impl Fn(&T) -> bool) -> Option<u64> {
        if self.held.contains_key(name) {
            return None;
        }
        if self.held.len() >= MAX_TRACKED_PLAYERS {
            self.missed = true;
            let oldest = self
                .held
                .iter()
                .filter(|(_, (_, value))| idle(value))
                .min_by_key(|(_, (serial, _))| *serial)
                .map(|(name, _)| name.clone())?;
            self.held.remove(&oldest);
        }
        self.serial += 1;
        self.held.insert(name.to_owned(), (self.serial, value));
        Some(self.serial)
    }

    /// `name` left the bus. Whether it was held, and whether to list the
    /// bus's names again for those left out.
    fn leave(&mut self, name: &str) -> (bool, bool) {
        let held = self.held.remove(name).is_some();
        (held, held && std::mem::take(&mut self.missed))
    }
}

/// What a player's `Metadata` says about its track, validated as
/// `MprisPlayer._updateState` does: anything of the wrong type is GNOME's
/// "Unknown artist" / "Unknown title" / no cover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub title: String,
    pub artists: Vec<String>,
    pub cover_url: String,
}

pub fn track(metadata: Option<&glib::Variant>) -> Track {
    let lookup = |key: &str| {
        metadata
            .filter(|m| m.type_().as_str() == "a{sv}")
            .and_then(|m| glib::VariantDict::new(Some(m)).lookup_value(key, None))
    };
    let artists = lookup("xesam:artist")
        .and_then(|v| v.get::<Vec<String>>())
        .map(|list| {
            list.into_iter()
                .take(MAX_ARTISTS)
                .map(|artist| clip(&artist, MAX_TEXT_BYTES).to_owned())
                .collect()
        })
        .unwrap_or_else(|| vec!["Unknown artist".to_owned()]);
    let title = lookup("xesam:title")
        .and_then(|v| v.get::<String>())
        .map(|title| clip(&title, MAX_TEXT_BYTES).to_owned())
        .unwrap_or_else(|| "Unknown title".to_owned());
    let cover_url = lookup("mpris:artUrl")
        .and_then(|v| v.get::<String>())
        .filter(|url| url.len() <= MAX_NAME_BYTES)
        .unwrap_or_default();
    Track {
        title,
        artists,
        cover_url,
    }
}

/// `MprisSource.players` in the order the message lists stack them:
/// only players that can play (`CanPlay`; the others never become a
/// `MediaMessage`), newest first (`_addPlayer` inserts each at index 0),
/// capped at [`MAX_SHOWN_PLAYERS`].
/// `players` are `(serial, can_play, player)`, serials growing as players
/// join the bus.
pub fn listed<T>(players: impl IntoIterator<Item = (u64, bool, T)>) -> Vec<T> {
    let mut shown: Vec<(u64, T)> = players
        .into_iter()
        .filter(|(_, can_play, _)| *can_play)
        .map(|(serial, _, player)| (serial, player))
        .collect();
    shown.sort_by_key(|(serial, _)| std::cmp::Reverse(*serial));
    shown
        .into_iter()
        .take(MAX_SHOWN_PLAYERS)
        .map(|(_, player)| player)
        .collect()
}

/// `MediaMessage._applyPolicy`: a player's message shows while its app's
/// `enable` holds and, on the lock screen, `show-in-lock-screen` (global
/// and per app) as well. A player without an installed app has GNOME's
/// generic policy, always enabled. Do Not Disturb and lockdown play no
/// part (GNOME's media section reads neither).
pub fn media_visible(policy: &SourcePolicy, locked: bool) -> bool {
    policy.enable && (!locked || policy.show_in_lock_screen)
}

/// What clicking a player's message raises (`MprisPlayer.raise`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Raise<A> {
    /// Its app (`app.activate()`), preferred because a remote `Raise`
    /// may run into focus stealing prevention.
    App(A),
    /// The player's own `Raise()`, when it says `CanRaise`.
    Remote,
    Nothing,
}

/// `MprisPlayer.raise`: the player's app when its `DesktopEntry` names an
/// installed one, else its own `Raise()` if it `CanRaise`, else nothing.
pub fn raise_target<A>(app: Option<A>, can_raise: bool) -> Raise<A> {
    match app {
        Some(app) => Raise::App(app),
        None if can_raise => Raise::Remote,
        None => Raise::Nothing,
    }
}

/// One player that can play: what its `MediaMessage` shows and the
/// notification policy its visibility follows ([`media_visible`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaPlayer {
    pub entry: MediaEntry,
    pub policy: SourcePolicy,
}

#[derive(Default)]
struct Player {
    root: Option<gio::DBusProxy>,
    player: Option<gio::DBusProxy>,
}

impl Player {
    /// Answered, and cannot play: shown nowhere.
    fn idle(&self) -> bool {
        self.player
            .as_ref()
            .is_some_and(|proxy| !flag(proxy, "CanPlay"))
    }

    /// A non-empty string property of `org.mpris.MediaPlayer2`.
    fn root_string(&self, key: &str) -> Option<String> {
        self.root
            .as_ref()
            .and_then(|root| root.cached_property(key))
            .and_then(|v| v.get::<String>())
            .filter(|s| !s.is_empty())
    }
}

/// A boolean property as GNOME's proxies read it: absent or mistyped is
/// false.
fn flag(proxy: &gio::DBusProxy, key: &str) -> bool {
    proxy
        .cached_property(key)
        .and_then(|v| v.get::<bool>())
        .unwrap_or(false)
}

pub struct Mpris {
    players: RefCell<Roster<Player>>,
    /// Told when what the players show may have changed: the calendar's
    /// message list and the lock screen.
    changed: RefCell<Vec<Rc<dyn Fn()>>>,
    policy: GioPolicyStore,
    /// The notification settings a shown player's policy reads, watched
    /// so a change applies at once (`notify::enable`,
    /// `notify::show-in-lock-screen`); `""` is the global schema.
    watched: RefCell<HashMap<String, gio::Settings>>,
}

impl Mpris {
    /// Follow the session bus's media players (`MprisSource`).
    pub fn start() -> Rc<Self> {
        let mpris = Rc::new(Self {
            players: RefCell::default(),
            changed: RefCell::default(),
            policy: GioPolicyStore::new(),
            watched: RefCell::default(),
        });
        let weak = Rc::downgrade(&mpris);
        gio::bus_get(
            gio::BusType::Session,
            None::<&gio::Cancellable>,
            move |conn| match conn {
                Ok(conn) => {
                    if let Some(mpris) = weak.upgrade() {
                        mpris.attach(&conn);
                    }
                }
                Err(error) => eprintln!("tuna-shell-gtk: MPRIS players unavailable: {error}"),
            },
        );
        mpris
    }

    /// Call `f` whenever what the players show may have changed.
    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.changed.borrow_mut().push(Rc::new(f));
    }

    fn emit(&self) {
        let listeners = self.changed.borrow().clone();
        for f in listeners {
            f();
        }
    }

    fn attach(self: &Rc<Self>, conn: &gio::DBusConnection) {
        let weak = Rc::downgrade(self);
        let sub = conn.subscribe_to_signal(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            Some(ROOT),
            gio::DBusSignalFlags::MATCH_ARG0_NAMESPACE,
            move |signal| {
                let Some(mpris) = weak.upgrade() else {
                    return;
                };
                let Some((name, old, new)) = signal.parameters.get::<(String, String, String)>()
                else {
                    return;
                };
                mpris.owner_changed(signal.connection, &name, !old.is_empty(), !new.is_empty());
            },
        );
        // The subscription lives as long as the shell.
        std::mem::forget(sub);
        self.list(conn);
    }

    /// Follow the players already on the bus, as far as there is room.
    fn list(self: &Rc<Self>, conn: &gio::DBusConnection) {
        let weak = Rc::downgrade(self);
        let list_conn = conn.clone();
        conn.call(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "ListNames",
            None,
            Some(glib::VariantTy::new("(as)").expect("valid type")),
            gio::DBusCallFlags::NONE,
            -1,
            None::<&gio::Cancellable>,
            move |reply| {
                let Some(mpris) = weak.upgrade() else {
                    return;
                };
                let names = reply.ok().and_then(|r| r.get::<(Vec<String>,)>());
                let Some((names,)) = names else {
                    mpris.players.borrow_mut().missed = true;
                    return;
                };
                for name in names.iter().filter(|n| n.starts_with(PREFIX)) {
                    // Only a player that has just started takes a place.
                    mpris.add(&list_conn, name, |_| false);
                }
            },
        );
    }

    /// `_onNameOwnerChanged`.
    fn owner_changed(
        self: &Rc<Self>,
        conn: &gio::DBusConnection,
        name: &str,
        old: bool,
        new: bool,
    ) {
        if !name.starts_with(PREFIX) {
            return;
        }
        let (left, relist) = if old {
            self.players.borrow_mut().leave(name)
        } else {
            (false, false)
        };
        if left {
            self.emit();
        }
        if new {
            self.add(conn, name, Player::idle);
        }
        if relist {
            self.list(conn);
        }
    }

    /// `_addPlayer`: both proxies load asynchronously, as GNOME's do.
    fn add(
        self: &Rc<Self>,
        conn: &gio::DBusConnection,
        name: &str,
        makes_room: impl Fn(&Player) -> bool,
    ) {
        let joined = self
            .players
            .borrow_mut()
            .join(name, Player::default(), makes_room);
        let Some(serial) = joined else {
            return;
        };
        for interface in [ROOT, PLAYER] {
            let weak = Rc::downgrade(self);
            let name_owned = name.to_owned();
            gio::DBusProxy::new(
                conn,
                gio::DBusProxyFlags::DO_NOT_AUTO_START,
                None,
                Some(name),
                PATH,
                interface,
                None::<&gio::Cancellable>,
                move |proxy| {
                    let (Some(mpris), Ok(proxy)) = (weak.upgrade(), proxy) else {
                        return;
                    };
                    mpris.proxy_ready(&name_owned, serial, interface, proxy);
                },
            );
        }
    }

    fn proxy_ready(
        self: &Rc<Self>,
        name: &str,
        serial: u64,
        interface: &str,
        proxy: gio::DBusProxy,
    ) {
        {
            let mut players = self.players.borrow_mut();
            let Some((_, player)) = players.held.get_mut(name).filter(|p| p.0 == serial) else {
                return;
            };
            trim(&proxy);
            let weak: Weak<Self> = Rc::downgrade(self);
            proxy.connect_local("g-properties-changed", false, move |values| {
                if let Some(Ok(proxy)) = values.first().map(|v| v.get::<gio::DBusProxy>()) {
                    trim(&proxy);
                }
                if let Some(mpris) = weak.upgrade() {
                    mpris.emit();
                }
                None
            });
            if interface == ROOT {
                player.root = Some(proxy);
            } else {
                player.player = Some(proxy);
            }
        }
        self.emit();
    }

    /// The installed app a player's `DesktopEntry` names
    /// (`Shell.AppSystem.lookup_app(`${DesktopEntry}.desktop`)`), with the
    /// id checked as a notification's `desktop-entry` is.
    fn app(&self, player: &Player) -> Option<(String, AppEntry)> {
        player
            .root_string("DesktopEntry")
            .and_then(|entry| self.policy.app_for(&entry, ""))
            .and_then(|id| crate::notify::desktop_app(&id).map(|app| (id, app)))
    }

    /// Every player that can play, newest first ([`listed`]), with what
    /// its `MediaMessage` shows and its policy. Each player's app is
    /// registered with GNOME Settings (`policy.store()`) and its keys are
    /// watched, so a change applies at once.
    pub fn players(self: &Rc<Self>) -> Vec<MediaPlayer> {
        let players = self.players.borrow();
        let can_play = listed(players.held.iter().filter_map(|(name, (serial, player))| {
            let proxy = player.player.as_ref()?;
            Some((*serial, flag(proxy, "CanPlay"), (name, player, proxy)))
        }));
        let mut shown = Vec::with_capacity(can_play.len());
        let mut apps_seen: Vec<String> = Vec::new();
        for (name, player, proxy) in can_play {
            let app = self.app(player);
            let app_id: Option<String> = app.as_ref().map(|(id, _)| id.clone());
            if let Some(id) = &app_id {
                self.policy.register(id);
                apps_seen.push(id.clone());
            }
            let track = track(proxy.cached_property("Metadata").as_ref());
            let source = app
                .as_ref()
                .map(|(_, app)| app.name.clone())
                .or_else(|| player.root_string("Identity"))
                .map(|source| clip(&source, MAX_TEXT_BYTES).to_owned())
                .unwrap_or_default();
            let source_icon = app
                .as_ref()
                .and_then(|(_, app)| app.icon.as_deref())
                .and_then(crate::notify::source_icon)
                .and_then(|icon| IconExt::to_string(&icon).map(Into::into))
                .filter(|icon: &String| icon.len() <= MAX_NAME_BYTES);
            let body = clip(&track.artists.join(", "), MAX_TEXT_BYTES).to_owned();
            let status = proxy
                .cached_property("PlaybackStatus")
                .and_then(|v| v.get::<String>())
                .unwrap_or_default();
            shown.push(MediaPlayer {
                entry: MediaEntry {
                    bus_name: name.clone(),
                    source,
                    source_icon,
                    title: track.title,
                    body,
                    cover_url: Some(track.cover_url).filter(|u| !u.is_empty()),
                    playing: status == "Playing",
                    can_go_previous: flag(proxy, "CanGoPrevious"),
                    can_go_next: flag(proxy, "CanGoNext"),
                },
                policy: self.policy.policy(app_id.as_deref()),
            });
        }
        drop(players);
        self.watch_policy(&apps_seen);
        shown
    }

    /// The players the lock screen shows, newest first: those whose policy
    /// allows them there ([`media_visible`] while locked).
    pub fn lock_entries(self: &Rc<Self>) -> Vec<MediaEntry> {
        self.players()
            .into_iter()
            .filter(|player| media_visible(&player.policy, true))
            .map(|player| player.entry)
            .collect()
    }

    /// Watch the global keys and each shown player's app keys.
    fn watch_policy(self: &Rc<Self>, apps: &[String]) {
        let mut watched = self.watched.borrow_mut();
        for id in std::iter::once("").chain(apps.iter().map(String::as_str)) {
            if watched.contains_key(id) {
                continue;
            }
            let settings = if id.is_empty() {
                GioPolicyStore::global_settings()
            } else {
                GioPolicyStore::app_settings(id)
            };
            let Some(settings) = settings else {
                continue;
            };
            let weak = Rc::downgrade(self);
            settings.connect_changed(None, move |_, _| {
                if let Some(mpris) = weak.upgrade() {
                    mpris.emit();
                }
            });
            watched.insert(id.to_owned(), settings);
        }
    }

    /// `previous()`, `playPause()`, `next()` on the named player.
    pub fn act(&self, bus_name: &str, action: MediaAction) {
        let players = self.players.borrow();
        let Some(proxy) = players
            .held
            .get(bus_name)
            .and_then(|(_, p)| p.player.as_ref())
        else {
            return;
        };
        let method = match action {
            MediaAction::Previous => "Previous",
            MediaAction::PlayPause => "PlayPause",
            MediaAction::Next => "Next",
        };
        proxy.call(
            method,
            None,
            gio::DBusCallFlags::NONE,
            -1,
            None::<&gio::Cancellable>,
            move |reply| {
                if let Err(error) = reply {
                    eprintln!("tuna-shell-gtk: MPRIS {method}: {error}");
                }
            },
        );
    }

    /// `raise()` on the named player ([`raise_target`]); `activate` is
    /// `app.activate()`, which raises a running app's window or launches
    /// it.
    pub fn raise(&self, bus_name: &str, activate: &dyn Fn(&AppEntry)) {
        // Decide under the borrow, act after it: activating an app reaches
        // the compositor, and either may come back here.
        let (target, root) = {
            let players = self.players.borrow();
            let Some((_, player)) = players.held.get(bus_name) else {
                return;
            };
            let can_raise = player
                .root
                .as_ref()
                .is_some_and(|root| flag(root, "CanRaise"));
            (
                raise_target(self.app(player).map(|(_, app)| app), can_raise),
                player.root.clone(),
            )
        };
        match (target, root) {
            (Raise::App(app), _) => activate(&app),
            (Raise::Remote, Some(root)) => root.call(
                "Raise",
                None,
                gio::DBusCallFlags::NONE,
                -1,
                None::<&gio::Cancellable>,
                |reply| {
                    if let Err(error) = reply {
                        eprintln!("tuna-shell-gtk: MPRIS Raise: {error}");
                    }
                },
            ),
            (Raise::Remote | Raise::Nothing, _) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metadata(entries: &[(&str, glib::Variant)]) -> glib::Variant {
        let dict = glib::VariantDict::new(None);
        for (key, value) in entries {
            dict.insert_value(key, value);
        }
        dict.end()
    }

    #[test]
    fn metadata_is_validated_like_mpris_js() {
        let good = metadata(&[
            ("xesam:title", "Song".to_variant()),
            (
                "xesam:artist",
                vec!["A".to_owned(), "B".to_owned()].to_variant(),
            ),
            ("mpris:artUrl", "file:///tmp/cover.png".to_variant()),
        ]);
        assert_eq!(
            track(Some(&good)),
            Track {
                title: "Song".into(),
                artists: vec!["A".into(), "B".into()],
                cover_url: "file:///tmp/cover.png".into(),
            }
        );
        // Faulty types fall back as GNOME's do: an artist string is not
        // an array, a numeric title is not a string.
        let faulty = metadata(&[
            ("xesam:title", 7_i32.to_variant()),
            ("xesam:artist", "Solo".to_variant()),
            ("mpris:artUrl", true.to_variant()),
        ]);
        let unknown = Track {
            title: "Unknown title".into(),
            artists: vec!["Unknown artist".into()],
            cover_url: String::new(),
        };
        assert_eq!(track(Some(&faulty)), unknown);
        assert_eq!(track(None), unknown);
    }

    #[test]
    fn media_section_hides_players_that_cannot_play() {
        // Serials grow as players join the bus; `CanPlay` false never
        // becomes a message, and the newest player sits on top.
        let players = [
            (1, true, "first"),
            (2, false, "silent"),
            (3, true, "third"),
            (4, false, "loading"),
        ];
        assert_eq!(listed(players), vec!["third", "first"]);
        assert!(listed([(1, false, "silent")]).is_empty());
        assert!(listed(Vec::<(u64, bool, &str)>::new()).is_empty());
    }

    #[test]
    fn media_policy_follows_enable_and_lock_screen_like_gnome() {
        use tuna_shell_host::notification_policy::{AppPrefs, GlobalPrefs};
        let global = GlobalPrefs::default();
        let app = |prefs: AppPrefs| SourcePolicy::app(global, prefs);
        let on = app(AppPrefs::default());
        assert!(media_visible(&on, false) && media_visible(&on, true));
        // A disabled app's player shows nowhere.
        let off = app(AppPrefs {
            enable: false,
            ..AppPrefs::default()
        });
        assert!(!media_visible(&off, false) && !media_visible(&off, true));
        // show-in-lock-screen only matters while locked: the calendar
        // keeps the player.
        let unlocked_only = app(AppPrefs {
            show_in_lock_screen: false,
            ..AppPrefs::default()
        });
        assert!(media_visible(&unlocked_only, false));
        assert!(!media_visible(&unlocked_only, true));
        let global_off = SourcePolicy::app(
            GlobalPrefs {
                show_in_lock_screen: false,
                ..global
            },
            AppPrefs::default(),
        );
        assert!(media_visible(&global_off, false) && !media_visible(&global_off, true));
        // A player without an installed app: the generic policy, always
        // enabled; the banners switch (Do Not Disturb) plays no part.
        let generic = SourcePolicy::generic(GlobalPrefs {
            show_banners: false,
            ..global
        });
        assert!(media_visible(&generic, false) && media_visible(&generic, true));
    }

    #[test]
    fn raising_prefers_the_app_then_the_players_own_raise() {
        assert_eq!(raise_target(Some("app"), true), Raise::App("app"));
        assert_eq!(raise_target(Some("app"), false), Raise::App("app"));
        assert_eq!(raise_target(None::<&str>, true), Raise::Remote);
        assert_eq!(raise_target(None::<&str>, false), Raise::Nothing);
    }

    #[test]
    fn track_and_listed_bound_metadata_and_player_count() {
        let long_title = "é".repeat(MAX_TEXT_BYTES);
        let long_artist = "a".repeat(MAX_TEXT_BYTES * 2);
        let long_url = format!("file:///{}", "p".repeat(MAX_NAME_BYTES));
        let artists: Vec<String> = (0..MAX_ARTISTS + 5).map(|_| long_artist.clone()).collect();
        let meta = metadata(&[
            ("xesam:title", long_title.to_variant()),
            ("xesam:artist", artists.to_variant()),
            ("mpris:artUrl", long_url.to_variant()),
        ]);
        let parsed = track(Some(&meta));
        assert!(parsed.title.len() <= MAX_TEXT_BYTES);
        assert!(parsed.title.is_char_boundary(parsed.title.len()));
        assert_eq!(parsed.artists.len(), MAX_ARTISTS);
        assert!(parsed.artists.iter().all(|a| a.len() == MAX_TEXT_BYTES));
        assert!(parsed.cover_url.is_empty());

        let players = (1..=MAX_SHOWN_PLAYERS as u64 + 10).map(|s| (s, true, s));
        let shown = listed(players);
        assert_eq!(shown.len(), MAX_SHOWN_PLAYERS);
        assert_eq!(shown[0], MAX_SHOWN_PLAYERS as u64 + 10);
    }

    #[test]
    fn a_player_left_out_at_the_cap_is_found_once_names_leave() {
        let never = |_: &bool| false;
        let mut roster = Roster::default();
        for i in 0..MAX_TRACKED_PLAYERS {
            assert!(roster.join(&format!("flood{i}"), false, never).is_some());
        }
        assert_eq!(roster.join("flood0", false, never), None, "already held");
        assert_eq!(roster.leave("flood0"), (true, false), "nobody was left out");
        assert!(roster.join("flood0", false, never).is_some());

        assert_eq!(roster.join("music", false, never), None);
        assert_eq!(roster.held.len(), MAX_TRACKED_PLAYERS);
        assert_eq!(roster.leave("unknown"), (false, false), "no room yet");
        assert_eq!(roster.leave("flood1"), (true, true), "list the bus again");
        // What that listing does: the player that was left out gets in.
        assert!(roster.join("music", false, never).is_some());
        assert_eq!(roster.leave("flood2"), (true, false));
    }

    #[test]
    fn a_newcomer_takes_the_place_of_the_oldest_player_that_cannot_play() {
        let idle = |can_play: &bool| !can_play;
        let mut roster = Roster::default();
        for i in 0..MAX_TRACKED_PLAYERS {
            roster.join(&format!("p{i}"), i != 3 && i != 5, idle);
        }
        assert!(roster.join("music", true, idle).is_some());
        assert!(!roster.held.contains_key("p3") && roster.held.contains_key("p5"));
        assert_eq!(roster.held.len(), MAX_TRACKED_PLAYERS);
        // The one that made way is looked for again too.
        assert_eq!(roster.leave("p0"), (true, true));
    }

    #[test]
    fn a_proxy_keeps_no_more_than_is_shown() {
        assert_eq!(trimmed(&"Music".to_variant()), None);
        assert_eq!(trimmed(&true.to_variant()), None);
        let long = "x".repeat(MAX_NAME_BYTES * 4);
        let kept = trimmed(&long.to_variant()).unwrap();
        assert_eq!(kept.str().unwrap().len(), MAX_NAME_BYTES);

        let small = metadata(&[("xesam:title", "Song".to_variant())]);
        assert_eq!(trimmed(&small), None);
        let big = metadata(&[
            ("xesam:title", "Song".to_variant()),
            ("xesam:artist", vec![long.clone(); 40].to_variant()),
            ("xesam:asText", long.to_variant()),
        ]);
        let kept = trimmed(&big).unwrap();
        assert!(kept.size() < 2 * MAX_ARTISTS * MAX_TEXT_BYTES);
        assert_eq!(track(Some(&kept)), track(Some(&big)));
    }

    struct Bus(std::process::Child, String);

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn private_bus() -> Option<Bus> {
        use std::io::BufRead;
        let mut child = std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .ok()?;
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take()?)
            .read_line(&mut line)
            .ok()?;
        Some(Bus(child, line.trim().to_owned()))
    }

    fn connect(address: &str) -> gio::DBusConnection {
        gio::DBusConnection::for_address_sync(
            address,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None,
            None::<&gio::Cancellable>,
        )
        .unwrap()
    }

    fn spin_until(what: &str, check: impl Fn() -> bool) {
        let context = glib::MainContext::ref_thread_default();
        let started = std::time::Instant::now();
        while !check() {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(20),
                "{what} never happened"
            );
            context.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// A player on its own connection, its title over the text bound.
    fn player_on(address: &str, name: &str) -> gio::DBusConnection {
        let conn = connect(address);
        let info = gio::DBusNodeInfo::for_xml(
            r#"<node><interface name="org.mpris.MediaPlayer2.Player">
                 <property name="CanPlay" type="b" access="read"/>
                 <property name="Metadata" type="a{sv}" access="read"/>
                 <property name="Junk" type="s" access="read"/>
               </interface></node>"#,
        )
        .unwrap()
        .lookup_interface(PLAYER)
        .unwrap();
        let title = format!("{name} {}", "x".repeat(MAX_NAME_BYTES * 4));
        let _ = conn
            .register_object(PATH, &info)
            .property(move |_, _, _, _, property| match property {
                "CanPlay" => true.to_variant(),
                "Junk" => title.to_variant(),
                _ => metadata(&[("xesam:title", title.to_variant())]),
            })
            .build()
            .unwrap();
        conn.call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            Some(&(format!("{PREFIX}{name}"), 4_u32).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            5000,
            None::<&gio::Cancellable>,
        )
        .unwrap();
        conn
    }

    /// Over a private bus: a flood of players is followed up to the cap
    /// with what they sent cut, and the user's player that started
    /// meanwhile is followed once some of them leave.
    #[test]
    fn a_player_started_during_a_flood_is_followed_after_it() {
        let Some(bus) = private_bus() else {
            eprintln!("skipped: no dbus-daemon");
            return;
        };
        glib::MainContext::new()
            .with_thread_default(|| {
                let mpris = Rc::new(Mpris {
                    players: RefCell::default(),
                    changed: RefCell::default(),
                    policy: GioPolicyStore::new(),
                    watched: RefCell::default(),
                });
                let shell = connect(&bus.1);
                mpris.attach(&shell);
                let loaded = || {
                    let players = mpris.players.borrow();
                    players
                        .held
                        .values()
                        .filter(|(_, p)| p.root.is_some() && p.player.is_some())
                        .count()
                };
                let follows = |name: &str| {
                    let players = mpris.players.borrow();
                    players.held.contains_key(&format!("{PREFIX}{name}"))
                };
                let mut flood: Vec<_> = (0..MAX_TRACKED_PLAYERS)
                    .map(|i| player_on(&bus.1, &format!("flood{i}")))
                    .collect();
                spin_until("the flood followed", || loaded() == MAX_TRACKED_PLAYERS);
                for (_, player) in mpris.players.borrow().held.values() {
                    let proxy = player.player.as_ref().unwrap();
                    assert!(proxy.cached_property("Junk").is_none());
                    assert!(proxy.cached_property("Metadata").unwrap().size() < MAX_NAME_BYTES);
                    assert!(!player.idle(), "what the shell reads is kept");
                }

                let _music = player_on(&bus.1, "music");
                spin_until("the player left out", || mpris.players.borrow().missed);
                assert!(!follows("music"));
                assert_eq!(loaded(), MAX_TRACKED_PLAYERS);

                flood
                    .pop()
                    .unwrap()
                    .close_sync(None::<&gio::Cancellable>)
                    .unwrap();
                spin_until("the player followed after all", || follows("music"));
                assert_eq!(mpris.players.borrow().held.len(), MAX_TRACKED_PLAYERS);
            })
            .unwrap();
    }
}
