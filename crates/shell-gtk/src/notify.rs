//! Notifications in the GTK shell (#56): GNOME 51 banners, the list in
//! the calendar popover, Clear, and Do Not Disturb.
//!
//! The shell owns `org.freedesktop.Notifications` through the existing
//! toolkit-free daemon (`tuna_shell_host::intake::NotificationBus`) and
//! store (`NotificationCenter`); this module only draws them. Like
//! GNOME's message tray, one banner at a time drops in top-center under
//! the top bar; the others wait in the store's queue (see
//! [`tray_step`]). A banner goes [`BANNER_TIMEOUT`] after it has dropped
//! in unless critical; the list shows history newest first, one group
//! per app (GNOME 51's NotificationMessageGroup: a collapsed stack that
//! expands on click); Do Not Disturb keeps banners away (critical ones
//! still show) while history keeps filling. Two or more notifications of
//! one conversation (a Tuna addition, see [`GroupKey::Thread`]) stack as
//! their own group.
//!
//! Above the groups sit the media players (GNOME 51's `MessageView`
//! `_setupMpris`: one `MediaMessage` per player that can play, newest
//! first, see [`crate::mpris`]). They follow their player live, hide while
//! their app's `enable` is off, raise the player when clicked, and leave
//! when it leaves the bus. Like GNOME's, they count toward the list's
//! `empty` (the placeholder) but cannot be closed, so they never make
//! Clear sensitive (see [`list_state`]).
//!
//! Nothing here runs on a period: wire arrivals wake the main loop
//! through the bus's change callback, the banner's expiry is a one-shot
//! timeout re-armed after every update, and a banner waiting for an away
//! user wakes on the IdleMonitor's user-active watch.

#[cfg(test)]
use crate::card_expand::EXPANDED_LINES;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_host::intake::{Invoked, NotificationBus, INLINE_REPLY};
use tuna_shell_host::notification_policy::{GioPolicyStore, LockSource};
use tuna_shell_host::notifications::{
    Notification, NotificationAction, NotificationCenter, Thread, Urgency,
};

use crate::lock_notifications::{LockEntry, MediaActions, MediaEntry, MediaMessage};

/// Told when what the lock screen shows may have changed.
type LockListener = Box<dyn Fn()>;

/// How long a normal or low banner stays up (GNOME: about 4 s).
pub const BANNER_TIMEOUT: Duration = Duration::from_secs(4);
/// GNOME's IDLE_TIME: idle longer than this when a banner shows means
/// the user is away, and the banner waits for them.
pub const AWAY_AFTER: Duration = Duration::from_secs(1);
/// How long a banner stays once an away user comes back.
pub const BACK_TIMEOUT: Duration = Duration::from_secs(2);
/// How long the pointer may be off a banner it held before the banner
/// goes (messageTray.js `HIDE_TIMEOUT`).
const BANNER_HIDE_TIMEOUT: Duration = Duration::from_millis(200);
/// While the notifications name is not ours, how often to try again.
const BUS_RETRY: Duration = Duration::from_secs(2);
/// Without a user-active watch, how often to look for an away user's
/// return while their banner waits.
const AWAY_RECHECK: Duration = Duration::from_millis(250);
/// Mutter's idle monitor (the compositor serves it).
const IDLE_MONITOR: &str = "org.gnome.Mutter.IdleMonitor";
const IDLE_MONITOR_CORE: &str = "/org/gnome/Mutter/IdleMonitor/Core";

/// One banner's expiry, as GNOME's message tray times it: four seconds
/// when it appears to an active user; when the user is away it stays
/// until their next input and goes two seconds after it. `idle` is the
/// IdleMonitor's idle time, `None` when there is no idle monitor (then
/// the user counts as active).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BannerTimer {
    shown: Instant,
    deadline: Option<Instant>,
}

impl BannerTimer {
    pub fn new(now: Instant, idle: Option<Duration>) -> Self {
        let active = idle.is_none_or(|i| i <= AWAY_AFTER);
        Self {
            shown: now,
            deadline: active.then_some(now + BANNER_TIMEOUT),
        }
    }

    /// Whether the banner is due to go at `now`.
    pub fn expired(&mut self, now: Instant, idle: Option<Duration>) -> bool {
        if self.deadline.is_none() {
            match idle {
                // Input since the banner showed: the user is back.
                Some(i) if i < now.saturating_duration_since(self.shown) => {
                    self.deadline = Some(now.checked_sub(i).unwrap_or(now) + BACK_TIMEOUT);
                }
                Some(_) => {}
                None => self.deadline = Some(now + BACK_TIMEOUT),
            }
        }
        self.deadline.is_some_and(|d| now >= d)
    }

    /// When the banner goes; `None` while it waits for an away user.
    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// Go at `at` instead (GNOME's `_updateNotificationTimeout(0)` once
    /// the pointer has left the banner).
    pub fn expire_at(&mut self, at: Instant) {
        self.deadline = Some(at);
    }
}

/// Whether another window of the shell (a dialog, the overview's search)
/// has asked for the keyboard for itself.
fn another_window_holds_the_keyboard(banners: &gtk::ApplicationWindow) -> bool {
    gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
        .any(|window| {
            &window != banners.upcast_ref::<gtk::Window>()
                && window.is_visible()
                && window.is_layer_window()
                && window.keyboard_mode() == KeyboardMode::Exclusive
        })
}

/// Hold the banner on screen when an explicit interaction (such as clicking
/// Expand) occurs while the pointer is already inside the card.
fn hold_banner_if_hovered(contains_pointer: bool, pointer_in: &Cell<bool>) -> bool {
    if contains_pointer {
        pointer_in.set(true);
        true
    } else {
        false
    }
}

/// What the banner timers ask for at one moment.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Due {
    /// Banners due to go now.
    pub expired: Vec<u64>,
    /// The earliest deadline still ahead.
    pub next: Option<Instant>,
    /// A banner waits for an away user to come back.
    pub away: bool,
}

/// Advance each banner's timer to `now` and collect what they ask for:
/// which banners go, when the next one is due, and whether one waits on
/// the user's return.
pub fn due<'a>(
    timers: impl IntoIterator<Item = (u64, &'a mut BannerTimer)>,
    now: Instant,
    idle: Option<Duration>,
) -> Due {
    let mut due = Due::default();
    for (id, timer) in timers {
        if timer.expired(now, idle) {
            due.expired.push(id);
            continue;
        }
        match timer.deadline() {
            Some(d) => due.next = Some(due.next.map_or(d, |n| n.min(d))),
            None => due.away = true,
        }
    }
    due
}

/// Where the banner surface is in GNOME's message tray cycle
/// (`messageTray.js` `State`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    Hidden,
    /// Dropping in.
    Showing,
    /// On screen, its timeout running.
    Shown,
    /// Sliding out.
    Hiding,
}

/// What the banner surface does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayStep {
    Stay,
    /// Drop this queued banner in; when it is the one already on screen
    /// (or sliding out), it was updated: show it again in place.
    Show(u64),
    /// The banner on screen left the queue: take it away.
    Hide,
}

/// GNOME's `MessageTray._updateState` for the banner surface, given
/// the store's banner queue as `(id, urgency, acknowledged)`: with none
/// on screen the next one drops in, critical first and otherwise oldest
/// first; the banner on screen stays until it leaves the queue (it
/// expired, was dismissed or closed); one sliding out finishes before the
/// next drops in. Showing a banner acknowledges it, so the one on screen
/// unacknowledged again was updated in place (a replacement): like
/// `_onNotificationRequestBanner` for the notification already showing,
/// it shows again (`_updateShowingNotification`), never queued behind.
pub fn tray_step(
    state: TrayState,
    showing: Option<u64>,
    queue: &[(u64, Urgency, bool)],
) -> TrayStep {
    let entry = |id: u64| queue.iter().find(|(q, _, _)| *q == id);
    match (state, showing) {
        (TrayState::Hidden, _) => queue
            .iter()
            .min_by_key(|(_, urgency, _)| std::cmp::Reverse(urgency_rank(*urgency)))
            .map_or(TrayStep::Stay, |(id, _, _)| TrayStep::Show(*id)),
        (TrayState::Showing | TrayState::Shown, Some(id)) => match entry(id) {
            None => TrayStep::Hide,
            Some((_, _, false)) => TrayStep::Show(id),
            Some(_) => TrayStep::Stay,
        },
        (TrayState::Hiding, Some(id)) if entry(id).is_some() => TrayStep::Show(id),
        _ => TrayStep::Stay,
    }
}

/// The message tray's queue order (`n2.urgency - n1.urgency`).
fn urgency_rank(urgency: Urgency) -> u8 {
    match urgency {
        Urgency::Low => 0,
        Urgency::Normal => 1,
        Urgency::High => 2,
        Urgency::Critical => 3,
    }
}

/// A one-shot timeout after `delay`, in whole milliseconds rounded up so
/// it never fires before `delay` has passed.
fn timeout_after(delay: Duration, func: impl FnOnce() + 'static) -> glib::SourceId {
    let ms = delay.as_micros().div_ceil(1000) as u64;
    glib::timeout_add_local_once(Duration::from_millis(ms), func)
}

/// The IdleMonitor's user-active watch for an away user's banner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UserWatch {
    Off,
    /// AddUserActiveWatch sent, no reply yet.
    Pending,
    /// Fires `WatchFired(id)` on the next input.
    Armed(u32),
    /// The idle monitor has no such watch: recheck on a short timeout.
    Unavailable,
}

/// The session's idle time from org.gnome.Mutter.IdleMonitor, or `None`
/// without one.
fn idle_time() -> Option<Duration> {
    let conn = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
    let reply = conn
        .call_sync(
            Some(IDLE_MONITOR),
            IDLE_MONITOR_CORE,
            IDLE_MONITOR,
            "GetIdletime",
            None,
            Some(glib::VariantTy::new("(t)").ok()?),
            gio::DBusCallFlags::NO_AUTO_START,
            200,
            gio::Cancellable::NONE,
        )
        .ok()?;
    reply.get::<(u64,)>().map(|(ms,)| Duration::from_millis(ms))
}
/// Close reason "dismissed by the user" (freedesktop spec).
const REASON_DISMISSED: u32 = 2;
/// Close reason "expired".
const REASON_EXPIRED: u32 = 1;

/// How far the second card of a collapsed group peeks below the first
/// (messageList.js HEIGHT_OFFSET_STACKED).
pub const HEIGHT_OFFSET_STACKED: f64 = 10.0;
/// Each further card peeks this many times less
/// (HEIGHT_OFFSET_REDUCTION_STACKED).
pub const HEIGHT_OFFSET_REDUCTION_STACKED: f64 = 1.4;
/// Each card down the stack is inset this much more per side
/// (WIDTH_OFFSET_STACKED).
pub const WIDTH_OFFSET_STACKED: i32 = 6;
/// Cards a collapsed group shows, the top one included
/// (MAX_VISIBLE_STACKED_MESSAGES).
pub const MAX_VISIBLE_STACKED_MESSAGES: usize = 3;

/// The message list's groups, as GNOME 51 forms them: one per source,
/// ordered by each group's newest notification, members newest first.
/// `newest_first` is the history, newest first, with each notification's
/// source key.
pub fn group_ids<K: PartialEq>(
    newest_first: impl IntoIterator<Item = (u64, K)>,
) -> Vec<(K, Vec<u64>)> {
    let mut groups: Vec<(K, Vec<u64>)> = Vec::new();
    for (id, key) in newest_first {
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, ids)) => ids.push(id),
            None => groups.push((key, vec![id])),
        }
    }
    groups
}

/// The cards peeking under the top one of a collapsed group of `count`:
/// for each, its inset per side and how far its bottom edge reaches
/// below the top card's (10 px, then 10/1.4 px more; at most
/// [`MAX_VISIBLE_STACKED_MESSAGES`] cards in all).
pub fn stack_layout(count: usize) -> Vec<(i32, i32)> {
    let mut reach = 0.0_f64;
    let mut step = HEIGHT_OFFSET_STACKED;
    (1..count.min(MAX_VISIBLE_STACKED_MESSAGES))
        .map(|k| {
            reach += step;
            step /= HEIGHT_OFFSET_REDUCTION_STACKED;
            (WIDTH_OFFSET_STACKED * k as i32, reach.round() as i32)
        })
        .collect()
}

/// What a list group holds.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum GroupKey {
    /// A source's notifications, as GNOME 51 groups them.
    App(String),
    /// One conversation of a source, which GNOME does not have.
    Thread {
        source: String,
        conversation: Conversation,
    },
}

/// How a conversation is named, by the interface it came through.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Conversation {
    /// A `Notify` call's `category` and `x-tuna-thread` hints.
    Hints { category: String, id: String },
    /// The prefix of an `org.gtk.Notifications` id.
    GtkPrefix(String),
}

/// The source a notification groups under: its desktop entry when it
/// names one, else the sender's app name (GNOME's per-app sources).
fn source_key(n: &Notification) -> String {
    if n.desktop_entry().is_empty() {
        n.app().to_owned()
    } else {
        n.desktop_entry().to_owned()
    }
}

/// The conversation group a notification asks for, if it names one.
fn thread_key(n: &Notification) -> Option<GroupKey> {
    let conversation = match (n.thread(), n.gtk()) {
        (Some(Thread { category, id }), _) => Conversation::Hints {
            category: category.clone(),
            id: id.clone(),
        },
        (None, Some(gtk)) => Conversation::GtkPrefix(gtk.thread_prefix()?.to_owned()),
        (None, None) => return None,
    };
    Some(GroupKey::Thread {
        source: source_key(n),
        conversation,
    })
}

/// The list's groups ([`group_ids`]), one per source and one per
/// conversation of two or more. A conversation's only notification stays
/// with its source, so an app whose ids merely contain a separator keeps
/// its GNOME stack.
fn history_groups(center: &NotificationCenter) -> Vec<(GroupKey, Vec<u64>)> {
    let newest_first = || center.history().iter().rev();
    let mut listed: HashMap<GroupKey, usize> = HashMap::new();
    for key in newest_first().filter_map(thread_key) {
        *listed.entry(key).or_default() += 1;
    }
    group_ids(newest_first().map(|n| {
        let key = thread_key(n)
            .filter(|key| listed[key] > 1)
            .unwrap_or_else(|| GroupKey::App(source_key(n)));
        (n.id, key)
    }))
}

/// A conversation group's visible count; `None` for an app's group, which
/// shows none, as in GNOME.
fn count_label(key: &GroupKey, count: usize) -> Option<gtk::Label> {
    matches!(key, GroupKey::Thread { .. }).then(|| {
        let label = gtk::Label::new(Some(&count.to_string()));
        label.add_css_class("message-group-count");
        label.set_valign(gtk::Align::Center);
        label
    })
}

/// A group's accessible name: its app's, and for a conversation its newest
/// summary too, which tells it from the app's own group.
fn group_name(key: &GroupKey, newest: &Notification) -> String {
    let (app, _) = source_of(newest);
    match key {
        GroupKey::App(_) => app,
        GroupKey::Thread { .. } => format!("{app}: {}", newest.summary()),
    }
}

/// One message of the calendar's list, in [`message_order`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListItem<P, G> {
    /// A player's `MediaMessage`.
    Media(P),
    /// A notification group.
    Group(G),
}

/// `MessageView`'s order: the players' messages on top, as given (newest
/// first: `_addPlayer` inserts each at index 0), then the notification
/// groups, which GNOME inserts at `_playerToMessage.size` or further
/// down, never above a player.
pub fn message_order<P, G>(
    players: impl IntoIterator<Item = P>,
    groups: impl IntoIterator<Item = G>,
) -> Vec<ListItem<P, G>> {
    players
        .into_iter()
        .map(ListItem::Media)
        .chain(groups.into_iter().map(ListItem::Group))
        .collect()
}

/// What `CalendarMessageList` shows around the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListState {
    /// `MessageView.empty`: the placeholder shows (and Clear hides).
    pub empty: bool,
    /// `MessageView.canClear`: Clear is sensitive.
    pub can_clear: bool,
}

/// The list's `empty` and `can-clear` from its `players` (every player
/// that can play, its policy-hidden messages included: GNOME keeps them
/// in `messages`, only invisible) and its `notifications`. A
/// `MediaMessage` cannot close (`canClose()` is false), so players alone
/// keep the placeholder away and Clear on screen, insensitive.
pub fn list_state(players: usize, notifications: usize) -> ListState {
    ListState {
        empty: players == 0 && notifications == 0,
        can_clear: notifications > 0,
    }
}

/// The calendar's media players now, newest first, each with whether its
/// policy shows it ([`crate::mpris::media_visible`]).
pub type CalendarMedia = Rc<dyn Fn() -> Vec<(MediaEntry, bool)>>;
/// Raises a player, by its bus name, from its message.
pub type MediaRaise = Rc<dyn Fn(&str)>;

/// What the calendar's media section reads and drives.
struct MediaHooks {
    players: CalendarMedia,
    act: MediaActions,
    raise: MediaRaise,
}

/// One player's message in the calendar's list.
struct MediaRow {
    /// What it shows now.
    entry: MediaEntry,
    /// The list item, zoomed in and out as GNOME's items are.
    item: crate::transient::MotionBin,
    message: MediaMessage,
}

/// Snapshot of what the list shows, to rebuild only on change.
#[derive(Default, PartialEq)]
struct Shown {
    history: Vec<u64>,
    /// The store's in-place replacements: an id kept, its text changed.
    replacements: u64,
    /// Each notification's actions not yet used: a card's button goes once
    /// its action is spent from the banner.
    pending: Vec<(u64, usize)>,
    /// The shell's own notices whose cards have buttons, as they keep them.
    kept: HashSet<u64>,
    expanded: Vec<GroupKey>,
    dnd: bool,
}

/// Local dispatch for shell-own notice actions (wellbeing Take/Delay/Skip).
/// External notices route through the bus to their sender; shell-own
/// notices have no sender, so the shell registers a callback per
/// (notice id, action key) instead. The banner path always runs the
/// bus invoke first (per-key replay guard + banner dismiss + signal)
/// and only dispatches locally when that succeeds.
///
/// Admission is shell-owned: `live` holds the resident generation that
/// may still fire. Center ids are monotonic and never reused, so
/// dropping an id from `live` invalidates exactly that resident
/// generation. The bus does NOT guard residency: `dismiss` removes only
/// the banner while history keeps every unconsumed key invokable, so a
/// second old key would still invoke after a first action or a banner
/// close unless the shell retires the resident. Every terminal event
/// therefore retires: a successful dispatch retires all sibling keys
/// at once (first press wins), and banner close, body click, timeout
/// expiry, list removal, and programmatic dismiss retire without
/// firing. A `lasting` resident is the exception: its banner ending
/// retires nothing, as its listed card is where it is still to be used.
/// Unregistered ids behave exactly as before. Pure and
/// headless-testable; the UI owns one.
#[derive(Default)]
struct ActionDispatch {
    handlers: HashMap<(u64, String), Rc<dyn Fn()>>,
    live: HashSet<u64>,
    /// The residents whose banner ending retires nothing.
    lasting: HashSet<u64>,
}

impl ActionDispatch {
    /// Register (or replace) one action callback, admitting the resident.
    fn register(&mut self, id: u64, action: &str, handler: Rc<dyn Fn()>) {
        self.handlers.insert((id, action.to_owned()), handler);
        self.live.insert(id);
    }

    /// Retire one resident generation entirely (action/dismiss/replace):
    /// its keys must never fire again, even through a previously
    /// captured path. History entries are untouched.
    fn drop_notice(&mut self, id: u64) {
        self.handlers.retain(|(known, _), _| *known != id);
        self.live.remove(&id);
        self.lasting.remove(&id);
    }

    /// [Keep](Self::keep) a notice that draws a button, as GNOME's list
    /// keeps its actions: any key but the default (a press on the message
    /// itself) and pin and unpin's Undo, which GNOME marks transient.
    fn keep_buttons(&mut self, id: u64, actions: &[(String, String)]) {
        if actions.iter().any(|(k, _)| k != "default" && k != "undo") {
            self.keep(id);
        }
    }

    /// Keep this resident's callbacks when its banner ends.
    fn keep(&mut self, id: u64) {
        self.lasting.insert(id);
    }

    /// The banner of `id` ended without an action being used.
    fn banner_ended(&mut self, id: u64) {
        if !self.lasting.contains(&id) {
            self.drop_notice(id);
        }
    }

    /// Release callbacks whose center entries were removed or history-pruned.
    /// Banner absence is not removal: dismissed history still belongs to the
    /// center, and so does a disabled app's hidden notification.
    fn retain_history(&mut self, center: &NotificationCenter) {
        let present: HashSet<u64> = center
            .history()
            .iter()
            .chain(center.hidden())
            .map(|n| n.id)
            .collect();
        self.handlers.retain(|(id, _), _| present.contains(id));
        self.live.retain(|id| present.contains(id));
        self.lasting.retain(|id| present.contains(id));
    }

    /// Hand out one registered callback and retire the whole resident, so
    /// no sibling key can fire afterwards. `None` when unadmitted: unknown
    /// ids, retired residents, and unregistered keys never fire.
    ///
    /// The caller runs it once the dispatch is no longer borrowed: it may
    /// close the date menu or post, which comes back here.
    fn take(&mut self, id: u64, action: &str) -> Option<Rc<dyn Fn()>> {
        if !self.live.contains(&id) {
            return None;
        }
        let handler = self.handlers.get(&(id, action.to_owned())).cloned()?;
        self.drop_notice(id);
        Some(handler)
    }
}

/// Notification surfaces and their store.
pub struct NotifyUi {
    center: Arc<Mutex<NotificationCenter>>,
    bus: RefCell<NotificationBus>,
    banner_window: gtk::ApplicationWindow,
    banner_box: gtk::Box,
    /// Drops the banner in and slides it out (`messageTray.js`).
    banner_bin: crate::transient::MotionBin,
    banner_motion: crate::transient::Player,
    /// The tray's cycle, and the banner it holds.
    tray: Cell<TrayState>,
    showing: Cell<Option<u64>>,
    /// The banner this shell just expired: it slides out, where one
    /// dismissed or closed goes at once (`_notificationRemoved`).
    expired: Cell<Option<u64>>,
    /// The calendar popover's left pane.
    pane: gtk::Box,
    /// The message view: the players' messages on top, then the
    /// notification groups ([`message_order`]).
    list: gtk::Box,
    /// Where the media players come from, once the shell connects them.
    media_hooks: RefCell<Option<MediaHooks>>,
    /// The players' messages, newest first.
    media_rows: RefCell<Vec<MediaRow>>,
    empty: gtk::Box,
    clear: gtk::Button,
    /// GNOME binds Clear's visibility to the placeholder without
    /// SYNC_CREATE, so Clear shows (insensitive) until the list first
    /// changes; after that it hides whenever the list is empty.
    clear_bound: std::cell::Cell<bool>,
    /// Whether the placeholder is showing, as last set. Kept here: a
    /// widget's `is_visible` also reads its ancestors, which are hidden
    /// until the calendar opens.
    placeholder_shown: std::cell::Cell<bool>,
    /// The banner on screen's expiry, from when it has dropped in.
    timer: RefCell<Option<BannerTimer>>,
    /// GNOME's `_userActiveWhileNotificationShown`: the user was active
    /// when the banner on screen dropped in, or has been since. It holds
    /// across an in-place update, which then times out like any banner
    /// shown to an active user.
    user_active: Cell<bool>,
    /// The banner the user expanded (its expand button, the pointer or
    /// Super+N): it stays expanded when an update shows it again, as
    /// GNOME updates the banner in place.
    banner_expanded: Cell<Option<u64>>,
    /// Expands (or collapses) the banner on screen, animated or not.
    banner_expander: RefCell<Option<Expander>>,
    /// The pointer is on the banner (`_pointerInNotification`): it holds
    /// the banner on screen.
    pointer_in: Cell<bool>,
    /// The keyboard is the banner's because the pointer came onto it: it
    /// goes back once the pointer has left (Super+N's does not).
    hover_focus: Cell<bool>,
    /// The banner's reply field, when it offers one (a Tuna addition).
    reply: RefCell<Option<ReplyField>>,
    /// The reply field is open: it holds the keyboard and the banner.
    replying: Cell<bool>,
    /// The groups the user expanded.
    expanded: RefCell<HashSet<GroupKey>>,
    /// The list's cards the user expanded: they stay so as the list is
    /// rebuilt around them, as GNOME keeps each message's widget.
    cards_expanded: RefCell<HashSet<u64>>,
    /// Expands (or collapses) each card in the list, with its group. A
    /// collapsed group's top card is not here: its twin in the expanded
    /// group is.
    card_expanders: RefCell<HashMap<u64, (GroupKey, Expander)>>,
    group_widgets: RefCell<HashMap<GroupKey, Rc<crate::group_animation::Group>>>,
    /// The history list's widgets lag the store: they are built only while
    /// the list is on screen, and when it next maps.
    history_stale: Cell<bool>,
    /// What the list last showed; `None` until the first refresh.
    shown: RefCell<Option<Shown>>,
    local_actions: RefCell<ActionDispatch>,
    /// Listed notifications whose banner the user closed.
    closed: RefCell<HashSet<u64>>,
    /// The next banner expiry (a one-shot timeout).
    deadline: RefCell<Option<glib::SourceId>>,
    /// The next try at the bus while it is not ours.
    bus_retry: RefCell<Option<glib::SourceId>>,
    user_watch: Cell<UserWatch>,
    user_watch_signal: RefCell<Option<gio::SignalSubscription>>,
    /// Told when Do Not Disturb turns on or off.
    dnd_changed: RefCell<Vec<DndListener>>,
    /// The date menu is open: banners hide (`MessageTray.bannerBlocked`).
    banner_blocked: Cell<bool>,
    /// The session is locked: GNOME's lock screen session mode has no
    /// notifications (`sessionMode.hasNotifications`), so no banner
    /// shows and arrivals wait unseen for the lock screen's list.
    locked: Cell<bool>,
    /// Told when what the lock screen shows may have changed.
    lock_changed: RefCell<Option<LockListener>>,
    /// The lock screen's sources at the last look, and their entries.
    lock_cache: RefCell<(Vec<LockSource>, Vec<LockEntry>)>,
    /// GNOME Settings' notification keys, global (under "") and per app,
    /// watched so a change applies at once, as messageTray.js's policies
    /// re-read their keys on `changed`. `None` (tests) watches nothing.
    policy_watch: RefCell<Option<HashMap<String, gio::Settings>>>,
    /// A policy change is waiting for its idle.
    policy_idle: Cell<bool>,
    /// Runs after an `org.gtk.Notifications` action.
    gtk_activated: RefCell<Option<GtkActivated>>,
}

/// The inline reply field of the banner on screen: opening it swaps the
/// action buttons for the entry and its Send button.
struct ReplyField {
    buttons: gtk::Box,
    row: gtk::Box,
    entry: gtk::Entry,
}

/// Whether an action's button opens a reply field instead of invoking the
/// action: the freedesktop `inline-reply` key, or an
/// `org.gtk.Notifications` button whose purpose is a typed reply. Never
/// while the session is locked.
fn takes_reply(n: &Notification, action: &str, locked: bool) -> bool {
    !locked
        && match n.gtk() {
            Some(origin) => origin.takes_reply(action),
            None => action == INLINE_REPLY,
        }
}

/// Whether an action gets no button at all: an `org.gtk.Notifications`
/// reply button while locked, which as a plain button would activate the
/// app without the text it expects.
fn hides_reply(n: &Notification, action: &str, locked: bool) -> bool {
    locked && n.gtk().is_some_and(|origin| origin.takes_reply(action))
}

/// The action buttons a date-menu card shows expanded: those still to be
/// used, but for the default (a press on the message itself) and a typed
/// reply, which only the banner takes. None for a notice of the shell's own
/// whose actions are spent with its banner ([`ActionDispatch`]), that is, one
/// not `kept`.
fn list_buttons(n: &Notification, kept: bool) -> Vec<&NotificationAction> {
    if n.shell_owned() && !kept {
        return Vec::new();
    }
    let pending = n.pending_actions();
    n.actions()
        .iter()
        .filter(|a| {
            a.id != "default" && pending.contains(&a.id.as_str()) && !takes_reply(n, &a.id, false)
        })
        .collect()
}

/// Told when Do Not Disturb turns on or off.
type DndListener = Box<dyn Fn(bool)>;

/// After an `org.gtk.Notifications` notification's action: the app id,
/// and whether to open the app (GNOME's `source.open()`). The shell then
/// hides the overview and closes the calendar, as GNOME does.
type GtkActivated = Rc<dyn Fn(&str, bool)>;

/// Sets a card expanded or not; the second argument animates it.
type Expander = Rc<dyn Fn(bool, bool)>;

/// A notification card's widgets.
struct Card {
    widget: gtk::Box,
    close: gtk::Button,
    summary: gtk::Label,
    /// The body line, absent for an empty body.
    body: Option<gtk::Label>,
}

/// One notification as GNOME 51 draws it (messageList.js
/// NotificationMessage): a header with the source icon, app name, time
/// and close button, then the title and body. Banner and list cards
/// alike carry GNOME's message role (`Atk.Role.NOTIFICATION`, GTK's
/// alert). Delete or BackSpace with the keyboard focus on the card
/// presses Close, as GNOME's Message binds them (`_closeIfAllowed`).
fn card(n: &Notification) -> Card {
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .accessible_role(gtk::AccessibleRole::Alert)
        .build();
    card.add_css_class("message");
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    header.add_css_class("message-header");
    let (title, gicon) = source_of(n);
    let icon = gtk::Image::new();
    icon.add_css_class("message-source-icon");
    icon.set_pixel_size(16);
    match gicon {
        Some(gicon) => icon.set_from_gicon(&gicon),
        None => icon.set_visible(false),
    }
    header.append(&icon);
    let source = gtk::Label::new(Some(&title));
    source.add_css_class("message-source-title");
    header.append(&source);
    let age = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
        .saturating_sub(n.received());
    let time = gtk::Label::new(Some(&crate::logic::time_span(age)));
    time.add_css_class("event-time");
    time.set_hexpand(true);
    time.set_xalign(0.0);
    header.append(&time);
    let close = gtk::Button::from_icon_name("window-close-symbolic");
    close.add_css_class("message-close-button");
    close.set_valign(gtk::Align::Center);
    close.update_property(&[gtk::accessible::Property::Label("Close")]);
    header.append(&close);
    card.append(&header);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
    content.add_css_class("message-content");
    content.set_hexpand(true);
    // The notification's own icon beside its text (messageList.js
    // Message `_icon`): 48px, or a symbolic one 16px on a round tint.
    let image = source_icon(n.image()).map(|gicon| {
        let image = gtk::Image::from_gicon(&gicon);
        image.add_css_class("message-icon");
        image.set_valign(gtk::Align::Start);
        let symbolic = gicon
            .downcast_ref::<gio::ThemedIcon>()
            .is_some_and(|t| t.names().iter().any(|n| n.ends_with("-symbolic")));
        if symbolic {
            image.add_css_class("message-themed-icon");
            image.set_pixel_size(16);
        } else {
            image.set_pixel_size(48);
        }
        image
    });
    let summary = gtk::Label::new(Some(n.summary()));
    summary.add_css_class("message-title");
    summary.set_xalign(0.0);
    summary.set_wrap(true);
    summary.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    summary.set_max_width_chars(48);
    content.append(&summary);
    let text = n.body_text();
    let body = (!text.is_empty()).then(|| {
        let body = gtk::Label::new(None);
        // One paragraph, as messageList.js's `set body` makes it: a
        // collapsed body is one line whatever breaks it was sent with.
        body.set_markup(&n.body_pango().replace('\n', " "));
        // Make the links' accessibles as the card enters a window. Left to
        // GTK (4.22.5), they are made while an assistive tool's first read
        // registers the label, and register it a second time; that entry
        // outlives the card, and the next tool to connect aborts the shell
        // (#2385). Before the label has a root it is too early: GTK sets
        // the label's accessible role then, which must not be in use yet.
        body.connect_root_notify(|body| {
            if body.root().is_some() {
                let _ = body.first_accessible_child();
            }
        });
        body.add_css_class("message-body");
        body.set_xalign(0.0);
        body.set_wrap(true);
        body.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        body.set_max_width_chars(48);
        content.append(&crate::transient::MotionBin::wrapped(&body));
        body
    });
    match image {
        Some(image) => {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            row.add_css_class("message-box");
            row.append(&image);
            row.append(&content);
            card.append(&row);
        }
        None => card.append(&content),
    }
    card.update_property(&[gtk::accessible::Property::Label(n.summary())]);
    if !text.is_empty() {
        card.update_property(&[gtk::accessible::Property::Description(&text)]);
    }
    let keys = gtk::EventControllerKey::new();
    {
        let close = close.downgrade();
        keys.connect_key_pressed(move |_, key, _, state| match close.upgrade() {
            Some(close)
                if closes_message(key, state) && close.is_visible() && close.is_sensitive() =>
            {
                close.emit_clicked();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
    }
    card.add_controller(keys);
    Card {
        widget: card,
        close,
        summary,
        body,
    }
}

/// What decides whether a card's expand button is drawn. Hidden by
/// opacity, it keeps its place and stays in the accessible tree.
struct ExpandLook {
    /// There is more to see, or the card is expanded.
    more: Cell<bool>,
    /// The pointer is on the card. Only a banner follows it: a date-menu
    /// card counts as always under it.
    pointer: Cell<bool>,
}

impl ExpandLook {
    fn list() -> Rc<Self> {
        Rc::new(Self {
            more: Cell::new(true),
            pointer: Cell::new(true),
        })
    }

    fn banner(pointer: bool) -> Rc<Self> {
        Rc::new(Self {
            more: Cell::new(false),
            pointer: Cell::new(pointer),
        })
    }

    fn opacity(&self) -> f64 {
        if self.more.get() && self.pointer.get() {
            1.0
        } else {
            0.0
        }
    }

    fn point(&self, on: bool, expand: &glib::WeakRef<gtk::Button>) {
        self.pointer.set(on);
        if let Some(expand) = expand.upgrade() {
            expand.set_opacity(self.opacity());
        }
    }
}

/// Give a banner's action buttons equal widths, unless that would widen
/// the card: a homogeneous row asks for its widest button once per button.
/// The room there is, is known once the row is laid out.
fn share_equally_when_they_fit(row: &gtk::Box) {
    row.connect_map(|row| {
        row.add_tick_callback(|row, _| {
            if row.width() == 0 {
                return glib::ControlFlow::Continue;
            }
            let (mut widest, mut count) = (0, 0);
            let mut child = row.first_child();
            while let Some(button) = child {
                widest = widest.max(button.measure(gtk::Orientation::Horizontal, -1).1);
                count += 1;
                child = button.next_sibling();
            }
            row.set_homogeneous(count * widest + (count - 1) * row.spacing() <= row.width());
            glib::ControlFlow::Break
        });
    });
}

/// Make `card` GNOME's collapsible `Message`: a one-line title and body,
/// no `actions`, until expanded (the body up to six lines, the actions
/// below). Returns the header's expand button, for the caller to connect,
/// and what sets the card expanded or not; `changed` hears each change.
///
/// An St.Button takes no keyboard focus (messageList.js builds the expand
/// button without `can_focus`): Super+N expands a banner, and Tab from it
/// reaches Close. A list card has no such key, so with `keyboard` its
/// button takes the focus while there is more to see.
fn collapsible(
    card: &Card,
    actions: Option<&gtk::Box>,
    keyboard: bool,
    look: Rc<ExpandLook>,
    changed: impl Fn(bool) + 'static,
) -> (gtk::Button, Expander) {
    card.summary.set_wrap(false);
    card.summary.set_ellipsize(gtk::pango::EllipsizeMode::End);
    if let Some(body) = &card.body {
        body.set_ellipsize(gtk::pango::EllipsizeMode::End);
    }
    let arrow = crate::transient::MotionBin::new(&gtk::Image::from_icon_name(
        "notification-expand-symbolic",
    ));
    let expand = gtk::Button::builder().child(&arrow).build();
    expand.add_css_class("image-button");
    expand.add_css_class("message-expand-button");
    expand.set_valign(gtk::Align::Center);
    expand.update_property(&[gtk::accessible::Property::Label("Expand")]);
    expand.set_focusable(false);
    expand.set_opacity(look.opacity());
    if let Some(header) = card.close.parent() {
        expand.insert_before(&header, Some(&card.close));
    }
    // The body eases its height inside the bin that clips it.
    let body_bin = card
        .body
        .as_ref()
        .and_then(|b| b.parent().and_downcast::<crate::transient::MotionBin>());
    // GNOME's action bin scales in under the body as it expands.
    let action_bin = actions.map(|area| {
        let bin = crate::transient::MotionBin::new(area);
        card.widget.append(&bin);
        bin
    });
    let has_actions = action_bin.is_some();
    let expansion = crate::card_expand::CardExpansion::new(
        card.body.as_ref().zip(body_bin.as_ref()),
        action_bin.as_ref(),
        &arrow,
    );
    let (widget, button, body) = (
        card.widget.downgrade(),
        expand.downgrade(),
        card.body.as_ref().map(|b| b.downgrade()),
    );
    let set_expanded: Expander = Rc::new(move |on, animate| {
        let (Some(widget), Some(expand)) = (widget.upgrade(), button.upgrade()) else {
            return;
        };
        if on {
            widget.add_css_class("expanded");
        } else {
            widget.remove_css_class("expanded");
        }
        expand.update_state(&[gtk::accessible::State::Expanded(Some(on))]);
        // `_updateExpandButton`: shown while there is more to see (an
        // ellipsized body or actions) or it is expanded; it keeps its
        // place either way. The body's layout is known once laid out, on
        // the next frame, and a collapsing one only once it has shrunk.
        let (body, expand, look) = (body.clone(), expand.downgrade(), look.clone());
        expansion.set(on, animate, move || {
            let Some(expand) = expand.upgrade() else {
                return;
            };
            let body = body.and_then(|b| b.upgrade());
            let look = look.clone();
            expand.add_tick_callback(move |expand, _| {
                if body.as_ref().is_some_and(|b| b.width() == 0) {
                    return glib::ControlFlow::Continue;
                }
                let ellipsized = body.as_ref().is_some_and(|b| b.layout().is_ellipsized());
                let can = has_actions || on || ellipsized;
                look.more.set(can);
                expand.set_opacity(look.opacity());
                expand.set_focusable(keyboard && can);
                glib::ControlFlow::Break
            });
        });
        changed(on);
    });
    (expand, set_expanded)
}

/// What a screen reader says when a banner arrives. GNOME's banner is an
/// ATK `NOTIFICATION` (messageList.js), which Orca presents on showing as
/// its role name, then the message's labels: source, title and body.
pub fn announcement(source: &str, summary: &str, body: &str) -> String {
    let mut text = String::from("Notification");
    for part in [source, summary, body] {
        if !part.is_empty() {
            text.push_str(", ");
            text.push_str(part);
        }
    }
    text
}

fn read_aloud_text(source: &str, summary: &str, body: &str) -> String {
    [source, summary, body]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(". ")
}

fn reads_notifications_aloud() -> bool {
    tuna_read_aloud::settings::open()
        .is_some_and(|s| s.boolean(tuna_read_aloud::settings::READ_NOTIFICATIONS))
}

/// messageList.js's Message key bindings: BackSpace and Delete, without
/// modifiers, close the focused message.
pub fn closes_message(key: gtk::gdk::Key, state: gtk::gdk::ModifierType) -> bool {
    use gtk::gdk::{Key, ModifierType};
    let mods = state
        & (ModifierType::SHIFT_MASK
            | ModifierType::CONTROL_MASK
            | ModifierType::ALT_MASK
            | ModifierType::SUPER_MASK);
    mods.is_empty() && matches!(key, Key::Delete | Key::KP_Delete | Key::BackSpace)
}

/// A notification's source name and icon: the app's own when its
/// desktop entry is known, else the sender's name and app_icon
/// (notificationDaemon.js).
fn source_of(n: &Notification) -> (String, Option<gio::Icon>) {
    let app = (!n.desktop_entry().is_empty())
        .then(|| desktop_app(n.desktop_entry()))
        .flatten();
    match app {
        Some(app) => (app.name.clone(), app.icon.as_deref().and_then(source_icon)),
        None => (n.app().to_owned(), source_icon(n.icon())),
    }
}

/// The installed app a desktop id names, if any (a `desktop-entry` hint,
/// a media player's `DesktopEntry`).
pub(crate) fn desktop_app(id: &str) -> Option<tuna_shell_host::apps::AppEntry> {
    tuna_shell_host::apps::default_app_dirs()
        .into_iter()
        .map(|dir| dir.join(format!("{id}.desktop")))
        .find(|path| path.is_file())
        .and_then(|path| tuna_shell_host::apps::entry_from_file(&path))
}

/// A `Notify` app_icon as GNOME reads it: a file URI, an absolute path,
/// or an icon name.
pub(crate) fn source_icon(icon: &str) -> Option<gio::Icon> {
    if icon.is_empty() {
        None
    } else if icon.starts_with("file://") {
        Some(gio::FileIcon::new(&gio::File::for_uri(icon)).upcast())
    } else if icon.starts_with('/') {
        Some(gio::FileIcon::new(&gio::File::for_path(icon)).upcast())
    } else {
        Some(gio::ThemedIcon::new(icon).upcast())
    }
}

/// The installed app info an activation token for `app_id` is minted
/// with, as GNOME passes `app.get_app_info()`; `None` when no desktop
/// entry names it (GLib 2.82+ mints a token without one, as the tray
/// does). Never a `create_from_commandline` info: GLib gives that no key
/// file, and GDK's Wayland launch context reads `X-Flatpak` from every
/// desktop app info, logging `g_key_file_get_string: assertion
/// 'key_file != NULL' failed` (#1623). Installed infos carry their key
/// file and desktop id, so the token also names the app.
fn activation_app_info(
    app_id: &str,
    installed: impl IntoIterator<Item = gio::AppInfo>,
) -> Option<gio::AppInfo> {
    if app_id.is_empty() {
        return None;
    }
    installed
        .into_iter()
        .find(|info| info.id().is_some_and(|id| names_app(&id, app_id)))
}

/// Whether desktop id `desktop_id` (`org.example.App.desktop`) is the
/// app a notification names as `app_id`, with or without `.desktop`.
fn names_app(desktop_id: &str, app_id: &str) -> bool {
    desktop_id.strip_suffix(".desktop").unwrap_or(desktop_id)
        == app_id.strip_suffix(".desktop").unwrap_or(app_id)
}

impl NotifyUi {
    /// Build the surfaces and claim the bus.
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let center = Arc::new(Mutex::new(NotificationCenter::load_system()));
        // GNOME Settings' notification policy, read live on every
        // arrival and banner (#348); a restart hides whatever an app
        // disabled since it was filed, and restores what it enabled.
        if let Ok(mut filed) = center.lock() {
            filed.set_policy(Arc::new(GioPolicyStore::new()));
            filed.apply_policy();
        }
        let ui = Self::build(app, center, true);
        *ui.policy_watch.borrow_mut() = Some(HashMap::new());
        ui.watch_policy();
        ui
    }

    // Tests use an in-memory center and ordinary GTK window. Production
    // always retains the layer-shell surface, persisted notification store
    // and GNOME's notification policy.
    pub(crate) fn build(
        app: &gtk::Application,
        center: Arc<Mutex<NotificationCenter>>,
        layered: bool,
    ) -> Rc<Self> {
        let mut bus = NotificationBus::new(center.clone());
        // The policy store reads and registers through GSettings: file
        // wire arrivals on the GTK main loop, never a zbus thread.
        bus.deliver_in(glib::MainContext::default());
        // Wire arrivals (on zbus threads) wake the main loop; a wake
        // already queued covers any that follow it.
        let (wake, woken) = async_channel::bounded::<()>(1);
        bus.on_change(move || {
            let _ = wake.try_send(());
        });
        // An app. action whose app owns no bus name (ServiceUnknown) falls
        // back to opening the app on the GTK main loop.
        let (open_tx, open_rx) = async_channel::unbounded::<String>();
        bus.on_open_app(move |app_id: &str| {
            let _ = open_tx.try_send(app_id.to_owned());
        });
        // An app a notification activates gets an activation token, as
        // GNOME's `global.create_app_launch_context()` mints one.
        // GNOME's `context.get_startup_notify_id(app.get_app_info(), [])`.
        bus.activation_tokens(Box::new(|app_id: &str| {
            let info = activation_app_info(app_id, gio::AppInfo::all());
            gtk::gdk::Display::default()?
                .app_launch_context()
                .startup_notify_id(info.as_ref(), &[])
                .map(String::from)
        }));

        let banner_window = gtk::ApplicationWindow::new(app);
        banner_window.add_css_class("tuna-banners");
        if layered {
            banner_window.init_layer_shell();
            banner_window.set_layer(Layer::Overlay);
            banner_window.set_namespace(Some(tuna_shell_control::GTK_BANNERS_NAMESPACE));
            banner_window.set_anchor(Edge::Top, true);
            // The card's own 4px margin puts it 4px under the bar (GNOME).
            banner_window.set_margin(Edge::Top, 0);
            banner_window.set_keyboard_mode(KeyboardMode::None);
        }
        banner_window.set_title(Some("Notifications"));
        let banner_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let banner_bin = crate::transient::MotionBin::new(&banner_box);
        banner_window.set_child(Some(&banner_bin));

        // Calendar pane, GNOME 51's CalendarMessageList: the placeholder
        // overlaid on the list, and a controls row holding only Clear (Do
        // Not Disturb lives in quick settings).
        let pane = gtk::Box::new(gtk::Orientation::Vertical, 0);
        pane.add_css_class("message-list");
        let overlay = gtk::Overlay::new();
        overlay.set_vexpand(true);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list.add_css_class("message-view");
        // Every message keeps its natural height, as in GNOME's
        // St.ScrollView, once the list outgrows the pane (#1561). A
        // viewport's default MINIMUM policy hands the list only its
        // minimum height, which squeezes each collapsed group (a scrolled
        // window, its minimum near nothing) down to its top card's header
        // and lets single cards spill over the next.
        let viewport = gtk::Viewport::builder()
            .vscroll_policy(gtk::ScrollablePolicy::Natural)
            .child(&list)
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .child(&viewport)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        column.append(&scroller);
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        controls.add_css_class("message-list-controls");
        let clear = gtk::Button::with_label("Clear");
        clear.add_css_class("message-list-clear-button");
        clear.set_halign(gtk::Align::Start);
        // GNOME 51's accessible name. GtkButton labels itself by its
        // text, which would win over the Label property.
        clear.reset_relation(gtk::AccessibleRelation::LabelledBy);
        clear.update_property(&[gtk::accessible::Property::Label("Clear all notifications")]);
        controls.append(&clear);
        column.append(&controls);
        overlay.set_child(Some(&column));
        let empty = gtk::Box::new(gtk::Orientation::Vertical, 0);
        empty.add_css_class("message-list-placeholder");
        empty.set_halign(gtk::Align::Center);
        empty.set_valign(gtk::Align::Center);
        empty.set_can_target(false);
        let bell = gtk::Image::from_icon_name("no-notifications-symbolic");
        bell.set_pixel_size(96);
        let none = gtk::Label::new(Some("No Notifications"));
        empty.append(&bell);
        empty.append(&none);
        overlay.add_overlay(&empty);
        pane.append(&overlay);

        let ui = Rc::new(Self {
            center,
            bus: RefCell::new(bus),
            banner_window,
            banner_box,
            banner_bin,
            banner_motion: crate::transient::Player::new("banner"),
            tray: Cell::new(TrayState::Hidden),
            showing: Cell::new(None),
            expired: Cell::new(None),
            pane,
            list,
            empty,
            clear,
            clear_bound: std::cell::Cell::new(false),
            placeholder_shown: std::cell::Cell::new(true),
            timer: RefCell::new(None),
            user_active: Cell::new(false),
            banner_expanded: Cell::new(None),
            banner_expander: RefCell::new(None),
            pointer_in: Cell::new(false),
            hover_focus: Cell::new(false),
            reply: RefCell::new(None),
            replying: Cell::new(false),
            expanded: RefCell::new(HashSet::new()),
            cards_expanded: RefCell::new(HashSet::new()),
            card_expanders: RefCell::new(HashMap::new()),
            group_widgets: RefCell::new(HashMap::new()),
            history_stale: Cell::new(false),
            shown: RefCell::new(None),
            local_actions: RefCell::new(ActionDispatch::default()),
            closed: RefCell::default(),
            deadline: RefCell::new(None),
            bus_retry: RefCell::new(None),
            user_watch: Cell::new(UserWatch::Off),
            user_watch_signal: RefCell::new(None),
            dnd_changed: RefCell::new(Vec::new()),
            banner_blocked: Cell::new(false),
            locked: Cell::new(false),
            lock_changed: RefCell::new(None),
            lock_cache: RefCell::default(),
            policy_watch: RefCell::new(None),
            policy_idle: Cell::new(false),
            media_hooks: RefCell::new(None),
            media_rows: RefCell::default(),
            gtk_activated: RefCell::new(None),
        });
        {
            let weak = Rc::downgrade(&ui);
            glib::spawn_future_local(async move {
                while woken.recv().await.is_ok() {
                    let Some(ui) = weak.upgrade() else {
                        break;
                    };
                    ui.update();
                }
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            glib::spawn_future_local(async move {
                while let Ok(app_id) = open_rx.recv().await {
                    let Some(ui) = weak.upgrade() else {
                        break;
                    };
                    ui.gtk_followup(&Invoked::Gtk {
                        app_id,
                        open_app: true,
                    });
                }
            });
        }
        {
            // Escape on the focused banner (messageTray.js binds it on the
            // tray): release the keyboard and expire the banner, which
            // slides out and stays in the list (`_expireNotification`).
            let keys = gtk::EventControllerKey::new();
            let weak = Rc::downgrade(&ui);
            keys.connect_key_pressed(move |_, key, _, _| {
                if key != gtk::gdk::Key::Escape {
                    return glib::Propagation::Proceed;
                }
                if let Some(me) = weak.upgrade() {
                    me.expire_banner();
                }
                glib::Propagation::Stop
            });
            ui.banner_window.add_controller(keys);
        }
        {
            let me = ui.clone();
            ui.clear.connect_clicked(move |_| {
                if let Ok(mut center) = me.center.lock() {
                    center.clear_history();
                }
                me.refresh();
            });
        }
        {
            // Opening the calendar maps the list: build what changed while
            // it was hidden before its first frame.
            let weak = Rc::downgrade(&ui);
            ui.list.connect_map(move |_| {
                if let Some(me) = weak.upgrade() {
                    me.sync_history();
                }
            });
            // The last message can still be zooming out as the calendar
            // closes: unmapped, it never finishes. Not from inside the
            // unmap, since the placeholder hides the list.
            let weak = Rc::downgrade(&ui);
            ui.list.connect_unmap(move |_| {
                let weak = weak.clone();
                glib::idle_add_local_once(move || {
                    if let Some(me) = weak.upgrade() {
                        me.sync_notification_placeholder();
                    }
                });
            });
        }
        ui.update();
        ui
    }

    /// Post the shell's own notification under a GNOME source name and
    /// icon (screenshots: "Screenshot", `screenshot-recorded-symbolic`).
    pub fn post(self: &Rc<Self>, app: &str, icon: &str, summary: &str, body: &str) {
        self.post_replacing(app, icon, summary, body, Urgency::Normal, None);
    }

    /// Post, or with `replaces` naming a live notification update it in
    /// place, as a shell source updates its resident notification
    /// (`notification.set()` then `source.addNotification()`): the list
    /// entry takes the new text, and its banner shows again, in place
    /// when it is the one on screen. Returns the notification's id
    /// (`None` when the store is unreachable).
    pub fn post_replacing(
        self: &Rc<Self>,
        app: &str,
        icon: &str,
        summary: &str,
        body: &str,
        urgency: Urgency,
        replaces: Option<u64>,
    ) -> Option<u64> {
        self.post_with_actions(app, icon, summary, body, &[], urgency, replaces)
    }

    /// Post the shell's own notification WITH invokable actions, returning
    /// the center id (None when the store is unreachable). `replaces`
    /// updates a live one in place as [`Self::post_replacing`] does; its
    /// actions are replaced too. The banner renders one button per
    /// action; a press runs the bus invoke first (per-key replay guard +
    /// banner dismiss + signal) and then the local handler, retiring all
    /// sibling keys on success.
    #[allow(clippy::too_many_arguments)]
    pub fn post_with_actions(
        self: &Rc<Self>,
        app: &str,
        icon: &str,
        summary: &str,
        body: &str,
        actions: &[(String, String)],
        urgency: Urgency,
        replaces: Option<u64>,
    ) -> Option<u64> {
        let id = {
            let mut center = self.center.lock().ok()?;
            let listed = actions
                .iter()
                .map(|(id, label)| NotificationAction {
                    id: id.clone(),
                    label: label.clone(),
                })
                .collect();
            let id = center.notify(app, summary, body, listed, urgency, replaces);
            center.set_source(id, icon, "");
            id
        };
        self.local_actions.borrow_mut().keep_buttons(id, actions);
        self.closed.borrow_mut().remove(&id);
        // Arms the new banner's expiry, as for any other arrival.
        self.update();
        Some(id)
    }

    /// Drop a confirmation of ours with its banner.
    pub fn transient(self: &Rc<Self>, id: u64) {
        if let Ok(mut center) = self.center.lock() {
            center.set_transient(id);
        }
        self.update();
    }

    /// Post the shell's own notification under an app's source, whose
    /// notification policy decides it (gnome-shell's
    /// `NotificationPolicy.newForApp(app)` sources); `desktop_id` names
    /// the app, empty for none. Activating it runs the "default" handler
    /// registered with [`Self::on_notification_action`]. Returns its id
    /// (`None` when the store is unreachable).
    pub fn post_for_app(
        self: &Rc<Self>,
        desktop_id: &str,
        app: &str,
        icon: &str,
        summary: &str,
        body: &str,
    ) -> Option<u64> {
        let default = NotificationAction {
            id: "default".to_owned(),
            label: String::new(),
        };
        let id = self.center.lock().ok()?.notify_for_app(
            desktop_id,
            app,
            icon,
            summary,
            body,
            vec![default],
        );
        // Arms the new banner's expiry, as for any other arrival.
        self.update();
        Some(id)
    }

    /// Whether a notification is still the user's to see: listed, its
    /// banner not closed by the user and none of its actions used. One
    /// that timed out, or that Do Not Disturb kept quiet, still is.
    pub fn is_live(&self, id: u64) -> bool {
        !self.closed.borrow().contains(&id)
            && self.center.lock().is_ok_and(|center| {
                center
                    .history()
                    .iter()
                    .any(|n| n.id == id && n.pending_actions().len() == n.actions().len())
            })
    }

    /// Change a notification's text in place, as `notification.set()`
    /// does: no new banner.
    pub fn retext(self: &Rc<Self>, id: u64, summary: &str, body: &str) {
        if let Ok(mut center) = self.center.lock() {
            center.retext(id, summary, body);
        }
        self.refresh();
    }

    /// Remove a shell-own notification from the list and any banner it
    /// holds (GNOME's `notification.destroy()`).
    pub fn remove_notification(self: &Rc<Self>, id: u64) {
        self.remove(&[id]);
    }

    /// What runs after an `org.gtk.Notifications` notification's action
    /// or default activation: open the app when asked, hide the overview
    /// and close the calendar.
    pub fn on_gtk_activated(&self, f: GtkActivated) {
        *self.gtk_activated.borrow_mut() = Some(f);
    }

    /// Hide the overview and close the calendar, as a notification's action
    /// that opens something of the shell's own does.
    pub fn close_calendar(&self) {
        self.gtk_followup(&Invoked::Gtk {
            app_id: String::new(),
            open_app: false,
        });
    }

    /// Follow up a bus invocation that reached an app's notification.
    fn gtk_followup(&self, invoked: &Invoked) {
        if let Invoked::Gtk { app_id, open_app } = invoked {
            let hook = self.gtk_activated.borrow().clone();
            if let Some(hook) = hook {
                hook(app_id, *open_app);
            }
        }
    }

    /// The user has used the notification `id`: it is seen, and a banner
    /// still waiting for it never drops in, as messageTray.js drops
    /// acknowledged ones from its queue. Call it before anything that can
    /// close the date menu, which lets the waiting banners in. One that
    /// `stays` keeps a banner already on screen.
    fn settle_banner(&self, id: u64, stays: bool) {
        let on_screen = matches!(self.tray.get(), TrayState::Showing | TrayState::Shown)
            && self.showing.get() == Some(id);
        if let Ok(mut center) = self.center.lock() {
            center.acknowledge(&[id]);
            if !(stays && on_screen) {
                let _ = center.dismiss(id);
            }
        }
    }

    /// Run the action `key` of the notification `id`, as messageTray.js
    /// `addAction` does: bus first, whose per-key replay guard rejects
    /// unknown and used keys, then the shell's own callback, which fires
    /// only for an admitted shell-own (id, key) pair and retires its
    /// siblings. Returns whether the notification now goes: it ran and is
    /// not resident. The caller removes it, after the dispatch: the bus
    /// finds the app of an `org.gtk.Notifications` one in the store.
    /// Nothing runs while the session is locked.
    fn press(&self, id: u64, key: &str) -> bool {
        if self.locked.get() {
            return false;
        }
        let resident = self.center.lock().is_ok_and(|center| {
            let mut history = center.history().iter();
            history.any(|n| n.id == id && n.resident())
        });
        let invoked = self.bus.borrow().invoke_action(id as u32, key);
        let Ok(invoked) = invoked else {
            return false;
        };
        self.settle_banner(id, resident);
        self.dispatch_local_action(id, key);
        self.gtk_followup(&invoked);
        !resident
    }

    /// Activate the notification `id`, as messageTray.js `activate()`: its
    /// default action, else its installed app opens (never for a notice of
    /// the shell's own) and takes the other notifications it sent with
    /// `Notify` away, unless they are resident (notificationDaemon.js
    /// `source.open()`); without an installed app, it clears the other
    /// non-resident `Notify` notifications from the same sending process
    /// and app name when known. Returns whether the notification now goes,
    /// for the caller to remove, or else to refresh. One already gone or a
    /// locked session does nothing.
    fn activate(&self, id: u64) -> bool {
        if self.locked.get() {
            return false;
        }
        let found = self.center.lock().ok().and_then(|center| {
            let n = center.history().iter().find(|n| n.id == id)?;
            let app = (!n.shell_owned() && !n.app_id().is_empty()).then(|| n.app_id().to_owned());
            let has_default = n.actions().iter().any(|a| a.id == "default");
            let others: Vec<u64> = if has_default || n.shell_owned() || n.gtk().is_some() {
                Vec::new()
            } else if let Some(app_id) = app.as_deref() {
                // Only a `Notify` one gets here with an app: the
                // org.gtk.Notifications ones all have a default action.
                center
                    .history()
                    .iter()
                    .filter(|o| o.id != id && o.app_id() == app_id)
                    .filter(|o| !o.resident() && !o.shell_owned() && o.gtk().is_none())
                    .map(|o| o.id)
                    .collect()
            } else if let Some(pid) = n.sender_pid() {
                center
                    .history()
                    .iter()
                    .filter(|o| {
                        o.id != id
                            && o.app_id().is_empty()
                            && o.sender_pid() == Some(pid)
                            && o.app() == n.app()
                    })
                    .filter(|o| !o.resident() && !o.shell_owned() && o.gtk().is_none())
                    .map(|o| o.id)
                    .collect()
            } else {
                Vec::new()
            };
            Some((has_default, app, n.resident(), others))
        });
        let Some((has_default, app, resident, others)) = found else {
            return false;
        };
        if has_default {
            // A default action already used leaves nothing to run.
            self.press(id, "default");
        } else {
            self.settle_banner(id, resident);
            for &other in &others {
                self.settle_banner(other, false);
            }
            if let Some(app_id) = app {
                self.gtk_followup(&Invoked::Gtk {
                    app_id,
                    open_app: true,
                });
            }
            self.forget(&others);
        }
        !resident
    }

    /// Make the message of the notification `id` GNOME's focusable button
    /// (messageList.js): a click on it, or Enter or Space with the keyboard
    /// focus on it, calls `activate`. A click on a link in its `body` opens
    /// only the link, and its buttons keep their own clicks and keys.
    fn activatable(
        self: &Rc<Self>,
        id: u64,
        message: &gtk::Box,
        body: Option<&gtk::Label>,
        activate: Rc<dyn Fn()>,
    ) {
        message.set_focusable(true);
        let link_opened = Rc::new(Cell::new(false));
        self.open_links(id, body, link_opened.clone());
        let click = gtk::GestureClick::new();
        {
            let link_opened = link_opened.clone();
            click.connect_pressed(move |_, _, _, _| link_opened.set(false));
        }
        {
            let activate = activate.clone();
            click.connect_released(move |_, _, _, _| {
                if !link_opened.replace(false) {
                    activate();
                }
            });
        }
        message.add_controller(click);
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |keys, key, _, _| {
            use gtk::gdk::Key;
            // Only the message's own focus: its buttons handle their keys.
            let on_message = keys.widget().is_some_and(|message| message.is_focus());
            match key {
                Key::Return | Key::KP_Enter | Key::space if on_message => {
                    activate();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        message.add_controller(keys);
    }

    /// Open the links in the `body` of the notification `id` with their
    /// default app, then hide the overview and close the calendar as a GTK
    /// activation does.
    /// `opened` is set for the click that did it, which the card's own
    /// click gesture still sees after the label.
    fn open_links(self: &Rc<Self>, id: u64, body: Option<&gtk::Label>, opened: Rc<Cell<bool>>) {
        let Some(body) = body else {
            return;
        };
        let me = Rc::downgrade(self);
        body.connect_activate_link(move |_, uri| {
            opened.set(true);
            let context = tuna_shell_host::apps::application_launch_context();
            if let Err(e) = gio::AppInfo::launch_default_for_uri(uri, Some(&context)) {
                eprintln!("tuna-shell-gtk: could not open a notification's link: {e}");
            }
            if let Some(me) = me.upgrade() {
                me.settle_banner(id, true);
                me.gtk_followup(&Invoked::Gtk {
                    app_id: String::new(),
                    open_app: false,
                });
            }
            glib::Propagation::Stop
        });
    }

    /// Register a local callback for one shell-own (notice, action key).
    pub fn on_notification_action(self: &Rc<Self>, id: u64, action: &str, handler: Rc<dyn Fn()>) {
        self.local_actions
            .borrow_mut()
            .register(id, action, handler);
    }

    /// Forget one notice's local callbacks (replacement/removal).
    pub fn drop_notification_actions(self: &Rc<Self>, id: u64) {
        self.local_actions.borrow_mut().drop_notice(id);
    }

    /// Keep a shell-own notice's callbacks when its banner times out, is
    /// closed or is taken away by the lock screen, so that its listed card,
    /// which then shows its buttons, still works. For an offer that is made
    /// nowhere else. Call it after registering; replacing or removing the
    /// notice ends it.
    pub fn keep_notification_actions(self: &Rc<Self>, id: u64) {
        self.local_actions.borrow_mut().keep(id);
        self.refresh();
    }

    /// Whether the notification `id` keeps its callbacks.
    fn keeps(&self, id: u64) -> bool {
        self.local_actions.borrow().lasting.contains(&id)
    }

    /// Run one registered local callback; false when unadmitted. Only
    /// called after a successful bus invoke (per-key replay guard). A
    /// successful dispatch retires the whole resident, so sibling keys
    /// captured before the press can never fire afterwards.
    fn dispatch_local_action(&self, id: u64, action: &str) -> bool {
        // Its own statement, so that the borrow ends before the call.
        let handler = self.local_actions.borrow_mut().take(id, action);
        handler.inspect(|handler| handler()).is_some()
    }

    /// The banner of `id` ended without an action being used (close
    /// button, timeout, lock screen): its callbacks are retired without
    /// firing, unless they are [kept](Self::keep_notification_actions).
    /// History entries are untouched; unregistered ids are a no-op, so
    /// external notices behave exactly as before.
    fn banner_ended(&self, id: u64) {
        self.local_actions.borrow_mut().banner_ended(id);
    }

    /// The calendar popover's notification pane.
    pub fn pane(&self) -> &gtk::Box {
        &self.pane
    }

    /// GNOME 51 panel.js: the menu in the banners' box (the date menu)
    /// blocks banners while open; they return, if still live, on close.
    pub fn set_banner_blocked(self: &Rc<Self>, on: bool) {
        if self.banner_blocked.replace(on) != on {
            self.refresh();
        }
    }

    /// Turn Do Not Disturb on or off (the quick-settings toggle and the
    /// show-banners key).
    pub fn set_dnd(self: &Rc<Self>, on: bool) {
        let changed = match self.center.lock() {
            Ok(mut center) if center.dnd() != on => {
                center.set_dnd(on);
                true
            }
            _ => false,
        };
        if !changed {
            return;
        }
        self.update();
        for f in self.dnd_changed.borrow().iter() {
            f(on);
        }
    }

    /// Whether Do Not Disturb is on.
    pub fn dnd(&self) -> bool {
        self.center.lock().map(|c| c.dnd()).unwrap_or(false)
    }

    /// Call `f` with the new state whenever Do Not Disturb changes.
    pub fn connect_dnd(&self, f: impl Fn(bool) + 'static) {
        self.dnd_changed.borrow_mut().push(Box::new(f));
    }

    /// GNOME's Super+N expands the current banner and gives it keyboard
    /// focus (`_expandActiveNotification`): the banner itself
    /// (messageList.js's focusable message), not its first button.
    pub fn focus_active(&self) {
        if !self.banner_window.is_visible() {
            return;
        }
        let expander = self.banner_expander.borrow().clone();
        if let Some(expand) = expander {
            expand(true, true);
        }
        self.hover_focus.set(false);
        self.banner_window
            .set_keyboard_mode(KeyboardMode::Exclusive);
        self.banner_window.present();
        self.banner_window.set_focus_visible(true);
        if let Some(banner) = self.banner_box.first_child() {
            banner.grab_focus();
        }
    }

    /// The pointer on the shown banner gives it the keyboard (messageTray.js
    /// `_ensureBannerFocused`), until the pointer has left it. Focus already
    /// inside the banner stays where it is, and a dialog of the shell's that
    /// holds the keyboard keeps it, as GNOME's modal grab does. So does an
    /// open menu, of the shell or an app: the compositor sees to that
    /// (`exclusive_keyboard_layer`).
    fn focus_hovered(&self) {
        let Some(banner) = self.banner_box.first_child() else {
            return;
        };
        let window = &self.banner_window;
        let layered = window.is_layer_window();
        let held = if layered {
            window.keyboard_mode() == KeyboardMode::Exclusive
        } else {
            self.hover_focus.get()
        };
        if self.replying.get() || (!held && another_window_holds_the_keyboard(window)) {
            return;
        }
        if !held {
            self.hover_focus.set(true);
            if layered {
                window.set_keyboard_mode(KeyboardMode::Exclusive);
            }
        }
        let inside = gtk::prelude::GtkWindowExt::focus(window)
            .is_some_and(|focus| focus == banner || focus.is_ancestor(&banner));
        if !held || !inside {
            banner.grab_focus();
        }
    }

    /// A locked session must not keep the banner's exclusive keyboard grab.
    pub fn release_focus(&self) {
        self.hover_focus.set(false);
        if self.banner_window.is_layer_window() {
            self.banner_window.set_keyboard_mode(KeyboardMode::None);
        }
        self.banner_window.set_focus_visible(false);
    }

    /// Open the banner's reply field and give it the keyboard, as
    /// [`focus_active`](Self::focus_active) gives it to the banner.
    fn open_reply(&self) {
        if self.locked.get() {
            return;
        }
        let entry = {
            let reply = self.reply.borrow();
            let Some(reply) = reply.as_ref() else {
                return;
            };
            reply.buttons.set_visible(false);
            reply.row.set_visible(true);
            reply.entry.clone()
        };
        self.replying.set(true);
        if self.banner_window.is_layer_window() {
            self.banner_window
                .set_keyboard_mode(KeyboardMode::Exclusive);
        }
        self.banner_window.present();
        entry.grab_focus_without_selecting();
    }

    /// Collapse the reply field, keeping what was typed: the keyboard goes
    /// back and the banner's time on screen starts over.
    fn close_reply(self: &Rc<Self>) {
        if !self.replying.replace(false) {
            return;
        }
        if let Some(reply) = self.reply.borrow().as_ref() {
            reply.row.set_visible(false);
            reply.buttons.set_visible(true);
        }
        if self.banner_window.is_layer_window() {
            self.release_focus();
        }
        *self.timer.borrow_mut() = None;
        self.update();
    }

    /// Send the reply typed into the banner `id` for its action `key`; the
    /// banner then goes. A blank one is not sent.
    fn send_reply(self: &Rc<Self>, id: u64, key: &str, text: &str) {
        if self.locked.get() || text.trim().is_empty() {
            return;
        }
        let sent = self.bus.borrow().reply(id as u32, key, text);
        if let Ok(invoked) = sent {
            self.dispatch_local_action(id, key);
            self.gtk_followup(&invoked);
        }
        self.refresh();
    }

    /// The reply field for the action `key` of the banner `id`, collapsed: a
    /// one-line entry (Enter sends, Escape collapses) and a Send button. An
    /// update of the banner being replied to keeps what was typed.
    fn reply_field(
        self: &Rc<Self>,
        id: u64,
        key: &str,
        label: &str,
        buttons: &gtk::Box,
    ) -> ReplyField {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.set_visible(false);
        let entry = gtk::Entry::builder()
            .hexpand(true)
            .placeholder_text(label)
            .build();
        entry.update_property(&[gtk::accessible::Property::Label(label)]);
        let send = gtk::Button::with_label("Send");
        send.set_sensitive(false);
        {
            let send = send.downgrade();
            entry.connect_changed(move |entry| {
                if let Some(send) = send.upgrade() {
                    send.set_sensitive(!entry.text().trim().is_empty());
                }
            });
        }
        if let Some(open) = self.reply.borrow().as_ref() {
            if self.replying.get() {
                entry.set_text(&open.entry.text());
                entry.set_position(open.entry.position());
            }
        }
        {
            let (me, key) = (Rc::downgrade(self), key.to_owned());
            entry.connect_activate(move |entry| {
                if let Some(me) = me.upgrade() {
                    me.send_reply(id, &key, &entry.text());
                }
            });
        }
        {
            let (me, entry, key) = (Rc::downgrade(self), entry.downgrade(), key.to_owned());
            send.connect_clicked(move |_| {
                if let (Some(me), Some(entry)) = (me.upgrade(), entry.upgrade()) {
                    me.send_reply(id, &key, &entry.text());
                }
            });
        }
        // Escape collapses the field, not the banner (the window's own
        // handler), and the card's Delete and BackSpace never close it.
        let keys = gtk::EventControllerKey::new();
        let me = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, state| {
            if key == gtk::gdk::Key::Escape {
                if let Some(me) = me.upgrade() {
                    me.close_reply();
                }
                return glib::Propagation::Stop;
            }
            if closes_message(key, state) {
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        row.add_controller(keys);
        row.append(&entry);
        row.append(&send);
        ReplyField {
            buttons: buttons.clone(),
            row,
            entry,
        }
    }

    /// Follow the session lock: while locked no banner shows (GNOME's
    /// lock screen session mode), and on unlock the queue resumes.
    pub fn set_locked(self: &Rc<Self>, locked: bool) {
        if self.locked.replace(locked) != locked {
            // A date menu left open across the lock lists what arrived
            // meanwhile, which `refresh_list` found unchanged on unlock.
            if !locked && self.list.is_mapped() {
                if let Ok(mut center) = self.center.lock() {
                    self.settle_listed(&mut center);
                }
            }
            self.update();
        }
    }

    /// Call `f` whenever what the lock screen shows may have changed: an
    /// arrival, a removal, a banner seen, or a policy key.
    pub fn connect_lock_changed(&self, f: impl Fn() + 'static) {
        *self.lock_changed.borrow_mut() = Some(Box::new(f));
    }

    /// The lock screen's sources now (unlockDialog.js
    /// `NotificationsBox`), by the live policy: per source whether it
    /// shows, its name, icon, unseen count and, only where details are
    /// allowed, titles and bodies.
    pub fn lock_entries(&self) -> Vec<LockEntry> {
        let Ok(center) = self.center.lock() else {
            return Vec::new();
        };
        let sources = center.lock_screen();
        let mut cache = self.lock_cache.borrow_mut();
        if cache.0 != sources {
            let entries = sources
                .iter()
                .filter_map(|s| {
                    let newest = center.history().iter().find(|n| n.id == s.newest)?;
                    let (title, icon) = source_of(newest);
                    Some(LockEntry {
                        key: s.key.clone(),
                        visible: s.visible,
                        title,
                        icon: icon
                            .and_then(|i| gio::prelude::IconExt::to_string(&i).map(Into::into)),
                        count: s.count,
                        critical: s.critical,
                        details: s.details.clone(),
                    })
                })
                .collect();
            *cache = (sources, entries);
        }
        cache.1.clone()
    }

    /// Watch GNOME Settings' global notification keys and those of every
    /// app with a notification filed, so a change applies at once.
    fn watch_policy(self: &Rc<Self>) {
        let apps: Vec<String> = {
            let watched = self.policy_watch.borrow();
            let Some(watched) = watched.as_ref() else {
                return;
            };
            let Ok(center) = self.center.lock() else {
                return;
            };
            let mut apps: Vec<String> = center
                .history()
                .iter()
                .chain(center.hidden())
                .map(|n| n.app_id())
                .filter(|id| !id.is_empty() && !watched.contains_key(*id))
                .map(str::to_owned)
                .collect();
            if !watched.contains_key("") {
                apps.push(String::new());
            }
            apps.sort();
            apps.dedup();
            apps
        };
        for app in apps {
            let settings = if app.is_empty() {
                GioPolicyStore::global_settings()
            } else {
                GioPolicyStore::app_settings(&app)
            };
            let Some(settings) = settings else {
                continue;
            };
            let weak = Rc::downgrade(self);
            settings.connect_changed(None, move |_, _| {
                // A write by this shell (registering an app while it files
                // a notification, with the store held) signals at once on
                // the main context: apply the change from an idle, once.
                if let Some(me) = weak.upgrade() {
                    if !me.policy_idle.replace(true) {
                        let weak = Rc::downgrade(&me);
                        glib::idle_add_local_once(move || {
                            if let Some(me) = weak.upgrade() {
                                me.policy_idle.set(false);
                                me.policy_changed();
                            }
                        });
                    }
                }
            });
            // GSettings only signals keys read since a handler connected.
            if let Some(schema) = settings.settings_schema() {
                for key in schema.list_keys() {
                    let _ = settings.value(&key);
                }
            }
            if let Some(watched) = self.policy_watch.borrow_mut().as_mut() {
                watched.insert(app, settings);
            }
        }
    }

    /// A notification key changed. GNOME's policies notify at once: an app
    /// switched off leaves the tray, its notifications kept, and comes back
    /// with them when switched on (`_onSourceEnableChanged`), and the lock
    /// screen re-reads `show-in-lock-screen` and `details-in-lock-screen`
    /// (`_visibleChanged`, `_detailedChanged`). Banner, sound and
    /// expansion keys are read as each banner is asked for or shows.
    fn policy_changed(self: &Rc<Self>) {
        match self.center.lock() {
            Ok(mut center) => center.apply_policy(),
            Err(_) => return,
        }
        self.update();
    }

    /// Escape on the focused banner (messageTray.js's `close` binding,
    /// `_expireNotification`): the keyboard goes back and the banner on
    /// screen expires as its timeout would, critical or not, sliding out
    /// and staying in the list.
    fn expire_banner(self: &Rc<Self>) {
        if self.banner_window.is_layer_window() {
            self.banner_window.set_keyboard_mode(KeyboardMode::None);
        }
        if let (TrayState::Showing | TrayState::Shown, Some(id)) =
            (self.tray.get(), self.showing.get())
        {
            self.expire(id);
        }
        self.update();
    }

    /// Expire the banner `id`: it leaves the banner queue as timed out.
    fn expire(self: &Rc<Self>, id: u64) {
        self.expired.set(Some(id));
        let _ = self.bus.borrow().dismiss_banner(id as u32, REASON_EXPIRED);
        self.banner_ended(id);
    }

    /// Escape in the date menu while a group is expanded collapses it and
    /// keeps the menu open (calendar.js's message list key controller).
    /// Returns whether a group collapsed.
    pub fn collapse_expanded(self: &Rc<Self>) -> bool {
        let keys: Vec<GroupKey> = self.expanded.borrow().iter().cloned().collect();
        for key in &keys {
            self.set_expanded(key, false);
        }
        !keys.is_empty()
    }

    /// Claim the bus (retrying every [`BUS_RETRY`] while it is not
    /// ours), expire the banner on screen, redraw on change, and arm the
    /// next wake: its deadline, or an away user's return. Runs on every
    /// change to the notifications, never on a period.
    fn update(self: &Rc<Self>) {
        self.ensure_bus();
        for id in self.banner_due().expired {
            self.expire(id);
        }
        self.refresh();
        // After the refresh, which can bring the next banner on.
        let due = self.banner_due();
        let mut next = due.next;
        if due.away {
            if self.user_watch.get() == UserWatch::Unavailable {
                let recheck = Instant::now() + AWAY_RECHECK;
                next = Some(next.map_or(recheck, |n| n.min(recheck)));
            } else {
                self.watch_user_active();
            }
        }
        self.arm_deadline(next);
    }

    /// Advance the banner on screen's timer to now. GNOME starts its
    /// four seconds once the banner has dropped in, and never times a
    /// critical one.
    fn banner_due(&self) -> Due {
        let timed = match (self.tray.get(), self.showing.get()) {
            (TrayState::Shown, Some(id)) => self
                .center
                .lock()
                .is_ok_and(|center| {
                    center
                        .banners()
                        .iter()
                        .any(|n| n.id == id && n.urgency != Urgency::Critical)
                })
                .then_some(id),
            _ => None,
        };
        let mut timer = self.timer.borrow_mut();
        let Some(id) = timed else {
            *timer = None;
            return Due::default();
        };
        // The pointer on the banner holds it (`!_pointerInNotification`),
        // and so does a reply being typed.
        if self.pointer_in.get() || self.replying.get() {
            return Due::default();
        }
        // Ask for the idle time only while it decides: when the banner
        // has just dropped in to a user not yet seen active, or while it
        // waits for an away user.
        let idle =
            if !self.user_active.get() && timer.as_ref().is_none_or(|t| t.deadline().is_none()) {
                idle_time()
            } else {
                None
            };
        let now = Instant::now();
        // A user already seen active (an updated banner shown again) has
        // no idle time asked: the active user's four seconds.
        let timer = timer.get_or_insert_with(|| BannerTimer::new(now, idle));
        let due = due([(id, &mut *timer)], now, idle);
        if timer.deadline().is_some() {
            self.user_active.set(true);
        }
        due
    }

    /// Connect the bus unless it is ours or a retry is already pending;
    /// on failure, try again after [`BUS_RETRY`].
    fn ensure_bus(self: &Rc<Self>) {
        if self.bus.borrow().connected() || self.bus_retry.borrow().is_some() {
            return;
        }
        if self.bus.borrow_mut().ensure() {
            return;
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(BUS_RETRY, move || {
            if let Some(me) = weak.upgrade() {
                me.bus_retry.take();
                me.update();
            }
        });
        *self.bus_retry.borrow_mut() = Some(id);
    }

    /// Wake at `at` (replacing any earlier wake), or not at all.
    fn arm_deadline(self: &Rc<Self>, at: Option<Instant>) {
        if let Some(id) = self.deadline.take() {
            id.remove();
        }
        let Some(at) = at else {
            return;
        };
        let weak = Rc::downgrade(self);
        let id = timeout_after(at.saturating_duration_since(Instant::now()), move || {
            if let Some(me) = weak.upgrade() {
                me.deadline.take();
                me.update();
            }
        });
        *self.deadline.borrow_mut() = Some(id);
    }

    /// Ask the idle monitor to say when the away user next does
    /// something (GNOME's message tray waits on the same watch); its
    /// `WatchFired` runs [`NotifyUi::update`], which starts the banner's
    /// two seconds.
    fn watch_user_active(self: &Rc<Self>) {
        if self.user_watch.get() != UserWatch::Off {
            return;
        }
        let Ok(conn) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
            self.user_watch.set(UserWatch::Unavailable);
            return;
        };
        if self.user_watch_signal.borrow().is_none() {
            let weak = Rc::downgrade(self);
            let subscription = conn.subscribe_to_signal(
                Some(IDLE_MONITOR),
                Some(IDLE_MONITOR),
                Some("WatchFired"),
                Some(IDLE_MONITOR_CORE),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    let Some(me) = weak.upgrade() else {
                        return;
                    };
                    let Some((id,)) = signal.parameters.get::<(u32,)>() else {
                        return;
                    };
                    if me.user_watch.get() == UserWatch::Armed(id) {
                        me.user_watch.set(UserWatch::Off);
                        me.update();
                    }
                },
            );
            *self.user_watch_signal.borrow_mut() = Some(subscription);
        }
        self.user_watch.set(UserWatch::Pending);
        let weak = Rc::downgrade(self);
        conn.call(
            Some(IDLE_MONITOR),
            IDLE_MONITOR_CORE,
            IDLE_MONITOR,
            "AddUserActiveWatch",
            None,
            glib::VariantTy::new("(u)").ok(),
            gio::DBusCallFlags::NO_AUTO_START,
            1000,
            gio::Cancellable::NONE,
            move |reply| {
                let Some(me) = weak.upgrade() else {
                    return;
                };
                match reply.ok().and_then(|r| r.get::<(u32,)>()) {
                    Some((id,)) => me.user_watch.set(UserWatch::Armed(id)),
                    None => me.user_watch.set(UserWatch::Unavailable),
                }
                // Input between reading the idle time and arming the
                // watch would not fire it: look again now.
                me.update();
            },
        );
    }

    pub(crate) fn refresh(self: &Rc<Self>) {
        self.refresh_list();
        self.sync_banner();
        self.watch_policy();
        if let Some(changed) = self.lock_changed.borrow().as_ref() {
            changed();
        }
    }

    /// The expanded groups, in order. One that falls back to a single card
    /// (or goes) forgets it was expanded.
    fn live_expanded(&self, groups: &[(GroupKey, Vec<u64>)]) -> Vec<GroupKey> {
        let mut expanded = self.expanded.borrow_mut();
        expanded.retain(|k| groups.iter().any(|(g, ids)| g == k && ids.len() > 1));
        let mut keys: Vec<GroupKey> = expanded.iter().cloned().collect();
        keys.sort();
        keys
    }

    /// Redraw the calendar's list and its placeholder on change.
    fn refresh_list(self: &Rc<Self>) {
        let Ok(mut center) = self.center.lock() else {
            return;
        };
        // Reconcile even when the visible view is unchanged. The center can
        // remove/prune entries independently of this UI; stale widgets may
        // still exist, but their local callbacks must no longer own state.
        self.local_actions.borrow_mut().retain_history(&center);
        self.closed
            .borrow_mut()
            .retain(|id| center.history().iter().any(|n| n.id == *id));
        let groups = history_groups(&center);
        let expanded = self.live_expanded(&groups);
        self.cards_expanded
            .borrow_mut()
            .retain(|id| center.history().iter().any(|n| n.id == *id));
        let now = Shown {
            history: center.history().iter().rev().map(|n| n.id).collect(),
            replacements: center.replacements(),
            pending: center
                .history()
                .iter()
                .map(|n| (n.id, n.pending_actions().len()))
                .collect(),
            kept: self.local_actions.borrow().lasting.clone(),
            expanded,
            dnd: center.dnd(),
        };
        if self.shown.borrow().as_ref() == Some(&now) {
            return;
        }
        let before = self.shown.take().unwrap_or_default();
        // History list. Like GNOME's message list it is only built for the
        // open calendar: rebuilding every card of every group on each
        // arrival and expiry while the list was off screen was most of the
        // shell's notification CPU (#782). Update the placeholder first so
        // the first notification arriving in an open empty list maps it
        // before `build_history` checks `is_mapped()` and zooms it in.
        self.sync_placeholder(now.history.len());
        if self.list.is_mapped() {
            self.build_history(&center, &groups, &before.history, &now.expanded);
            self.settle_listed(&mut center);
        } else {
            self.history_stale.set(true);
        }
        drop(center);
        *self.shown.borrow_mut() = Some(now);
    }

    /// Move the banner surface along GNOME's message tray cycle (see
    /// [`tray_step`]): one banner on screen at a time, the next one
    /// dropping in once the last has gone, the one on screen showing
    /// again when it was updated.
    fn sync_banner(self: &Rc<Self>) {
        if self.locked.get() {
            // The lock screen's session mode has no notifications
            // (`hasNotifications` false in `_updateState`): the banner on
            // screen closes at once, unanimated, and no other shows; the
            // queue waits, unseen, for the lock screen and the unlock.
            if matches!(self.tray.get(), TrayState::Showing | TrayState::Shown) {
                if let Some(id) = self.showing.get() {
                    if let Ok(mut center) = self.center.lock() {
                        let _ = center.dismiss(id);
                    }
                    self.banner_ended(id);
                }
                self.leave_banner(false);
            }
            return;
        }
        if self.banner_blocked.get() {
            // `bannerBlocked`: the open date menu hides the tray at once;
            // the banner keeps its place until the menu closes.
            self.banner_window.set_visible(false);
            if self.hover_focus.get() {
                self.release_focus();
            }
            return;
        }
        let (step, card, sound) = {
            let Ok(mut center) = self.center.lock() else {
                return;
            };
            let queue: Vec<(u64, Urgency, bool)> = center
                .banners()
                .iter()
                .map(|n| (n.id, n.urgency, n.acknowledged()))
                .collect();
            let step = tray_step(self.tray.get(), self.showing.get(), &queue);
            let card = match step {
                TrayStep::Show(id) => center.banners().into_iter().find(|n| n.id == id).map(|n| {
                    let source = source_of(n).0;
                    let spoken = announcement(&source, n.summary(), &n.body_text());
                    let read_aloud = read_aloud_text(&source, n.summary(), &n.body_text());
                    let expanded =
                        center.banner_opens_expanded(id) || self.banner_expanded.get() == Some(id);
                    (self.banner_card(n, expanded), spoken, read_aloud)
                }),
                _ => None,
            };
            let sound = match step {
                TrayStep::Show(id) => {
                    // `_updateShowingNotification`: what shows is seen,
                    // and plays its sound (`playSound`).
                    center.acknowledge(&[id]);
                    center.banner_sound(id)
                }
                _ => None,
            };
            (step, card, sound)
        };
        match (step, card) {
            (TrayStep::Show(id), Some((card, spoken, read_aloud))) => {
                while let Some(child) = self.banner_box.first_child() {
                    self.banner_box.remove(&child);
                }
                self.banner_box.append(&card);
                if self.replying.get() {
                    // Updated while a reply was typed: go on in the new
                    // card, or let go when it takes none.
                    if self.reply.borrow().is_some() {
                        self.open_reply();
                    } else {
                        self.replying.set(false);
                        if self.banner_window.is_layer_window() {
                            self.release_focus();
                        }
                    }
                }
                let again = self.showing.replace(Some(id)) == Some(id);
                if !again {
                    self.user_active.set(false);
                }
                *self.timer.borrow_mut() = None;
                self.enter_banner(again);
                if !again {
                    crate::accessibility::announce(&self.banner_window, &spoken);
                    if reads_notifications_aloud() {
                        tuna_read_aloud::client::speak(&read_aloud);
                    }
                }
                if let Some(sound) = sound {
                    crate::sound_feedback::notification(&sound);
                }
            }
            (TrayStep::Hide, _) => {
                // GNOME slides out only an expired banner; a dismissed
                // or closed one goes at once.
                let expired = self.expired.take() == self.showing.get();
                self.leave_banner(expired && self.banner_window.is_visible());
            }
            _ => {
                // The menu that blocked the banner closed: it shows again.
                let on = matches!(self.tray.get(), TrayState::Showing | TrayState::Shown);
                if on && !self.banner_window.is_visible() {
                    self.banner_window.set_visible(true);
                }
            }
        }
    }

    /// One banner card, its buttons wired to the bus. Like GNOME's
    /// `Message`, it is collapsed (a one-line title and body, no action
    /// buttons) until expanded (the body up to six lines, the actions
    /// below) by its expand button, the pointer coming onto it, Super+N,
    /// or opening `expanded`.
    fn banner_card(self: &Rc<Self>, n: &Notification, expanded: bool) -> gtk::Box {
        let card = card(n);
        card.widget.add_css_class("banner");
        let mut reply = None;
        let actions = n.actions().iter().any(|a| a.id != "default").then(|| {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            share_equally_when_they_fit(&row);
            let area = gtk::Box::new(gtk::Orientation::Vertical, 0);
            area.add_css_class("message-actions");
            area.append(&row);
            for action in n.actions().iter().filter(|a| a.id != "default") {
                if takes_reply(n, &action.id, self.locked.get()) {
                    if reply.is_none() {
                        let label = match action.label.as_str() {
                            "" => "Reply",
                            label => label,
                        };
                        let button = gtk::Button::with_label(label);
                        button.set_hexpand(true);
                        let me = Rc::downgrade(self);
                        button.connect_clicked(move |_| {
                            if let Some(me) = me.upgrade() {
                                me.open_reply();
                            }
                        });
                        row.append(&button);
                        let field = self.reply_field(n.id, &action.id, label, &row);
                        area.append(&field.row);
                        reply = Some(field);
                    }
                    continue;
                }
                if hides_reply(n, &action.id, self.locked.get()) {
                    continue;
                }
                let button = gtk::Button::with_label(&action.label);
                button.set_hexpand(true);
                let (me, id, key) = (self.clone(), n.id, action.id.clone());
                button.connect_clicked(move |_| {
                    if me.press(id, &key) {
                        me.remove(&[id]);
                    } else {
                        me.refresh();
                    }
                });
                row.append(&button);
            }
            area
        });
        *self.reply.borrow_mut() = reply;
        let look = ExpandLook::banner(self.pointer_in.get());
        let (expand, set_expanded) = {
            let (me, id) = (Rc::downgrade(self), n.id);
            collapsible(&card, actions.as_ref(), false, look.clone(), move |on| {
                if let Some(me) = me.upgrade() {
                    me.banner_expanded.set(on.then_some(id));
                }
            })
        };
        let Card {
            widget: c,
            close,
            body,
            ..
        } = card;
        set_expanded(expanded, false);
        // `_onNotificationHoverChanged` and `_updateState`: the
        // pointer on a shown banner holds it and expands it. One
        // already under the pointer as it drops in waits for the
        // pointer to come back onto it. The pointer gone for
        // `HIDE_TIMEOUT`, the banner goes at once.
        let motion = gtk::EventControllerMotion::new();
        {
            let (me, set_expanded, c, motion_weak) = (
                Rc::downgrade(self),
                set_expanded.clone(),
                c.downgrade(),
                motion.downgrade(),
            );
            expand.connect_clicked(move |_| {
                let on = c.upgrade().is_some_and(|c| c.has_css_class("expanded"));
                set_expanded(!on, true);
                if let (true, Some(me)) = (on, me.upgrade()) {
                    me.close_reply();
                }
                // If the banner dropped in under the pointer, clicking
                // Expand moves within the card without firing `enter`
                // again: hold it while the pointer stays inside.
                let Some(me) = me.upgrade() else {
                    return;
                };
                if hold_banner_if_hovered(
                    motion_weak.upgrade().is_some_and(|m| m.contains_pointer()),
                    &me.pointer_in,
                ) {
                    me.focus_hovered();
                    me.update();
                }
            });
        }
        {
            let (me, set_expanded, c_weak) =
                (Rc::downgrade(self), set_expanded.clone(), c.downgrade());
            let (entered, button) = (look.clone(), expand.downgrade());
            motion.connect_enter(move |_, _, _| {
                entered.point(true, &button);
                let Some(me) = me.upgrade() else {
                    return;
                };
                if !matches!(me.tray.get(), TrayState::Shown) {
                    return;
                }
                me.pointer_in.set(true);
                if c_weak
                    .upgrade()
                    .is_some_and(|c| !c.has_css_class("expanded"))
                {
                    set_expanded(true, true);
                }
                me.focus_hovered();
            });
            let me = Rc::downgrade(self);
            let button = expand.downgrade();
            motion.connect_leave(move |motion| {
                look.point(false, &button);
                let (me, motion) = (me.clone(), motion.downgrade());
                glib::timeout_add_local_once(BANNER_HIDE_TIMEOUT, move || {
                    let Some(me) = me.upgrade() else {
                        return;
                    };
                    let back = motion.upgrade().is_some_and(|m| m.contains_pointer());
                    if back || !me.pointer_in.replace(false) || me.replying.get() {
                        return;
                    }
                    if me.hover_focus.get() {
                        me.release_focus();
                    }
                    let now = Instant::now();
                    me.timer
                        .borrow_mut()
                        .get_or_insert_with(|| BannerTimer::new(now, None))
                        .expire_at(now);
                    me.update();
                });
            });
            c.add_controller(motion);
        }
        *self.banner_expander.borrow_mut() = Some(set_expanded);
        {
            let (me, id) = (self.clone(), n.id);
            close.connect_clicked(move |_| {
                let _ = me.bus.borrow().dismiss_banner(id as u32, REASON_DISMISSED);
                me.closed.borrow_mut().insert(id);
                me.banner_ended(id);
                me.refresh();
            });
        }
        // The focus-active-notification key lands on the banner itself.
        let (me, id) = (Rc::downgrade(self), n.id);
        self.activatable(
            n.id,
            &c,
            body.as_ref(),
            Rc::new(move || {
                let Some(me) = me.upgrade() else {
                    return;
                };
                // Not beside an open reply field, which would lose the
                // reply.
                if me.replying.get() {
                    return;
                }
                if me.activate(id) {
                    me.remove(&[id]);
                } else {
                    me.refresh();
                }
            }),
        );
        c
    }

    /// Build the history list deferred while it was hidden. Its cards
    /// arrived off screen, so none zooms in.
    fn sync_history(self: &Rc<Self>) {
        // Held by a refresh that is mapping the list: it syncs after.
        let Ok(mut center) = self.center.try_lock() else {
            return;
        };
        if self.history_stale.get() {
            let groups = history_groups(&center);
            let (listed, expanded) = {
                let shown = self.shown.borrow();
                let shown = shown.as_ref();
                (
                    shown.map(|s| s.history.clone()).unwrap_or_default(),
                    shown.map(|s| s.expanded.clone()).unwrap_or_default(),
                )
            };
            self.build_history(&center, &groups, &listed, &expanded);
        }
        // Whatever built the list, a menu that maps lists what is in
        // history. A completion running after the menu closed lists nothing
        // seen.
        self.settle_listed(&mut center);
    }

    /// The date menu lists what is in `center`'s history, which GNOME counts
    /// as seen (`acknowledged`): a notification listed in the open menu and
    /// not used there never shows its banner once the menu closes, as
    /// messageTray.js drops acknowledged ones from its queue. The banner
    /// already on screen when the menu opened is kept, and returns as the
    /// menu closes. Does nothing while the list is off screen, or locked,
    /// when the lock screen counts the unseen.
    fn settle_listed(&self, center: &mut NotificationCenter) {
        if !self.list.is_mapped() || self.locked.get() {
            return;
        }
        // The banner on screen is not settled here: updated in place under
        // the open menu it must show again, which `tray_step` finds by its
        // being unacknowledged.
        let showing = self.showing.get();
        let unseen: Vec<u64> = center
            .history()
            .iter()
            .filter(|n| !n.acknowledged() && Some(n.id) != showing)
            .map(|n| n.id)
            .collect();
        // Writes only when something was unseen.
        center.acknowledge(&unseen);
        let waiting: Vec<u64> = center
            .banners()
            .iter()
            .map(|n| n.id)
            .filter(|id| Some(*id) != showing)
            .collect();
        for id in waiting {
            let _ = center.dismiss(id);
        }
    }

    /// Replace the history list's cards and groups. `listed` are the ids
    /// already on the list: only the others zoom in.
    fn build_history(
        self: &Rc<Self>,
        center: &NotificationCenter,
        groups: &[(GroupKey, Vec<u64>)],
        listed: &[u64],
        expanded: &[GroupKey],
    ) {
        self.history_stale.set(false);
        self.group_widgets.borrow_mut().clear();
        self.card_expanders.borrow_mut().clear();
        // Only the notification groups are rebuilt: the players' messages
        // stay on top, in place.
        let media = self.media_items();
        let mut child = self.list.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            if !media.contains(&widget) {
                self.list.remove(&widget);
            }
        }
        let by_id: HashMap<u64, &Notification> =
            center.history().iter().map(|n| (n.id, n)).collect();
        for (key, ids) in groups {
            let members: Vec<&Notification> =
                ids.iter().filter_map(|id| by_id.get(id).copied()).collect();
            match members.as_slice() {
                [] => {}
                // A group of one is just its card.
                [n] => {
                    let Card {
                        widget: c, close, ..
                    } = self.list_card(key, n);
                    let item = crate::transient::MotionBin::new(&c);
                    let (me, id, weak) = (self.clone(), n.id, item.downgrade());
                    close.connect_clicked(move |_| {
                        if let Some(item) = weak.upgrade() {
                            let leave = crate::transient::message_removed_with_group;
                            me.remove_item(&item, vec![id], leave);
                        }
                    });
                    self.add_item(&item, !listed.contains(&n.id));
                }
                _ => {
                    let (collapsed, close) = self.collapsed_group(key, &members);
                    let group = crate::group_animation::Group::new(
                        &collapsed,
                        &self.expanded_group(key, &members),
                        expanded.contains(key),
                    );
                    let item = crate::transient::MotionBin::new(&group.widget);
                    let (me, weak) = (self.clone(), item.downgrade());
                    let ids: Vec<u64> = members.iter().map(|n| n.id).collect();
                    close.connect_clicked(move |_| {
                        if let Some(item) = weak.upgrade() {
                            me.remove_item(&item, ids.clone(), |t| {
                                crate::transient::message(t, false)
                            });
                        }
                    });
                    // A group is new when none of its cards were listed.
                    self.add_item(&item, members.iter().all(|n| !listed.contains(&n.id)));
                    self.group_widgets.borrow_mut().insert(key.clone(), group);
                }
            }
        }
    }

    /// One card of the list, alone or in its expanded group: collapsed
    /// until its expand button is pressed. Activating it, or pressing an
    /// action, takes the notification away unless it is resident.
    fn list_card(self: &Rc<Self>, key: &GroupKey, n: &Notification) -> Card {
        let card = card(n);
        {
            let (me, close, id) = (Rc::downgrade(self), card.close.downgrade(), n.id);
            self.activatable(
                n.id,
                &card.widget,
                card.body.as_ref(),
                Rc::new(move || {
                    let Some(me) = me.upgrade() else {
                        return;
                    };
                    if me.activate(id) {
                        me.leave_list(&close, id);
                    } else {
                        me.refresh();
                    }
                }),
            );
        }
        let buttons = list_buttons(n, self.keeps(n.id));
        let actions = (!buttons.is_empty()).then(|| {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            for action in buttons {
                let button = gtk::Button::with_label(&action.label);
                let (me, close) = (Rc::downgrade(self), card.close.downgrade());
                let (id, key) = (n.id, action.id.clone());
                button.connect_clicked(move |_| {
                    if let Some(me) = me.upgrade() {
                        if me.press(id, &key) {
                            me.leave_list(&close, id);
                        }
                    }
                });
                row.append(&button);
            }
            row
        });
        let (me, id) = (Rc::downgrade(self), n.id);
        let (expand, set_expanded) = collapsible(
            &card,
            actions.as_ref(),
            true,
            ExpandLook::list(),
            move |on| {
                if let Some(me) = me.upgrade() {
                    let mut expanded = me.cards_expanded.borrow_mut();
                    if on {
                        expanded.insert(id);
                    } else {
                        expanded.remove(&id);
                    }
                }
            },
        );
        let on = self.cards_expanded.borrow().contains(&id);
        set_expanded(on, false);
        let (toggle, widget) = (set_expanded.clone(), card.widget.downgrade());
        expand.connect_clicked(move |_| {
            let on = widget
                .upgrade()
                .is_some_and(|c| c.has_css_class("expanded"));
            toggle(!on, true);
        });
        self.card_expanders
            .borrow_mut()
            .insert(id, (key.clone(), set_expanded));
        card
    }

    /// Take the used notification `id` off the list, by its card's `close`
    /// button so that it zooms out. What the action ran may have redrawn
    /// the list and dropped that card: it goes all the same.
    fn leave_list(self: &Rc<Self>, close: &glib::WeakRef<gtk::Button>, id: u64) {
        let listed = close.upgrade().filter(|c| c.is_ancestor(&self.list));
        match listed {
            Some(close) => close.emit_clicked(),
            None => self.remove(&[id]),
        }
    }

    /// Append a list item, below every player's message, zooming it in
    /// when it is new (`_addMessage`).
    fn add_item(&self, item: &crate::transient::MotionBin, new: bool) {
        self.list.append(item);
        if new {
            self.zoom_in(item);
        }
    }

    /// Remove `ids`, zooming their list item out over [`MESSAGE_MS`]
    /// (`_removeMessage`). They leave the store at once, as GNOME destroys
    /// the notification and only its message lingers: a list rebuilt or
    /// closed meanwhile takes the item, and its animation, with it. Like
    /// `add_item`, animate only an item on screen.
    fn remove_item(
        self: &Rc<Self>,
        item: &crate::transient::MotionBin,
        ids: Vec<u64>,
        leave: fn(f64) -> crate::transient::Frame,
    ) {
        if !item.is_mapped() {
            self.remove(&ids);
            return;
        }
        item.set_can_target(false);
        self.forget(&ids);
        // Keep the refresh from rebuilding the list under the item, unless
        // something else changed too.
        if let (Ok(center), Some(shown)) = (self.center.lock(), self.shown.borrow_mut().as_mut()) {
            shown.history.retain(|id| !ids.contains(id));
            shown.pending.retain(|(id, _)| !ids.contains(id));
            shown.expanded = self.live_expanded(&history_groups(&center));
        }
        self.history_stale.set(true);
        self.refresh();
        if item.parent().is_none() {
            return;
        }
        let me = self.clone();
        item.animate(
            &crate::transient::Player::new("message"),
            crate::transient::MESSAGE_MS,
            move |_, t| leave(t),
            move || {
                me.sync_notification_placeholder();
                me.sync_history();
            },
        );
    }

    /// The placeholder for the notifications the list shows.
    fn sync_notification_placeholder(&self) {
        let notifications = self.shown.borrow().as_ref().map_or(0, |s| s.history.len());
        self.sync_placeholder(notifications);
    }

    /// Zoom a new item in while the list is on screen
    /// (`_addMessageAtIndex`).
    fn zoom_in(&self, item: &crate::transient::MotionBin) {
        if self.list.is_mapped() {
            item.animate(
                &crate::transient::Player::new("message"),
                crate::transient::MESSAGE_MS,
                |_, t| crate::transient::message(t, true),
                || {},
            );
        }
    }

    /// The players' list items, newest first.
    fn media_items(&self) -> Vec<gtk::Widget> {
        self.media_rows
            .borrow()
            .iter()
            .map(|row| row.item.clone().upcast())
            .collect()
    }

    /// Read the calendar's media players from `players`; `act` drives one
    /// by its bus name and `raise` raises it (`MediaMessage`).
    pub fn set_media(
        self: &Rc<Self>,
        players: CalendarMedia,
        act: MediaActions,
        raise: MediaRaise,
    ) {
        *self.media_hooks.borrow_mut() = Some(MediaHooks {
            players,
            act,
            raise,
        });
        self.refresh_media();
    }

    /// Bring the media players up to date, live (`_addPlayer`,
    /// `_removePlayer`, each `MediaMessage`'s `_update` and
    /// `_applyPolicy`): a new player's message zooms in on top, one that
    /// left the bus (or can no longer play) zooms out, and the others
    /// update in place, so a pressed control keeps its focus.
    pub fn refresh_media(self: &Rc<Self>) {
        let Some((players, act, raise)) = self
            .media_hooks
            .borrow()
            .as_ref()
            .map(|h| (h.players.clone(), h.act.clone(), h.raise.clone()))
        else {
            return;
        };
        let now = players();
        let mut rows = std::mem::take(&mut *self.media_rows.borrow_mut());
        let mut gone = Vec::new();
        rows.retain(|row| {
            let stays = now.iter().any(|(e, _)| e.bus_name == row.entry.bus_name);
            if !stays {
                gone.push(row.item.clone());
            }
            stays
        });
        let mut added = Vec::new();
        let mut next = Vec::with_capacity(now.len());
        for (entry, visible) in now {
            let row = match rows.iter().position(|r| r.entry.bus_name == entry.bus_name) {
                Some(i) => {
                    let mut row = rows.swap_remove(i);
                    if row.entry != entry {
                        row.message.update(&entry);
                        row.entry = entry;
                    }
                    row
                }
                None => {
                    let row = self.media_row(entry, &act, &raise);
                    added.push(row.item.clone());
                    row
                }
            };
            // `_applyPolicy`: hidden, yet still one of the list's messages.
            row.item.set_visible(visible);
            next.push(row);
        }
        *self.media_rows.borrow_mut() = next;
        for item in &gone {
            self.remove_media_item(item);
        }
        self.arrange(&self.media_items());
        // The first player shows the list: its message zooms in on it.
        self.sync_notification_placeholder();
        for item in &added {
            self.zoom_in(item);
        }
    }

    /// One player's message (`MediaMessage`): focusable, and a click,
    /// Enter or Space on it raises the player, which also closes the
    /// calendar (`vfunc_clicked`). Its controls take their own clicks; an
    /// insensitive one, like GNOME's unreactive button, leaves the click
    /// to the message.
    fn media_row(&self, entry: MediaEntry, act: &MediaActions, raise: &MediaRaise) -> MediaRow {
        // GNOME's message role (`Atk.Role.NOTIFICATION`), as `card` gives.
        let message = MediaMessage::new(&entry, act, gtk::AccessibleRole::Alert);
        message.widget.set_focusable(true);
        let activate: Rc<dyn Fn()> = {
            let (raise, bus_name) = (raise.clone(), entry.bus_name.clone());
            Rc::new(move || raise(&bus_name))
        };
        let click = gtk::GestureClick::new();
        {
            let activate = activate.clone();
            click.connect_released(move |_, _, _, _| activate());
        }
        message.widget.add_controller(click);
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |keys, key, _, _| {
            use gtk::gdk::Key;
            // Only the message's own focus: its controls handle their keys.
            let on_message = keys.widget().is_some_and(|message| message.has_focus());
            match key {
                Key::Return | Key::KP_Enter | Key::space if on_message => {
                    activate();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        message.widget.add_controller(keys);
        let item = crate::transient::MotionBin::new(&message.widget);
        MediaRow {
            entry,
            item,
            message,
        }
    }

    /// `_removePlayer`: the message zooms out, then leaves the list.
    fn remove_media_item(&self, item: &crate::transient::MotionBin) {
        let detach = {
            let (list, item) = (self.list.clone(), item.clone());
            move || {
                if item.parent().as_ref() == Some(list.upcast_ref::<gtk::Widget>()) {
                    list.remove(&item);
                }
            }
        };
        if !item.is_mapped() {
            detach();
            return;
        }
        item.set_can_target(false);
        item.animate(
            &crate::transient::Player::new("message"),
            crate::transient::MESSAGE_MS,
            |_, t| crate::transient::message(t, false),
            detach,
        );
    }

    /// Lay the list out in [`message_order`]: `media` on top, everything
    /// else (the groups, a departing player's message) below. Widgets
    /// already listed move in place, keeping their focus.
    fn arrange(&self, media: &[gtk::Widget]) {
        let mut groups = Vec::new();
        let mut child = self.list.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            if !media.contains(&widget) {
                groups.push(widget);
            }
        }
        let mut previous: Option<gtk::Widget> = None;
        for item in message_order(media.iter().cloned(), groups) {
            let (ListItem::Media(widget) | ListItem::Group(widget)) = item;
            if widget.parent().as_ref() != Some(self.list.upcast_ref::<gtk::Widget>()) {
                self.list.insert_child_after(&widget, previous.as_ref());
            } else if widget.prev_sibling() != previous {
                self.list.reorder_child_after(&widget, previous.as_ref());
            }
            previous = Some(widget);
        }
    }

    /// The placeholder and Clear, from the list's `empty` and `can-clear`
    /// ([`list_state`]) given its `notifications`. GNOME binds Clear's
    /// visibility to the placeholder's without SYNC_CREATE.
    fn sync_placeholder(&self, notifications: usize) {
        let state = list_state(self.media_rows.borrow().len(), notifications);
        self.list.set_visible(!state.empty);
        if self.placeholder_shown.replace(state.empty) != state.empty {
            // The placeholder changes: from here on Clear follows it.
            self.clear_bound.set(true);
        }
        self.empty.set_visible(state.empty);
        self.clear
            .set_visible(!self.clear_bound.get() || !state.empty);
        self.clear.set_sensitive(state.can_clear);
    }

    /// Drop the banner in: fade, slide down and grow from 90%. `again`
    /// shows the banner already on screen (or sliding out) again after
    /// an update, from where it stands. Its four seconds start once it
    /// has (`_showNotificationCompleted`).
    fn enter_banner(self: &Rc<Self>, again: bool) {
        self.tray.set(TrayState::Showing);
        self.banner_bin.set_can_target(true);
        self.banner_window.set_visible(true);
        let from = again.then(|| self.banner_bin.frame());
        let weak = Rc::downgrade(self);
        self.banner_bin.animate(
            &self.banner_motion,
            crate::transient::BANNER_MS,
            move |bin, t| match from {
                Some(from) => crate::transient::banner_reshow(from, t),
                None => crate::transient::banner_enter(t, f64::from(bin.height())),
            },
            move || {
                if let Some(me) = weak.upgrade() {
                    me.tray.set(TrayState::Shown);
                    // Updated under the pointer: the new card takes over.
                    if me.pointer_in.get() {
                        me.focus_hovered();
                    }
                    me.update();
                }
            },
        );
    }

    /// Take the banner away, sliding it back up when `slide`, then let
    /// the next queued one drop in (`_hideNotification`).
    fn leave_banner(self: &Rc<Self>, slide: bool) {
        self.tray.set(TrayState::Hiding);
        self.hover_focus.set(false);
        self.replying.set(false);
        self.reply.borrow_mut().take();
        self.banner_bin.set_can_target(false);
        if self.banner_window.is_layer_window() {
            self.banner_window.set_keyboard_mode(KeyboardMode::None);
        }
        let weak = Rc::downgrade(self);
        let done = move || {
            let Some(me) = weak.upgrade() else {
                return;
            };
            me.banner_window.set_visible(false);
            while let Some(child) = me.banner_box.first_child() {
                me.banner_box.remove(&child);
            }
            me.banner_bin.set_frame(crate::transient::Frame::REST);
            me.banner_bin.set_can_target(true);
            me.showing.set(None);
            me.banner_expander.borrow_mut().take();
            me.pointer_in.set(false);
            me.tray.set(TrayState::Hidden);
            me.update();
        };
        if slide {
            self.banner_bin.animate(
                &self.banner_motion,
                crate::transient::BANNER_MS,
                |bin, t| crate::transient::banner_leave(t, f64::from(bin.height())),
                done,
            );
        } else {
            self.banner_motion.stop();
            done();
        }
    }

    /// Close notifications from the list (and any banner they hold).
    fn remove(self: &Rc<Self>, ids: &[u64]) {
        self.forget(ids);
        self.refresh();
    }

    /// Take notifications out of the store, telling their senders.
    fn forget(&self, ids: &[u64]) {
        for &id in ids {
            let _ = self
                .bus
                .borrow()
                .dismiss_banner(id as u32, REASON_DISMISSED);
            self.local_actions.borrow_mut().drop_notice(id);
            if let Ok(mut center) = self.center.lock() {
                center.remove(id);
            }
        }
    }

    fn set_expanded(self: &Rc<Self>, key: &GroupKey, on: bool) {
        if on {
            self.expanded.borrow_mut().insert(key.clone());
        } else {
            self.expanded.borrow_mut().remove(key);
        }
        let group = self.group_widgets.borrow().get(key).cloned();
        if let Some(group) = group {
            group.set_expanded(on);
            if !on {
                // `collapse()`: every message in it collapses too.
                let cards: Vec<Expander> = self
                    .card_expanders
                    .borrow()
                    .values()
                    .filter(|(of, _)| of == key)
                    .map(|(_, expander)| expander.clone())
                    .collect();
                for collapse in cards {
                    collapse(false, false);
                }
            }
            // Keep the next refresh from rebuilding the group mid-animation.
            let mut expanded: Vec<_> = self.expanded.borrow().iter().cloned().collect();
            expanded.sort();
            if let Some(shown) = self.shown.borrow_mut().as_mut() {
                shown.expanded = expanded;
            }
        } else {
            self.refresh();
        }
    }

    /// A collapsed group (2+ notifications), as GNOME 51 stacks it: the
    /// newest card in full, the next ones peeking out below it, each
    /// inset more and darker. Clicking expands it; closing the top card
    /// closes the whole group.
    fn collapsed_group(
        self: &Rc<Self>,
        key: &GroupKey,
        members: &[&Notification],
    ) -> (gtk::Button, gtk::Button) {
        let card = card(members[0]);
        // The top card's expand button expands the group and that card
        // (NotificationMessageGroup's `expanded` handler).
        let actions = (!list_buttons(members[0], self.keeps(members[0].id)).is_empty())
            .then(|| gtk::Box::new(gtk::Orientation::Horizontal, 0));
        let (expand, set_expanded) =
            collapsible(&card, actions.as_ref(), false, ExpandLook::list(), |_| {});
        set_expanded(false, false);
        {
            let (me, key, id) = (Rc::downgrade(self), key.clone(), members[0].id);
            expand.connect_clicked(move |_| {
                let Some(me) = me.upgrade() else {
                    return;
                };
                let twin = me.card_expanders.borrow().get(&id).cloned();
                if let Some((_, expander)) = twin {
                    // At once: the group animates to its cards' height.
                    expander(true, false);
                }
                me.set_expanded(&key, true);
            });
        }
        let Card {
            widget: top,
            close,
            body,
            ..
        } = card;
        // Collapsed, the whole card is one button: its links wait for it
        // to be expanded.
        if let Some(body) = &body {
            body.set_can_target(false);
            body.set_focusable(false);
        }
        if let Some(count) = count_label(key, members.len()) {
            // In the card's header, before Close.
            count.insert_before(
                &close.parent().expect("Close is in the header"),
                Some(&close),
            );
        }
        let layout = stack_layout(members.len());
        let reveal = layout.last().map_or(0, |&(_, reach)| reach);
        top.set_margin_bottom(reveal);
        // The top card is the overlay's main child, so it sizes the group
        // and gets its height for the list's width (a measured overlay is
        // allocated at least its height for its minimum width, which a
        // wrapping card overshoots). The peeking cards fill the overlay
        // above the card's margin, lowest first.
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&top));
        for (k, &(inset, reach)) in layout.iter().enumerate().rev() {
            let stub = gtk::Box::new(gtk::Orientation::Vertical, 0);
            stub.add_css_class("message-stack-card");
            stub.add_css_class(if k == 0 {
                "second-in-stack"
            } else {
                "lower-in-stack"
            });
            stub.set_margin_start(inset);
            stub.set_margin_end(inset);
            stub.set_margin_bottom(reveal - reach);
            stub.set_can_target(false);
            overlay.add_overlay(&stub);
        }
        // Overlays draw over the main child; moving the card to the end
        // of the overlay's children draws it over the stack instead
        // (layout still treats it as the main child).
        top.insert_before(&overlay, gtk::Widget::NONE);

        let group = gtk::Button::new();
        group.set_child(Some(&overlay));
        group.add_css_class("message-group");
        group.add_css_class("collapsed");
        group.update_property(&[
            gtk::accessible::Property::Label(&group_name(key, members[0])),
            gtk::accessible::Property::Description(&format!(
                "{} notifications, collapsed",
                members.len()
            )),
        ]);
        {
            let (me, key) = (self.clone(), key.clone());
            group.connect_clicked(move |_| me.set_expanded(&key, true));
        }
        // The collapsed group's focus is the group itself; Delete closes
        // its top message, which closes the whole collapsed group
        // (messageList.js NotificationMessageGroup's `close` handler).
        let keys = gtk::EventControllerKey::new();
        {
            let close = close.clone();
            keys.connect_key_pressed(move |_, key, _, state| {
                if closes_message(key, state) {
                    close.emit_clicked();
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
        }
        group.add_controller(keys);
        (group, close)
    }

    /// An expanded group: a header with the app name and a round
    /// collapse button, then every card.
    fn expanded_group(self: &Rc<Self>, key: &GroupKey, members: &[&Notification]) -> gtk::Box {
        let (title, _) = source_of(members[0]);
        let group = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .accessible_role(gtk::AccessibleRole::Group)
            .build();
        group.add_css_class("message-group");
        group.add_css_class("expanded");
        group.update_property(&[gtk::accessible::Property::Label(&group_name(
            key, members[0],
        ))]);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        header.add_css_class("message-group-header");
        let label = gtk::Label::new(Some(&title));
        label.add_css_class("message-group-title");
        label.set_hexpand(true);
        label.set_xalign(0.0);
        header.append(&label);
        if let Some(count) = count_label(key, members.len()) {
            header.append(&count);
        }
        let collapse = gtk::Button::from_icon_name("group-collapse-symbolic");
        collapse.add_css_class("message-collapse-button");
        collapse.set_valign(gtk::Align::Center);
        collapse.update_property(&[gtk::accessible::Property::Label("Collapse")]);
        {
            let (me, key) = (self.clone(), key.clone());
            collapse.connect_clicked(move |_| me.set_expanded(&key, false));
        }
        header.append(&collapse);
        group.append(&header);
        for n in members {
            let Card {
                widget: c, close, ..
            } = self.list_card(key, n);
            let item = crate::transient::MotionBin::new(&c);
            let (me, id, weak) = (self.clone(), n.id, item.downgrade());
            close.connect_clicked(move |_| {
                if let Some(item) = weak.upgrade() {
                    me.remove_item(&item, vec![id], |t| crate::transient::message(t, false));
                }
            });
            group.append(&item);
        }
        group
    }
}

#[cfg(test)]
mod activation_token_tests {
    use super::*;

    #[test]
    fn desktop_ids_match_with_or_without_the_suffix() {
        assert!(names_app("org.example.App.desktop", "org.example.App"));
        assert!(names_app(
            "org.example.App.desktop",
            "org.example.App.desktop"
        ));
        assert!(!names_app("org.example.App.desktop", "org.example"));
        assert!(!names_app("org.example.Apps.desktop", "org.example.App"));
    }

    /// #1623: a command-line app info has no key file, which GDK's
    /// Wayland launch context reads; the token must never be minted
    /// with one, even when it carries the app's name.
    #[test]
    fn a_key_file_less_command_line_info_is_never_used() {
        let fake = gio::AppInfo::create_from_commandline(
            "true",
            Some("org.example.App"),
            gio::AppInfoCreateFlags::NONE,
        )
        .expect("command-line app info");
        assert_eq!(fake.id(), None);
        assert!(activation_app_info("org.example.App", [fake]).is_none());
        assert!(activation_app_info("", gio::AppInfo::all()).is_none());
    }

    /// An installed app is found by its desktop id; skipped on a host
    /// with no desktop entries.
    #[test]
    fn an_installed_app_is_found_by_its_desktop_id() {
        let installed = gio::AppInfo::all();
        let Some(id) = installed.iter().find_map(|info| info.id()) else {
            eprintln!("SKIP: no installed desktop entries");
            return;
        };
        let bare = id.strip_suffix(".desktop").unwrap_or(&id).to_owned();
        for name in [id.as_str(), bare.as_str()] {
            let found = activation_app_info(name, installed.clone()).expect("found");
            assert_eq!(found.id().as_deref(), Some(id.as_str()));
        }
        assert!(activation_app_info("org.example.NotInstalled", installed).is_none());
    }
}

#[cfg(test)]
mod media_list_tests {
    use super::*;

    #[test]
    fn media_messages_sit_above_notifications_like_gnome() {
        // Players come newest first (mpris::listed); every group, urgent
        // or not, goes below the last player.
        let players = crate::mpris::listed([(1, true, "older"), (2, true, "newer")]);
        assert_eq!(
            message_order(players, ["mail", "chat"]),
            vec![
                ListItem::Media("newer"),
                ListItem::Media("older"),
                ListItem::Group("mail"),
                ListItem::Group("chat"),
            ]
        );
        assert_eq!(
            message_order(Vec::<&str>::new(), ["mail"]),
            vec![ListItem::Group("mail")]
        );
        assert_eq!(
            message_order(["player"], Vec::<&str>::new()),
            vec![ListItem::<&str, &str>::Media("player")]
        );
    }

    #[test]
    fn players_keep_the_placeholder_away_but_never_make_clear_sensitive() {
        assert_eq!(
            list_state(0, 0),
            ListState {
                empty: true,
                can_clear: false
            }
        );
        // A player alone: no placeholder, Clear on screen but insensitive
        // (a MediaMessage cannot close).
        assert_eq!(
            list_state(1, 0),
            ListState {
                empty: false,
                can_clear: false
            }
        );
        assert_eq!(
            list_state(0, 2),
            ListState {
                empty: false,
                can_clear: true
            }
        );
        assert_eq!(
            list_state(2, 1),
            ListState {
                empty: false,
                can_clear: true
            }
        );
    }
}

#[cfg(test)]
mod group_tests {
    use super::*;

    #[test]
    fn hostile_bodies_are_valid_pango_showing_their_plain_text() {
        for body in [
            "<b>Ada</b> <i>wrote</i> <u>now</u>",
            "<a href=\"https://a.example/?a=1&b='2'\">x</a>",
            "<a href=\"javascript:alert(1)\">x</a>",
            "<b><i>x</b></i></u><a>",
            "<<b <span size='1'>&nbsp;&#0;&amp;amp; & <img src='x'/><!--",
            "tab\t newline\n escape\u{1b} nul\0 \u{202e}rtl",
            &"<b>".repeat(5000),
            &("<i>".repeat(2000) + &"</i>".repeat(2000)),
        ] {
            let mut center = NotificationCenter::new();
            center.deliver(tuna_shell_host::notifications::Incoming {
                body: body.to_owned(),
                markup: true,
                ..Default::default()
            });
            let n = &center.history()[0];
            // `<a>` is GtkLabel's own, which Pango alone does not know.
            let pango = n
                .body_pango()
                .replace("<a href=", "<span font_features=")
                .replace("</a>", "</span>");
            let (_, text, _) = gtk::pango::parse_markup(&pango, '\0')
                .unwrap_or_else(|e| panic!("{body:?} gave {pango:?}: {e}"));
            assert_eq!(text, n.body_text(), "{body:?}");
        }
    }

    #[test]
    fn read_aloud_text_joins_the_non_empty_parts_with_full_stops() {
        assert_eq!(
            read_aloud_text("Mail", "New message", "Hi"),
            "Mail. New message. Hi"
        );
        assert_eq!(
            read_aloud_text("Mail", "New message", ""),
            "Mail. New message"
        );
    }

    #[test]
    fn banner_announcement_is_role_then_source_title_and_body() {
        assert_eq!(
            announcement("Tuna Proof", "Build finished", "All tests passed"),
            "Notification, Tuna Proof, Build finished, All tests passed"
        );
        assert_eq!(
            announcement("Tuna Proof", "Build finished", ""),
            "Notification, Tuna Proof, Build finished"
        );
    }

    /// Only a freedesktop `inline-reply` action opens a reply field, and
    /// none does while the session is locked.
    #[test]
    fn a_reply_is_offered_for_inline_reply_and_never_while_locked() {
        let mut center = NotificationCenter::new();
        for incoming in [from("Chat"), gtk_sent("org.example.Chat", "room-7:1")] {
            center.deliver(incoming);
        }
        let [chat, gtk] = [&center.history()[0], &center.history()[1]];
        assert!(takes_reply(chat, "inline-reply", false));
        assert!(!takes_reply(chat, "inline-reply", true), "locked");
        assert!(!takes_reply(chat, "reply", false));
        assert!(!takes_reply(gtk, "inline-reply", false));
    }

    /// An `org.gtk.Notifications` reply button opens a reply field too, and
    /// while locked it is left out rather than drawn as a plain button.
    #[test]
    fn a_gtk_reply_button_takes_a_reply_and_is_left_out_while_locked() {
        let mut sent = gtk_sent("org.example.Chat", "room-7:1");
        sent.gtk.as_mut().unwrap().buttons = [true, false]
            .map(|reply| tuna_shell_host::notifications::GtkButton {
                action: "app.reply".to_owned(),
                target: None,
                reply,
            })
            .to_vec();
        let mut center = NotificationCenter::new();
        center.deliver(sent);
        let n = &center.history()[0];
        assert!(takes_reply(n, "button-0", false));
        assert!(!takes_reply(n, "button-0", true), "locked");
        assert!(!takes_reply(n, "button-1", false), "a plain button");
        assert!(!hides_reply(n, "button-0", false));
        assert!(hides_reply(n, "button-0", true));
        assert!(!hides_reply(n, "button-1", true), "a plain button");
    }

    #[test]
    fn list_cards_offer_the_actions_still_to_be_used() {
        let action = |id: &str| NotificationAction {
            id: id.to_owned(),
            label: id.to_owned(),
        };
        let actions = vec![
            action("default"),
            action("open"),
            action("mute"),
            action(INLINE_REPLY),
        ];
        let buttons = |center: &NotificationCenter, id: u64| -> Vec<String> {
            let n = center.history().iter().find(|n| n.id == id).unwrap();
            list_buttons(n, false)
                .iter()
                .map(|a| a.id.clone())
                .collect()
        };
        let mut center = NotificationCenter::new();
        let sent = center.deliver(Incoming {
            actions: actions.clone(),
            ..from("Chat")
        });
        assert_eq!(buttons(&center, sent), ["open", "mute"]);
        // One used from the banner is gone from the card.
        center.invoke_action(sent, "open").unwrap();
        assert_eq!(buttons(&center, sent), ["mute"]);
        // The shell's own are spent with the banner.
        let own = center.notify("Shell", "Own", "", actions, Urgency::Normal, None);
        assert!(buttons(&center, own).is_empty());
    }

    /// GNOME 51 bottom-aligns a banner's app name and time, so "Just now"
    /// shares the name's baseline; centred it was drawn 1 px higher in the
    /// paired capture (P-NT-03). The actual-GTK CARD-EXPAND proof measures
    /// the baselines.
    #[test]
    fn a_banners_time_is_pushed_down_to_the_app_names_baseline() {
        let css = include_str!("style.css");
        let rule = css
            .split(".message.banner .message-header .event-time {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("a rule for the banner header's time");
        assert_eq!(rule.trim(), "margin-top: 2px;");
    }

    /// GNOME 51's `.message-content` sits 6 px inside the left edge of
    /// `.message-box` and 12 px inside its right edge (396,83,481 inside
    /// 390,77,499), leaving 481 px rather than 487 px so a collapsed
    /// banner's body breaks where GNOME's does (P-NT-03). The actual-GTK
    /// CARD-EXPAND proof measures the laid-out collapsed body width.
    #[test]
    fn a_banners_content_matches_gnomes_481_px_width() {
        let css = include_str!("style.css");
        let rule = css
            .split(".message.banner .message-content {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("a rule for the banner's content width");
        assert_eq!(rule.trim(), "padding-right: 12px;");
    }

    /// GNOME 51's banner shadow, measured in the paired capture's frames
    /// (P-NT-03, state 26, 26b, 26c): it falls off over 8 px at the sides
    /// and 10 px below the card (RGB blue 255 against 205 at the card's
    /// edge, to bare wallpaper), where Tuna's `0 2px 4px 2px` fell off over
    /// 4 px at the sides and 7 below. A surface clips its shadow, so the
    /// banner's margin leaves the room: the sides and bottom hold the whole
    /// falloff, and the top 4 px sit under the bar as GNOME's do.
    #[test]
    fn a_banners_shadow_falls_off_like_gnomes() {
        let css = include_str!("style.css");
        let rule = css
            .split(".message.banner {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("the banner's first rule");
        assert_eq!(
            rule.split_whitespace().collect::<Vec<_>>().join(" "),
            "margin: 4px 10px 12px; box-shadow: 0 2px 6px 4px rgba(0, 0, 0, 0.2);"
        );
    }

    #[test]
    fn a_banners_expand_button_shows_only_under_the_pointer() {
        let banner = ExpandLook::banner(false);
        banner.more.set(true);
        assert_eq!(banner.opacity(), 0.0);
        banner.pointer.set(true);
        assert_eq!(banner.opacity(), 1.0);
        banner.more.set(false);
        assert_eq!(banner.opacity(), 0.0, "nothing more to see");
        assert_eq!(ExpandLook::list().opacity(), 1.0, "a date-menu card");
    }

    #[test]
    fn delete_and_backspace_close_messages_without_modifiers() {
        use gtk::gdk::{Key, ModifierType};
        let none = ModifierType::empty();
        for key in [Key::Delete, Key::KP_Delete, Key::BackSpace] {
            assert!(closes_message(key, none), "{key:?}");
            // Lock state is not a modifier binding (Num Lock, Caps Lock).
            assert!(closes_message(key, ModifierType::LOCK_MASK), "{key:?}");
            for held in [
                ModifierType::SHIFT_MASK,
                ModifierType::CONTROL_MASK,
                ModifierType::ALT_MASK,
                ModifierType::SUPER_MASK,
            ] {
                assert!(!closes_message(key, held), "{key:?} {held:?}");
            }
        }
        for key in [Key::Return, Key::space, Key::Escape, Key::d] {
            assert!(!closes_message(key, none), "{key:?}");
        }
    }

    #[test]
    fn notifications_group_per_app_newest_first() {
        // History newest first: b2, a2, a1, c, b1.
        let history = [(5, "b"), (4, "a"), (3, "a"), (2, "c"), (1, "b")];
        assert_eq!(
            group_ids(history),
            vec![("b", vec![5, 1]), ("a", vec![4, 3]), ("c", vec![2])]
        );
        assert!(group_ids(Vec::<(u64, &str)>::new()).is_empty());
    }

    use tuna_shell_host::notifications::{GtkOrigin, Incoming};

    /// File these, oldest first, and return the list's groups as member
    /// ids, which count up from 1.
    fn grouped(sent: impl IntoIterator<Item = Incoming>) -> Vec<Vec<u64>> {
        let mut center = NotificationCenter::new();
        for n in sent {
            center.deliver(n);
        }
        history_groups(&center)
            .into_iter()
            .map(|(_, ids)| ids)
            .collect()
    }

    fn from(app: &str) -> Incoming {
        Incoming {
            app: app.to_owned(),
            ..Default::default()
        }
    }

    fn threaded(app: &str, category: &str, id: &str) -> Incoming {
        Incoming {
            thread: Thread::new(category.to_owned(), id.to_owned()),
            ..from(app)
        }
    }

    fn gtk_sent(app: &str, id: &str) -> Incoming {
        Incoming {
            desktop_entry: app.to_owned(),
            gtk: Some(GtkOrigin {
                app_id: app.to_owned(),
                id: id.to_owned(),
                ..Default::default()
            }),
            ..from(app)
        }
    }

    #[test]
    fn a_conversation_of_two_leaves_its_apps_group() {
        assert_eq!(
            grouped([
                from("chat"),
                threaded("chat", "im", "room-7"),
                // Alone in its conversation, so with the app's others.
                threaded("chat", "im", "room-8"),
                threaded("chat", "im", "room-7"),
                from("mail"),
                from("chat"),
            ]),
            [vec![6, 3, 1], vec![5], vec![4, 2]]
        );
    }

    #[test]
    fn a_conversation_is_one_apps_and_one_categorys() {
        assert_eq!(
            grouped([
                threaded("chat", "im", "7"),
                threaded("mail", "im", "7"),
                threaded("chat", "im", "7"),
                threaded("mail", "im", "7"),
                threaded("chat", "call", "7"),
                threaded("chat", "call", "7"),
            ]),
            [vec![6, 5], vec![4, 2], vec![3, 1]]
        );
        // No joined string can make two conversations one.
        assert_eq!(
            grouped([
                threaded("chat", "a:b", "c"),
                threaded("chat", "a:b", "c"),
                threaded("chat", "a", "b:c"),
                threaded("chat", "a", "b:c"),
            ]),
            [vec![4, 3], vec![2, 1]]
        );
    }

    #[test]
    fn gtk_id_prefixes_group_a_conversation() {
        assert_eq!(
            grouped([
                gtk_sent("org.example.Chat", "room-7:1"),
                gtk_sent("org.example.Chat", "new-mail"),
                gtk_sent("org.example.Chat", "room-7:2"),
                gtk_sent("org.example.Chat", "room-8:1"),
                gtk_sent("org.example.Other", "room-7:3"),
            ]),
            [vec![5], vec![4, 2], vec![3, 1]]
        );
    }

    #[test]
    fn notifications_without_a_conversation_group_per_app() {
        assert_eq!(
            grouped([
                from("b"),
                gtk_sent("a", "x:1"),
                from("c"),
                gtk_sent("a", "y/1"),
                from("b"),
            ]),
            [vec![5, 1], vec![4, 2], vec![3]]
        );
    }

    #[test]
    fn collapsed_stack_peeks_like_gnome() {
        // One card: nothing peeks.
        assert!(stack_layout(1).is_empty());
        // The second card 10 px below, 6 px in per side.
        assert_eq!(stack_layout(2), vec![(6, 10)]);
        // The third 10/1.4 px further, 12 px in; never more than three.
        assert_eq!(stack_layout(3), vec![(6, 10), (12, 17)]);
        assert_eq!(stack_layout(7), stack_layout(3));
    }
}

#[cfg(test)]
mod action_dispatch_tests {
    use super::*;
    use std::cell::Cell;

    fn counting(flag: &Rc<Cell<bool>>) -> Rc<dyn Fn()> {
        let flag = flag.clone();
        Rc::new(move || flag.set(true))
    }

    /// As the UI does: take the callback, then call it.
    fn run(dispatch: &mut ActionDispatch, id: u64, action: &str) -> bool {
        let handler = dispatch.take(id, action);
        handler.inspect(|handler| handler()).is_some()
    }

    #[test]
    fn removed_history_releases_callbacks_without_invocation() {
        let mut center = NotificationCenter::new();
        let old = center.notify("old", "old", "", vec![], Urgency::Normal, None);
        let other = center.notify("other", "other", "", vec![], Urgency::Normal, None);
        let fired = Rc::new(Cell::new(false));
        let weak = Rc::downgrade(&fired);
        let mut dispatch = ActionDispatch::default();
        dispatch.register(old, "take", counting(&fired));
        dispatch.register(other, "take", Rc::new(|| {}));
        drop(fired);
        center.dismiss(old).unwrap();
        dispatch.retain_history(&center);
        assert!(
            weak.upgrade().is_some(),
            "banner absence must not mean history removal"
        );
        assert!(dispatch.live.contains(&old));
        assert!(
            !weak.upgrade().unwrap().get(),
            "reconciliation must not invoke"
        );
        center.remove(old);
        dispatch.retain_history(&center);
        assert!(
            weak.upgrade().is_none(),
            "removed callback must release captured state"
        );
        assert!(!dispatch.live.contains(&old));
        assert_eq!(dispatch.handlers.len(), 1);
        assert!(!run(&mut dispatch, old, "take"));
        center.clear_history();
        dispatch.retain_history(&center);
        assert!(dispatch.handlers.is_empty() && dispatch.live.is_empty());
    }

    #[test]
    fn bounded_history_pruning_retires_only_missing_ids() {
        let mut center = NotificationCenter::new();
        let old = center.notify("old", "old", "", vec![], Urgency::Normal, None);
        let fired = Rc::new(Cell::new(false));
        let mut dispatch = ActionDispatch::default();
        dispatch.register(old, "take", counting(&fired));
        let mut last = old;
        for _ in 0..tuna_shell_host::notifications::MAX_HISTORY {
            last = center.notify("old", "new", "", vec![], Urgency::Normal, None);
        }
        dispatch.register(last, "take", counting(&fired));
        dispatch.retain_history(&center);
        assert!(!dispatch.live.contains(&old));
        assert_eq!(dispatch.handlers.len(), 1);
        assert!(!run(&mut dispatch, old, "take"));
        assert!(!fired.get());
        assert!(dispatch.live.contains(&last));
    }

    #[test]
    fn registered_keys_fire_and_unknown_keys_do_not() {
        let mut dispatch = ActionDispatch::default();
        let fired = Rc::new(Cell::new(false));
        dispatch.register(7, "delay", counting(&fired));
        // Denied: unknown key on a known notice never fires.
        assert!(!run(&mut dispatch, 7, "snooze"));
        assert!(!fired.get());
        // Denied: unknown notice never fires.
        assert!(!run(&mut dispatch, 8, "delay"));
        assert!(!fired.get());
        // Registered pair fires exactly.
        assert!(run(&mut dispatch, 7, "delay"));
        assert!(fired.get());
    }

    #[test]
    fn dropped_notices_stop_firing_like_closed_ones() {
        let mut dispatch = ActionDispatch::default();
        let fired = Rc::new(Cell::new(false));
        dispatch.register(7, "take", counting(&fired));
        dispatch.drop_notice(7);
        assert!(!run(&mut dispatch, 7, "take"));
        assert!(!fired.get());
    }

    #[test]
    fn a_banner_ending_retires_only_what_is_not_kept() {
        let mut dispatch = ActionDispatch::default();
        let plain = Rc::new(Cell::new(false));
        let kept = Rc::new(Cell::new(false));
        dispatch.register(7, "take", counting(&plain));
        dispatch.register(9, "take", counting(&kept));
        dispatch.keep(9);
        dispatch.banner_ended(7);
        dispatch.banner_ended(9);
        assert!(!run(&mut dispatch, 7, "take"));
        assert!(run(&mut dispatch, 9, "take"));
        assert!(!plain.get());
        assert!(kept.get());
        // Used or dropped, it is kept no longer.
        assert!(!run(&mut dispatch, 9, "take"));
        dispatch.register(9, "take", counting(&plain));
        dispatch.banner_ended(9);
        assert!(!run(&mut dispatch, 9, "take"));
    }

    #[test]
    fn a_notice_with_a_button_is_kept_when_its_banner_ends() {
        let mut dispatch = ActionDispatch::default();
        let fired = Rc::new(Cell::new(false));
        for (id, key, kept) in [(1, "take", true), (2, "default", false), (3, "undo", false)] {
            let listed = [("default".into(), String::new()), (key.into(), "x".into())];
            dispatch.register(id, key, counting(&fired));
            dispatch.keep_buttons(id, &listed);
            dispatch.banner_ended(id);
            assert_eq!(run(&mut dispatch, id, key), kept, "{key}");
        }
    }

    #[test]
    fn replacement_forgets_the_old_resident_only() {
        let mut dispatch = ActionDispatch::default();
        let old = Rc::new(Cell::new(false));
        let new = Rc::new(Cell::new(false));
        dispatch.register(7, "skip", counting(&old));
        dispatch.register(9, "skip", counting(&new));
        dispatch.drop_notice(7);
        assert!(!run(&mut dispatch, 7, "skip"));
        assert!(run(&mut dispatch, 9, "skip"));
        assert!(!old.get());
        assert!(new.get());
    }

    #[test]
    fn reregistering_replaces_the_handler() {
        let mut dispatch = ActionDispatch::default();
        let first = Rc::new(Cell::new(false));
        let second = Rc::new(Cell::new(false));
        dispatch.register(7, "delay", counting(&first));
        dispatch.register(7, "delay", counting(&second));
        assert!(run(&mut dispatch, 7, "delay"));
        assert!(!first.get());
        assert!(second.get());
    }

    #[test]
    fn first_action_retires_captured_sibling_keys() {
        let mut dispatch = ActionDispatch::default();
        let take = Rc::new(Cell::new(false));
        let delay = Rc::new(Cell::new(false));
        dispatch.register(7, "take", counting(&take));
        dispatch.register(7, "delay", counting(&delay));
        // First press wins...
        assert!(run(&mut dispatch, 7, "take"));
        assert!(take.get());
        // ...then the sibling key captured before the press is dead, as
        // is a replay of the fired key: the resident is retired.
        assert!(!run(&mut dispatch, 7, "delay"));
        assert!(!run(&mut dispatch, 7, "take"));
        assert!(!delay.get());
    }

    #[test]
    fn dismiss_retires_all_keys_but_keeps_other_residents() {
        let mut dispatch = ActionDispatch::default();
        let take = Rc::new(Cell::new(false));
        let other = Rc::new(Cell::new(false));
        dispatch.register(7, "take", counting(&take));
        dispatch.register(7, "skip", counting(&take));
        dispatch.register(9, "take", counting(&other));
        // Same call the banner-close, body-click, expiry, removal, and
        // programmatic-dismiss paths make: retire without firing.
        dispatch.drop_notice(7);
        assert!(!run(&mut dispatch, 7, "take"));
        assert!(!run(&mut dispatch, 7, "skip"));
        assert!(!take.get());
        // A different live resident is unaffected.
        assert!(run(&mut dispatch, 9, "take"));
        assert!(other.get());
    }

    #[test]
    fn retired_resident_never_readmits_without_register() {
        let mut dispatch = ActionDispatch::default();
        let fired = Rc::new(Cell::new(false));
        dispatch.register(7, "take", counting(&fired));
        assert!(run(&mut dispatch, 7, "take"));
        // Retired by the dispatch above; no re-fire without a fresh post.
        assert!(!run(&mut dispatch, 7, "take"));
        // A fresh post for the same id re-admits exactly its new keys.
        dispatch.register(7, "take", counting(&fired));
        fired.set(false);
        assert!(run(&mut dispatch, 7, "take"));
        assert!(fired.get());
    }
}

#[cfg(test)]
mod timer_tests {
    use super::*;

    #[test]
    fn banners_time_out_like_gnome() {
        let t0 = Instant::now();
        let s = Duration::from_secs;
        // Shown to an active user: four seconds.
        let mut t = BannerTimer::new(t0, Some(Duration::from_millis(200)));
        assert!(!t.expired(t0 + Duration::from_millis(3900), Some(s(3))));
        assert!(t.expired(t0 + s(4), Some(s(4))));
        // Shown to an away user: stays while they stay away...
        let mut t = BannerTimer::new(t0, Some(s(30)));
        assert!(!t.expired(t0 + s(60), Some(s(90))));
        // ...and goes two seconds after they come back.
        assert!(!t.expired(t0 + s(61), Some(Duration::from_millis(500))));
        assert!(t.expired(t0 + Duration::from_millis(62_500), Some(s(2))));
        // No idle monitor: the user counts as active.
        let mut t = BannerTimer::new(t0, None);
        assert!(t.expired(t0 + s(4), None));
    }

    #[test]
    fn a_banner_the_pointer_left_goes_at_once() {
        let t0 = Instant::now();
        let s = Duration::from_secs;
        // An away user's banner waits; the pointer leaving it after
        // holding it (`_updateNotificationTimeout(0)`) sends it now.
        let mut t = BannerTimer::new(t0, Some(s(30)));
        t.expire_at(t0 + s(1));
        assert_eq!(t.deadline(), Some(t0 + s(1)));
        assert!(t.expired(t0 + s(1), Some(s(31))));
        // An active user's four seconds are cut short the same way.
        let mut t = BannerTimer::new(t0, None);
        t.expire_at(t0 + Duration::from_millis(1500));
        assert!(!t.expired(t0 + s(1), None));
        assert!(t.expired(t0 + Duration::from_millis(1500), None));
    }

    #[test]
    fn expand_click_holds_banner_only_when_pointer_is_inside() {
        let pointer_in = Cell::new(false);
        assert!(!hold_banner_if_hovered(false, &pointer_in));
        assert!(!pointer_in.get());
        assert!(hold_banner_if_hovered(true, &pointer_in));
        assert!(pointer_in.get());
    }

    #[test]
    fn due_collects_expiries_the_next_deadline_and_away_banners() {
        let t0 = Instant::now();
        let s = Duration::from_secs;
        let active = Some(Duration::from_millis(200));
        let mut early = BannerTimer::new(t0, active);
        let mut late = BannerTimer::new(t0 + s(3), active);
        // Nothing due yet: wake when the first banner goes.
        assert_eq!(
            due([(1, &mut early), (2, &mut late)], t0 + s(1), active),
            Due {
                expired: Vec::new(),
                next: Some(t0 + s(4)),
                away: false,
            }
        );
        // The first goes; wake for the second.
        assert_eq!(
            due([(1, &mut early), (2, &mut late)], t0 + s(4), Some(s(4))),
            Due {
                expired: vec![1],
                next: Some(t0 + s(7)),
                away: false,
            }
        );
        // A banner shown to an away user has no deadline until they
        // come back, then two seconds from their input.
        let mut waiting = BannerTimer::new(t0, Some(s(30)));
        let away = due([(3, &mut waiting)], t0 + s(5), Some(s(35)));
        assert_eq!(away.next, None);
        assert!(away.away && away.expired.is_empty());
        let back = due(
            [(3, &mut waiting)],
            t0 + s(6),
            Some(Duration::from_millis(500)),
        );
        assert_eq!(back.next, Some(t0 + Duration::from_millis(7_500)));
        assert!(!back.away);
        assert_eq!(due(std::iter::empty(), t0, None), Due::default());
    }

    #[test]
    fn one_banner_at_a_time_like_the_message_tray() {
        use TrayState::*;
        let (n, c) = (Urgency::Normal, Urgency::Critical);
        // (id, urgency, acknowledged): a banner is acknowledged once it
        // has shown.
        // Nothing queued: nothing shows.
        assert_eq!(tray_step(Hidden, None, &[]), TrayStep::Stay);
        // The oldest queued banner drops in, never two at once...
        assert_eq!(
            tray_step(Hidden, None, &[(1, n, false), (2, n, false)]),
            TrayStep::Show(1)
        );
        // ...and a critical one goes first.
        assert_eq!(
            tray_step(Hidden, None, &[(1, n, false), (2, c, false), (3, c, false)]),
            TrayStep::Show(2)
        );
        // GNOME's HIGH ranks between normal and critical.
        let h = Urgency::High;
        assert_eq!(
            tray_step(Hidden, None, &[(1, n, false), (2, h, false)]),
            TrayStep::Show(2)
        );
        assert_eq!(
            tray_step(Hidden, None, &[(1, h, false), (2, c, false)]),
            TrayStep::Show(2)
        );
        // Newer arrivals wait while one is dropping in or on screen,
        // critical or not: the banner on screen is never replaced.
        for state in [Showing, Shown] {
            assert_eq!(
                tray_step(
                    state,
                    Some(1),
                    &[(1, n, true), (2, c, false), (3, n, false)]
                ),
                TrayStep::Stay
            );
            // It goes once it leaves the queue (expired, dismissed, closed).
            assert_eq!(tray_step(state, Some(1), &[(2, n, false)]), TrayStep::Hide);
        }
        // The next waits for the last to slide out, unless the one
        // sliding out was queued again.
        assert_eq!(tray_step(Hiding, Some(1), &[(2, n, false)]), TrayStep::Stay);
        assert_eq!(
            tray_step(Hiding, Some(1), &[(2, n, false), (1, n, false)]),
            TrayStep::Show(1)
        );
    }

    #[test]
    fn an_updated_banner_on_screen_shows_again_in_place() {
        use TrayState::*;
        let n = Urgency::Normal;
        // The banner on screen was replaced (unacknowledged again): it
        // shows again at once, ahead of the queue, as GNOME's
        // `_updateShowingNotification` does for the notification already
        // up (a screen-time warning turning into "Limit Reached").
        for state in [Showing, Shown] {
            assert_eq!(
                tray_step(state, Some(1), &[(2, n, false), (1, n, false)]),
                TrayStep::Show(1)
            );
        }
        // Once shown again it is seen, and stays.
        assert_eq!(
            tray_step(Shown, Some(1), &[(2, n, false), (1, n, true)]),
            TrayStep::Stay
        );
    }
}

#[cfg(test)]
mod gtk_list_layout_tests {
    use super::*;

    /// Run the main loop for `ms`: mapping, layout and the zoom-ins land.
    fn run_for(ms: u64) {
        let done = Rc::new(Cell::new(false));
        let flag = done.clone();
        glib::timeout_add_local_once(Duration::from_millis(ms), move || flag.set(true));
        while !done.get() {
            glib::MainContext::default().iteration(true);
        }
    }

    /// The visible count labels (`message-group-count`) under `root`.
    fn counts(root: &gtk::Widget) -> Vec<String> {
        let mut found = Vec::new();
        if let Some(label) = root.downcast_ref::<gtk::Label>() {
            if label.has_css_class("message-group-count") && label.is_mapped() {
                found.push(label.text().to_string());
            }
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            found.extend(counts(&widget));
            child = widget.next_sibling();
        }
        found
    }

    /// A conversation's group shows its count collapsed and expanded, and
    /// expands apart from its app's group, which shows none (#1982). Run
    /// like [`prove_many_notifications_stack_without_overlap`].
    pub(super) fn prove_conversation_groups_show_their_count(app: &gtk::Application) {
        let center = Arc::new(Mutex::new(NotificationCenter::new()));
        let ui = NotifyUi::build(app, center.clone(), false);
        ui.set_banner_blocked(true);
        for (title, thread) in [
            ("Plain 1", ""),
            ("Plain 2", ""),
            ("Room 1", "room"),
            ("Room 2", "room"),
            ("Room 3", "room"),
        ] {
            center
                .lock()
                .unwrap()
                .deliver(tuna_shell_host::notifications::Incoming {
                    app: "Chat".to_owned(),
                    title: title.to_owned(),
                    thread: Thread::new(String::new(), thread.to_owned()),
                    ..Default::default()
                });
        }
        ui.refresh();
        let window = gtk::Window::builder()
            .application(app)
            .default_width(380)
            .default_height(420)
            .child(&ui.pane)
            .build();
        window.present();
        run_for(500);
        let root = ui.list.upcast_ref::<gtk::Widget>();
        assert_eq!(ui.group_widgets.borrow().len(), 2);
        assert_eq!(counts(root), ["3"], "collapsed");
        let room = ui
            .group_widgets
            .borrow()
            .keys()
            .find(|key| matches!(key, GroupKey::Thread { .. }))
            .cloned()
            .expect("the conversation's group");
        ui.set_expanded(&room, true);
        run_for(500);
        assert_eq!(counts(root), ["3"], "expanded");
        assert_eq!(*ui.expanded.borrow(), HashSet::from([room]));
        ui.set_expanded(&GroupKey::App("Chat".to_owned()), true);
        run_for(500);
        assert_eq!(counts(root), ["3"], "the app's group shows no count");
        assert!(ui.collapse_expanded());
        assert!(ui.expanded.borrow().is_empty());
        window.close();
        ui.banner_window.close();
    }

    /// Many notifications (#1561): once the list outgrows the calendar's
    /// pane every message still gets its natural height, one under the
    /// next, as in GNOME's scrolled MessageView. The list used to get only
    /// its minimum height, squeezing collapsed groups to a header and
    /// letting single cards draw over their neighbours.
    ///
    /// Not a test of its own: the ratchet counts every ignored test, so the
    /// admitted real-GTK notification test in `gtk_action_lifecycle_tests`
    /// runs this first, in the same private X11/D-Bus session.
    pub(super) fn prove_many_notifications_stack_without_overlap(app: &gtk::Application) {
        let center = Arc::new(Mutex::new(NotificationCenter::new()));
        let ui = NotifyUi::build(app, center.clone(), false);
        // As with the date menu open: everything goes to the list.
        ui.set_banner_blocked(true);
        let body = "A body long enough to wrap onto a second line of the card in the list";
        {
            let mut center = center.lock().unwrap();
            for i in 0..14 {
                // Five apps' groups of two or three.
                let app = format!("Stack App {}", i % 5);
                center.notify(
                    &app,
                    &format!("Grouped {i}"),
                    body,
                    Vec::new(),
                    Urgency::Normal,
                    None,
                );
            }
            for i in 0..4 {
                let app = format!("Single App {i}");
                center.notify(
                    &app,
                    &format!("Single {i}"),
                    body,
                    Vec::new(),
                    Urgency::Normal,
                    None,
                );
            }
        }
        ui.refresh();
        let window = gtk::Window::builder()
            .application(app)
            .default_width(380)
            .default_height(420)
            .child(&ui.pane)
            .build();
        window.present();
        run_for(1500);
        assert!(ui.list.is_mapped(), "the calendar's list is on screen");
        let scroller = ui
            .list
            .ancestor(gtk::ScrolledWindow::static_type())
            .expect("the list scrolls");
        let (_, wanted, _, _) = ui.list.measure(gtk::Orientation::Vertical, ui.list.width());
        assert!(
            wanted > scroller.height(),
            "the list outgrows its pane ({wanted} in {})",
            scroller.height()
        );
        let mut items = 0;
        let mut bottom = 0.0_f32;
        let mut child = ui.list.first_child();
        while let Some(item) = child {
            child = item.next_sibling();
            if !item.is_visible() {
                continue;
            }
            let (_, natural, _, _) = item.measure(gtk::Orientation::Vertical, item.width());
            assert!(
                item.height() >= natural,
                "message {items} squeezed to {} of its {natural} px",
                item.height()
            );
            let bounds = item.compute_bounds(&ui.list).expect("listed item bounds");
            assert!(
                bounds.y() + 0.5 >= bottom,
                "message {items} at {} overlaps the one above ending at {bottom}",
                bounds.y()
            );
            bottom = bounds.y() + bounds.height();
            items += 1;
        }
        // Five groups and four single cards.
        assert_eq!(items, 9);
        window.close();
        ui.banner_window.close();
        println!("NOTIFY-STACK pass 18 notifications (5 collapsed groups, 4 singles) overflowing the calendar list each keep their natural height, stacked without overlap; actual GTK layout under Xvfb");
    }
}

/// Notification cards on a real accessibility bus (#2385): GTK's AT-SPI
/// backend, a `dbus-daemon`, and this test as both the registry and the
/// assistive tools.
#[cfg(test)]
mod gtk_link_accessible_tests {
    use super::*;
    use crate::launcher_entries::tests::{connect, private_bus, spin_until};

    const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
    const REGISTRY: &str = "org.a11y.atspi.Registry";
    const ROOT: &str = "/org/a11y/atspi/accessible/root";
    const REGISTRY_XML: &str = r#"<node><interface name="org.a11y.atspi.Socket">
        <method name="Embed"><arg type="(so)" direction="in"/><arg type="(so)" direction="out"/></method>
      </interface><interface name="org.a11y.atspi.Registry">
        <method name="GetRegisteredEvents"><arg type="a(ss)" direction="out"/></method>
      </interface></node>"#;

    /// One call to the application under test. It answers from this
    /// thread's main loop, so the reply is awaited there.
    fn ask(
        tool: &gio::DBusConnection,
        app: &str,
        path: &str,
        interface: &str,
        method: &str,
    ) -> glib::Variant {
        let reply = Rc::new(RefCell::new(None));
        let slot = reply.clone();
        tool.call(
            Some(app),
            path,
            interface,
            method,
            None,
            None,
            gio::DBusCallFlags::NONE,
            5000,
            gio::Cancellable::NONE,
            move |result| *slot.borrow_mut() = Some(result),
        );
        spin_until(method, || reply.borrow().is_some());
        let result = reply.borrow_mut().take().unwrap();
        result.unwrap_or_else(|error| panic!("{method} on {path}: {error}"))
    }

    /// Every object path under `path`, read as a tool reads the tree.
    fn read_tree(tool: &gio::DBusConnection, app: &str, path: &str, found: &mut Vec<String>) {
        found.push(path.to_owned());
        let children = ask(tool, app, path, ACCESSIBLE, "GetChildren").child_value(0);
        for child in children.iter() {
            let child = child.child_value(1);
            read_tree(tool, app, child.str().unwrap(), found);
        }
    }

    /// The object paths `Cache.GetItems` lists: every tool's first call.
    fn cached(tool: &gio::DBusConnection, app: &str) -> Vec<String> {
        ask(
            tool,
            app,
            "/org/a11y/atspi/cache",
            "org.a11y.atspi.Cache",
            "GetItems",
        )
        .child_value(0)
        .iter()
        .map(|item| {
            let path = item.child_value(0).child_value(1);
            path.str().unwrap().to_owned()
        })
        .collect()
    }

    /// The gtk-shell-shard job (shard 1) runs this under a private Xvfb/D-Bus
    /// with `TUNA_REQUIRE_NOTIFY_LINK=1` and requires its pass marker;
    /// anywhere else it skips. Without `card`'s link accessibles GTK aborts this
    /// process in the last `GetItems`, as it did the shell.
    #[test]
    fn actual_gtk_link_card_leaves_the_accessibility_cache() {
        if std::env::var("TUNA_REQUIRE_NOTIFY_LINK").as_deref() != Ok("1") {
            eprintln!("skipping actual_gtk_link_card_leaves_the_accessibility_cache: needs TUNA_REQUIRE_NOTIFY_LINK=1");
            return;
        }
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
        let bus = private_bus().expect("the admitted test needs dbus-daemon");
        // Read when GTK makes its first accessible, below.
        std::env::set_var("AT_SPI_BUS_ADDRESS", &bus.1);
        std::env::remove_var("GTK_A11Y");
        let tool = connect(&bus.1);
        let app = Rc::new(RefCell::new(None));
        let embedded = app.clone();
        let registry = gio::DBusNodeInfo::for_xml(REGISTRY_XML).unwrap();
        let interface = |name| registry.lookup_interface(name).unwrap();
        tool.register_object(ROOT, &interface("org.a11y.atspi.Socket"))
            .method_call(move |_, sender, _, _, _, _, invocation| {
                *embedded.borrow_mut() = sender.map(str::to_owned);
                let root = glib::variant::ObjectPath::try_from(ROOT.to_owned()).unwrap();
                invocation.return_value(Some(&((REGISTRY, root),).to_variant()));
            })
            .build()
            .unwrap();
        tool.register_object("/org/a11y/atspi/registry", &interface(REGISTRY))
            .method_call(|_, _, _, _, _, _, invocation| {
                // No tool has asked for events.
                let none: Vec<(String, String)> = Vec::new();
                invocation.return_value(Some(&(none,).to_variant()));
            })
            .build()
            .unwrap();
        let owned = Rc::new(Cell::new(false));
        let owns = owned.clone();
        let _name = gio::bus_own_name_on_connection(
            &tool,
            REGISTRY,
            gio::BusNameOwnerFlags::NONE,
            move |_, _| owns.set(true),
            |_, _| {},
        );
        spin_until("the registry's name", || owned.get());

        gtk::init().expect("actual GTK display required");
        // Making the link's accessible at the wrong moment is a critical.
        glib::log_set_fatal_mask(
            Some("Gtk"),
            glib::LogLevels::LEVEL_CRITICAL | glib::LogLevels::LEVEL_ERROR,
        );
        let mut center = NotificationCenter::new();
        let id = center.deliver(tuna_shell_host::notifications::Incoming {
            app: "Link fixture".to_owned(),
            title: "Link".to_owned(),
            body: "Sent with <a href=\"https://a.example\">a link</a>".to_owned(),
            markup: true,
            ..Default::default()
        });
        let shown = card(center.history().iter().find(|n| n.id == id).unwrap());
        assert!(shown.body.as_ref().unwrap().label().contains("<a "));
        let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let window = gtk::Window::builder().child(&holder).build();
        window.present();
        spin_until("the application on the accessibility bus", || {
            app.borrow().is_some()
        });
        let app = app.borrow().clone().unwrap();
        // The window alone, then a banner arriving while a tool is there.
        let mut before = Vec::new();
        read_tree(&tool, &app, ROOT, &mut before);
        holder.append(&shown.widget);
        let mut with_card = Vec::new();
        read_tree(&tool, &app, ROOT, &mut with_card);
        // The card, its header's and its own labels, and the link itself.
        assert!(
            with_card.len() >= before.len() + 5,
            "the tool read the card: {with_card:?}"
        );
        let mut listed = cached(&tool, &app);
        let count = listed.len();
        listed.sort();
        listed.dedup();
        assert_eq!(listed.len(), count, "nothing is listed twice");
        // The banner goes; the next tool to connect asks for everything.
        holder.remove(&shown.widget);
        drop(shown);
        let left = cached(&tool, &app);
        for path in with_card.iter().filter(|path| !before.contains(path)) {
            assert!(!left.contains(path), "{path} outlived its card");
        }
        assert!(!left.is_empty(), "the window is still listed");
        window.close();
        println!("NOTIFY-LINK-A11Y pass a notification card with a link, read over AT-SPI and then removed, leaves no accessible behind for the next assistive tool; actual GTK and dbus-daemon under Xvfb");
    }
}

#[cfg(test)]
mod gtk_action_lifecycle_tests {
    use super::*;
    use std::cell::Cell;

    fn button(root: &impl IsA<gtk::Widget>, wanted: &str) -> gtk::Button {
        fn collect(widget: &gtk::Widget, wanted: &str, found: &mut Vec<gtk::Button>) {
            if let Some(button) = widget.downcast_ref::<gtk::Button>() {
                if button.label().as_deref() == Some(wanted)
                    || (wanted == "close" && button.has_css_class("message-close-button"))
                    || (wanted == "expand" && button.has_css_class("message-expand-button"))
                {
                    found.push(button.clone());
                }
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                collect(&widget, wanted, found);
                child = widget.next_sibling();
            }
        }
        let mut found = Vec::new();
        collect(root.as_ref(), wanted, &mut found);
        assert_eq!(found.len(), 1, "one captured {wanted} button required");
        found.pop().unwrap()
    }

    /// The banner card's own click gesture (its body, not a button).
    fn banner_body(root: &impl IsA<gtk::Widget>) -> gtk::GestureClick {
        fn find(widget: &gtk::Widget) -> Option<gtk::GestureClick> {
            if widget.has_css_class("banner") {
                let controllers = widget.observe_controllers();
                return (0..controllers.n_items())
                    .find_map(|i| controllers.item(i).and_downcast::<gtk::GestureClick>());
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                if let Some(found) = find(&widget) {
                    return Some(found);
                }
                child = widget.next_sibling();
            }
            None
        }
        find(root.as_ref()).expect("a banner card with a body gesture")
    }

    /// The one message body label under `root`.
    fn body_label(root: &impl IsA<gtk::Widget>) -> gtk::Label {
        fn find(widget: &gtk::Widget) -> Option<gtk::Label> {
            if widget.has_css_class("message-body") {
                return widget.clone().downcast().ok();
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                if let Some(found) = find(&widget) {
                    return Some(found);
                }
                child = widget.next_sibling();
            }
            None
        }
        find(root.as_ref()).expect("a message body")
    }

    /// The one label with CSS class `class` under `root`.
    fn label_with_class(root: &impl IsA<gtk::Widget>, class: &str) -> gtk::Label {
        fn collect(widget: &gtk::Widget, class: &str, found: &mut Vec<gtk::Label>) {
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                if label.has_css_class(class) {
                    found.push(label.clone());
                }
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                collect(&widget, class, found);
                child = widget.next_sibling();
            }
        }
        let mut found = Vec::new();
        collect(root.as_ref(), class, &mut found);
        assert_eq!(found.len(), 1, "one {class} label required");
        found.pop().unwrap()
    }

    /// Where a label draws its text's baseline, in `root`'s coordinates.
    fn text_baseline(label: &gtk::Label, root: &impl IsA<gtk::Widget>) -> f64 {
        let top = f64::from(label.compute_bounds(root).expect("laid out").y());
        let (_, y) = label.layout_offsets();
        top + f64::from(y) + f64::from(label.layout().baseline()) / f64::from(gtk::pango::SCALE)
    }

    /// Every label's text under `root`, in widget order.
    fn labels(root: &impl IsA<gtk::Widget>) -> Vec<String> {
        fn collect(widget: &gtk::Widget, found: &mut Vec<String>) {
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                found.push(label.text().to_string());
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                collect(&widget, found);
                child = widget.next_sibling();
            }
        }
        let mut found = Vec::new();
        collect(root.as_ref(), &mut found);
        found
    }

    /// Let the banner finish dropping in or sliding out, as a running
    /// session would: one banner at a time, so the next waits for it.
    fn settle(ui: &Rc<NotifyUi>) {
        let end = Instant::now() + Duration::from_secs(5);
        while matches!(ui.tray.get(), TrayState::Showing | TrayState::Hiding) {
            assert!(Instant::now() < end, "banner never settled");
            glib::MainContext::default().iteration(true);
        }
    }

    fn post(ui: &Rc<NotifyUi>) -> (u64, gtk::Button, gtk::Button, Rc<Cell<u32>>) {
        settle(ui);
        let id = ui
            .post_with_actions(
                "Owned callback fixture",
                "",
                "Break",
                "",
                &[
                    ("take".into(), "Take".into()),
                    ("delay".into(), "Delay".into()),
                ],
                Urgency::Normal,
                None,
            )
            .unwrap();
        settle(ui);
        assert_eq!(ui.showing.get(), Some(id), "the new banner is on screen");
        let fired = Rc::new(Cell::new(0));
        for key in ["take", "delay"] {
            let count = fired.clone();
            ui.on_notification_action(id, key, Rc::new(move || count.set(count.get() + 1)));
        }
        (
            id,
            button(&ui.banner_box, "Take"),
            button(&ui.banner_box, "Delay"),
            fired,
        )
    }

    /// The `inline-reply` button opens a reply field that holds the banner,
    /// survives an update, collapses on Escape, sends once on Enter or
    /// Send, and is gone while the session is locked.
    fn prove_inline_reply(ui: &Rc<NotifyUi>, center: &Arc<Mutex<NotificationCenter>>) {
        let post = |title: &str, replaces: Option<u64>| {
            settle(ui);
            let id = ui
                .post_with_actions(
                    "Chat fixture",
                    "",
                    title,
                    "",
                    &[
                        ("inline-reply".into(), "Reply".into()),
                        ("mute".into(), "Mute".into()),
                    ],
                    Urgency::Normal,
                    replaces,
                )
                .unwrap();
            settle(ui);
            assert_eq!(ui.showing.get(), Some(id));
            id
        };
        let entry = || {
            ui.reply
                .borrow()
                .as_ref()
                .expect("a reply field")
                .entry
                .clone()
        };
        let escape = |entry: &gtk::Entry| {
            let row = entry.parent().expect("the reply row");
            let controllers = row.observe_controllers();
            let keys = (0..controllers.n_items())
                .find_map(|i| {
                    controllers
                        .item(i)
                        .and_downcast::<gtk::EventControllerKey>()
                })
                .expect("the reply row's keys");
            assert!(keys.emit_by_name::<bool>(
                "key-pressed",
                &[
                    &gtk::glib::translate::IntoGlib::into_glib(gtk::gdk::Key::Escape),
                    &0u32,
                    &gtk::gdk::ModifierType::empty(),
                ],
            ));
        };
        // Whether the center counts the reply as sent.
        let spent = |id: u64| {
            let center = center.lock().unwrap();
            let n = center.history().iter().find(|n| n.id == id).unwrap();
            !n.pending_actions().contains(&"inline-reply")
        };

        let id = post("Lunch?", None);
        let reply = button(&ui.banner_box, "Reply");
        assert!(!entry().parent().unwrap().get_visible(), "opens collapsed");
        reply.emit_clicked();
        assert!(ui.replying.get());
        assert!(entry().parent().unwrap().get_visible());
        assert!(!reply.parent().unwrap().get_visible());
        let send = button(&ui.banner_box, "Send");
        entry().set_text("  ");
        assert!(!send.is_sensitive(), "a blank reply cannot be sent");
        entry().emit_activate();
        assert_eq!(ui.showing.get(), Some(id));
        // A reply being typed outlives the banner's time on screen.
        entry().set_text("On my");
        entry().set_position(2);
        *ui.timer.borrow_mut() = Some(BannerTimer {
            shown: Instant::now() - Duration::from_secs(10),
            deadline: Some(Instant::now() - Duration::from_secs(1)),
        });
        ui.update();
        assert_eq!(ui.showing.get(), Some(id), "typing holds the banner");
        // The next message updates the banner: the draft moves with it.
        let old = entry();
        assert_eq!(post("Lunch? Now?", Some(id)), id);
        assert_ne!(entry(), old);
        assert!(ui.replying.get());
        assert_eq!((entry().text().as_str(), entry().position()), ("On my", 2));
        // A stray click on the card does not activate it meanwhile.
        banner_body(&ui.banner_box).emit_by_name::<()>("released", &[&1i32, &0f64, &0f64]);
        assert_eq!(ui.showing.get(), Some(id));
        // Escape collapses the field, not the banner, and keeps the draft.
        escape(&entry());
        assert!(!ui.replying.get());
        assert_eq!(ui.showing.get(), Some(id));
        assert!(!entry().parent().unwrap().get_visible());
        button(&ui.banner_box, "Reply").emit_clicked();
        assert_eq!(entry().text(), "On my");
        entry().set_text("On my way");
        assert!(!spent(id));
        entry().emit_activate();
        settle(ui);
        assert_eq!(ui.showing.get(), None, "Enter sends and the banner goes");
        assert!(!ui.replying.get() && ui.reply.borrow().is_none());
        assert!(spent(id));

        // The Send button does the same.
        let id = post("Coffee?", None);
        button(&ui.banner_box, "Reply").emit_clicked();
        entry().set_text("Yes");
        button(&ui.banner_box, "Send").emit_clicked();
        settle(ui);
        assert_eq!(ui.showing.get(), None);
        assert!(spent(id));

        // Locking takes the open field away unsent; captured widgets and
        // arrivals while locked offer none.
        let id = post("Tea?", None);
        let reply = button(&ui.banner_box, "Reply");
        reply.emit_clicked();
        entry().set_text("half a rep");
        let captured = entry();
        ui.set_locked(true);
        settle(ui);
        assert_eq!(ui.showing.get(), None);
        assert!(!ui.replying.get() && ui.reply.borrow().is_none());
        captured.emit_activate();
        reply.emit_clicked();
        assert!(!ui.replying.get());
        assert!(!spent(id));
        ui.post_with_actions(
            "Chat fixture",
            "",
            "Still there?",
            "",
            &[("inline-reply".into(), "Reply".into())],
            Urgency::Critical,
            None,
        )
        .unwrap();
        settle(ui);
        assert!(ui.reply.borrow().is_none() && !ui.banner_window.is_visible());
        ui.set_locked(false);
        settle(ui);
        assert!(ui.reply.borrow().is_some(), "offered again once unlocked");
        ui.clear.emit_clicked();
        settle(ui);

        // An org.gtk.Notifications reply button, unlabelled, opens the same
        // field; sending spends that button's own key and is followed up as
        // any of the app's buttons is.
        let followed = Rc::new(RefCell::new(Vec::new()));
        let log = followed.clone();
        ui.on_gtk_activated(Rc::new(move |app, _| log.borrow_mut().push(app.to_owned())));
        let button_of = |reply| tuna_shell_host::notifications::GtkButton {
            action: "reply".into(),
            target: None,
            reply,
        };
        let action = |id: &str, label: &str| tuna_shell_host::notifications::NotificationAction {
            id: id.into(),
            label: label.into(),
        };
        let id = center
            .lock()
            .unwrap()
            .deliver(tuna_shell_host::notifications::Incoming {
                app: "Chat fixture".into(),
                title: "Tea?".into(),
                actions: vec![action("button-0", "Mute"), action("button-1", "")],
                gtk: Some(tuna_shell_host::notifications::GtkOrigin {
                    app_id: "org.example.Chat".into(),
                    id: "n1".into(),
                    buttons: vec![button_of(false), button_of(true)],
                    ..Default::default()
                }),
                ..Default::default()
            });
        ui.update();
        settle(ui);
        assert_eq!(ui.showing.get(), Some(id));
        button(&ui.banner_box, "Reply").emit_clicked();
        entry().set_text("Yes");
        entry().emit_activate();
        settle(ui);
        assert_eq!(ui.showing.get(), None);
        assert_eq!(*followed.borrow(), ["org.example.Chat"]);
        assert_eq!(
            center.lock().unwrap().history()[0].pending_actions(),
            ["button-0"]
        );
        ui.clear.emit_clicked();
        settle(ui);
    }

    /// The first widget under `root` with the CSS class, in widget order.
    fn with_class(root: &gtk::Widget, class: &str) -> Option<gtk::Widget> {
        if root.has_css_class(class) {
            return Some(root.clone());
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            if let Some(found) = with_class(&widget, class) {
                return Some(found);
            }
            child = widget.next_sibling();
        }
        None
    }

    /// The card under `root` with that title.
    fn card_titled(root: &gtk::Widget, title: &str) -> Option<gtk::Widget> {
        let mut child = root.first_child();
        while let Some(widget) = child {
            if let Some(found) = card_titled(&widget, title) {
                return Some(found);
            }
            child = widget.next_sibling();
        }
        (root.has_css_class("message") && labels(root).iter().any(|l| l == title))
            .then(|| root.clone())
    }

    /// Run the main loop for `ms`.
    fn run_for(ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            glib::MainContext::default().iteration(false);
        }
    }

    /// Run the main loop until `done`: an animation takes as long as the
    /// machine's load makes it.
    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        // Wakes the loop, so the deadline holds with nothing to dispatch.
        let tick =
            glib::timeout_add_local(Duration::from_millis(5), || glib::ControlFlow::Continue);
        while !done() {
            assert!(Instant::now() < end, "timed out: {what}");
            glib::MainContext::default().iteration(true);
        }
        tick.remove();
    }

    fn sent(title: &str, body: &str, urgency: Urgency) -> tuna_shell_host::notifications::Incoming {
        tuna_shell_host::notifications::Incoming {
            app: "Expand fixture".to_owned(),
            title: title.to_owned(),
            body: body.to_owned(),
            actions: vec![NotificationAction {
                id: "open".to_owned(),
                label: "Open".to_owned(),
            }],
            urgency,
            ..Default::default()
        }
    }

    /// A card's expand and collapse (`Message.expand`/`unexpand`): the
    /// body's height and the action area ease and the button turns, a
    /// reversal carries on from what is drawn, and Reduced Motion or
    /// animations off land at once. The gtk-shell job runs this under
    /// private Xvfb/D-Bus with `TUNA_REQUIRE_CARD_EXPAND=1`; else it skips.
    #[test]
    fn actual_gtk_cards_expand_and_collapse_with_motion() {
        use crate::transient::MotionBin;
        use tuna_shell_control::{MotionLevel, MotionPolicy};
        if std::env::var("TUNA_REQUIRE_CARD_EXPAND").as_deref() != Ok("1") {
            eprintln!("skipping actual_gtk_cards_expand_and_collapse_with_motion: needs TUNA_REQUIRE_CARD_EXPAND=1");
            return;
        }
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
        gtk::init().expect("actual GTK display required");
        crate::motion::set(MotionPolicy::default());
        let app = gtk::Application::builder()
            .application_id("org.tuna.CardExpandProof")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let center = Arc::new(Mutex::new(NotificationCenter::new()));
        let ui = NotifyUi::build(&app, center.clone(), false);
        ui.set_banner_blocked(true);
        let window = gtk::Window::builder()
            .application(&app)
            .default_width(380)
            .default_height(600)
            .child(&ui.pane)
            .build();
        window.present();
        let long = "A body that runs on past one line of the list. ".repeat(12);
        // The body alone first: without actions nothing else can ease.
        let alone = center
            .lock()
            .unwrap()
            .deliver(tuna_shell_host::notifications::Incoming {
                actions: Vec::new(),
                ..sent("Long", &long, Urgency::Normal)
            });
        ui.refresh();
        let list = ui.list.clone().upcast::<gtk::Widget>();
        wait_for("the card is laid out", || {
            ui.list.is_mapped() && body_label(&list).height() > 0
        });
        let card = card_titled(&list, "Long").expect("the card");
        let expand = button(&list, "expand");
        wait_for("there is more to see", || expand.opacity() > 0.0);
        run_for(300);
        let collapsed = card.height();
        let started = Instant::now();
        expand.emit_clicked();
        let mut heights = Vec::new();
        while started.elapsed() < Duration::from_millis(600) {
            glib::MainContext::default().iteration(false);
            heights.push(card.height());
        }
        let expanded = card.height();
        assert!(expanded > collapsed, "{collapsed} {expanded}");
        assert!(
            heights.iter().any(|&h| h > collapsed && h < expanded),
            "the card jumped from {collapsed} to {expanded}"
        );
        // Then a card with actions under its body.
        ui.remove(&[alone]);
        wait_for("the list empties", || ui.empty.is_mapped());
        center
            .lock()
            .unwrap()
            .deliver(sent("Long", &long, Urgency::Normal));
        ui.refresh();
        wait_for("the second card is laid out", || {
            card_titled(&list, "Long").is_some_and(|card| card.height() > 0)
        });
        let card = card_titled(&list, "Long").expect("the card");
        let expand = button(&list, "expand");
        wait_for("there is more to see", || expand.opacity() > 0.0);
        run_for(300);
        let collapsed = card.height();
        expand.emit_clicked();
        wait_for("expanded", || {
            card.height() > collapsed
                && expand
                    .child()
                    .and_downcast::<MotionBin>()
                    .is_some_and(|a| a.rotation() == 180.0)
        });
        run_for(100);
        let body = body_label(&list);
        let bin = body.parent().and_downcast::<MotionBin>().expect("body bin");
        let arrow = expand.child().and_downcast::<MotionBin>().expect("arrow");
        let open = button(&list, "Open");
        let actions = open
            .ancestor(MotionBin::static_type())
            .and_downcast::<MotionBin>()
            .expect("action bin");
        assert_eq!(arrow.rotation(), 180.0);
        assert_eq!(body.lines(), EXPANDED_LINES);
        assert!(open.is_mapped());

        // Collapsing keeps the expanded lines until it ends.
        expand.emit_clicked();
        assert_eq!(body.lines(), EXPANDED_LINES);
        assert!(!card.has_css_class("expanded"));
        wait_for("part way shut", || {
            let angle = arrow.rotation();
            angle > 0.0 && angle < 180.0 && bin.frame().extent < 0.9
        });
        assert_eq!(body.lines(), EXPANDED_LINES);
        assert_eq!(expand.opacity(), 1.0, "the button stays while it shrinks");
        // Reversed mid-way: on from the drawn height and angle.
        let (extent, angle) = (bin.frame().extent, arrow.rotation());
        expand.emit_clicked();
        assert!(card.has_css_class("expanded"));
        assert!((bin.frame().extent - extent).abs() < 0.01, "height jumped");
        assert!((arrow.rotation() - angle).abs() < 1e-6, "angle jumped");
        wait_for("open again", || {
            arrow.rotation() == 180.0 && bin.frame().extent == 1.0
        });
        assert!(open.is_mapped() && body.lines() == EXPANDED_LINES);
        expand.emit_clicked();
        wait_for("collapsed", || {
            body.lines() == 1 && !open.is_mapped() && arrow.rotation() == 0.0
        });
        wait_for("its collapsed height", || card.height() == collapsed);
        wait_for("and it can expand again", || expand.opacity() == 1.0);

        // Reduced Motion and animations off land at once.
        for level in [MotionLevel::FadeOnly, MotionLevel::Off] {
            crate::motion::set(MotionPolicy::new(level, 1.0));
            expand.emit_clicked();
            assert_eq!(arrow.rotation(), 180.0, "{level:?}");
            assert_eq!(bin.frame().extent, 1.0, "{level:?}");
            assert_eq!(actions.frame().extent, 1.0, "{level:?}");
            assert_eq!(body.lines(), EXPANDED_LINES);
            expand.emit_clicked();
            assert_eq!(arrow.rotation(), 0.0, "{level:?}");
            assert_eq!(body.lines(), 1, "{level:?}");
            wait_for("actions hidden", || !open.is_mapped());
        }
        crate::motion::set(MotionPolicy::default());
        ui.clear.emit_clicked();
        prove_banner_header_and_actions(&ui, &center);
        window.close();
        ui.banner_window.close();
        println!("CARD-EXPAND pass actual GTK banners draw the expand button only under the pointer, put the time on the app name's baseline, size their collapsed body to GNOME's 481 px width, leave their shadow 10 px at the sides and 12 below the card, and span the card with their actions; message cards ease body height and actions and turn the expand button over 200 ms, keep their lines while shrinking, reverse from the drawn frame, land under Reduced Motion and with animations off");
    }

    /// GNOME 51's banner (P-NT-03's capture): no expand button while the
    /// pointer is not on it, collapsed body laid out at GNOME's 481 px
    /// width inside the 513 px card, and its actions share the card's
    /// width, 31px high and 11px in from its edges (491x31 at 1280x800).
    fn prove_banner_header_and_actions(ui: &Rc<NotifyUi>, center: &Arc<Mutex<NotificationCenter>>) {
        let style = gtk::CssProvider::new();
        style.load_from_string(include_str!("style.css"));
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().unwrap(),
            &style,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        // An open list would settle the banners as seen (`settle_listed`).
        ui.pane.set_visible(false);
        ui.set_banner_blocked(false);
        // Collapsed normal banner: body sits at GNOME's 481 px content
        // width (499 - 6 - 12) inside the 513 px card, single-line and
        // end-ellipsized.
        settle(ui);
        let collapsed_id = center
            .lock()
            .unwrap()
            .deliver(tuna_shell_host::notifications::Incoming {
                actions: vec![NotificationAction {
                    id: "reply".into(),
                    label: "Reply".into(),
                }],
                ..sent(
                    "mail normal summary",
                    "mail normal body: a long message that does not fit on the one line a collapsed banner gives it, so the expanded banner shows more of it",
                    Urgency::Normal,
                )
            });
        ui.refresh();
        settle(ui);
        assert_eq!(ui.showing.get(), Some(collapsed_id));
        run_for(400);
        let collapsed_banner = ui.banner_box.first_child().expect("a collapsed banner");
        assert!(!collapsed_banner.has_css_class("expanded"));
        let collapsed_body = body_label(&collapsed_banner);
        assert_eq!(collapsed_body.lines(), 1);
        assert_eq!(collapsed_body.ellipsize(), gtk::pango::EllipsizeMode::End);
        assert!(collapsed_body.layout().is_ellipsized());
        assert_eq!(collapsed_banner.width(), 513);
        assert_eq!(collapsed_body.width(), 481);
        // The card's margins leave its shadow room (`a_banners_shadow_falls_off_like_gnomes`):
        // 10 px a side, 4 px above and 12 below, with the card still
        // 4 px under the bar and centred.
        assert_eq!(ui.banner_box.width() - collapsed_banner.width(), 20);
        assert_eq!(ui.banner_box.height() - collapsed_banner.height(), 16);
        ui.remove(&[collapsed_id]);
        settle(ui);
        // The first two fit in equal shares. The long labels do not: those
        // buttons take what they need and the card stays as wide.
        let mut width = None;
        for (labels, equal) in [
            (&["Reply"][..], true),
            (&["Open", "Snooze"][..], true),
            (
                &["Open", "Mark as read", "Remind me again tomorrow"][..],
                false,
            ),
            (
                &["Yes", "No", "Remind me again tomorrow morning"][..],
                false,
            ),
            (
                &["Reply", "Mark as read", "Mute conversation", "Archive"][..],
                false,
            ),
        ] {
            settle(ui);
            let id = center
                .lock()
                .unwrap()
                .deliver(tuna_shell_host::notifications::Incoming {
                    actions: labels
                        .iter()
                        .map(|label| NotificationAction {
                            id: label.to_lowercase(),
                            label: label.to_string(),
                        })
                        .collect(),
                    ..sent("Banner", "body", Urgency::Critical)
                });
            ui.refresh();
            settle(ui);
            assert_eq!(ui.showing.get(), Some(id));
            run_for(400);
            let banner = ui.banner_box.first_child().expect("a banner");
            let expand = button(&ui.banner_box, "expand");
            assert_eq!(expand.opacity(), 0.0, "no pointer on the banner");
            assert!(expand.is_visible(), "it keeps its place");
            let controllers = banner.observe_controllers();
            let motion = (0..controllers.n_items())
                .find_map(|i| {
                    controllers
                        .item(i)
                        .and_downcast::<gtk::EventControllerMotion>()
                })
                .expect("the banner follows the pointer");
            motion.emit_by_name::<()>("enter", &[&1f64, &1f64]);
            assert_eq!(expand.opacity(), 1.0, "the pointer is on the banner");

            // GNOME 51 lays the header's app name and time in one
            // bottom-aligned box (messageList.js MessageHeader), so their
            // text shares a baseline: in the paired capture (P-NT-03) both
            // end on one row, and "Just now" was drawn 1 px above it.
            let name = text_baseline(&label_with_class(&banner, "message-source-title"), &banner);
            let time = text_baseline(&label_with_class(&banner, "event-time"), &banner);
            assert!(
                (name - time).abs() < 1.0,
                "the time sits on the app name's baseline ({time} against {name}): {labels:?}"
            );

            let bounds = |w: &gtk::Widget| w.compute_bounds(&ui.banner_box).expect("laid out");
            let card = bounds(&banner);
            assert_eq!(
                card.width(),
                *width.get_or_insert(card.width()),
                "{labels:?}"
            );
            let buttons: Vec<_> = labels
                .iter()
                .map(|label| bounds(button(&ui.banner_box, label).upcast_ref()))
                .collect();
            let (first, last) = (buttons[0], buttons[buttons.len() - 1]);
            assert_eq!(first.x() - card.x(), 11.0, "{labels:?}");
            assert_eq!(
                (card.x() + card.width()) - (last.x() + last.width()),
                11.0,
                "{labels:?}"
            );
            assert_eq!(
                (card.y() + card.height()) - (first.y() + first.height()),
                11.0,
                "{labels:?}"
            );
            for b in &buttons {
                assert_eq!(b.height(), 31.0, "{labels:?}");
                if equal {
                    assert!((b.width() - first.width()).abs() <= 1.0, "{labels:?}");
                }
            }

            motion.emit_by_name::<()>("leave", &[]);
            assert_eq!(expand.opacity(), 0.0, "the pointer left the banner");
            ui.remove(&[id]);
        }
        settle(ui);
    }

    /// The pointer coming onto a shown banner gives it the keyboard, and
    /// the banner lets go once the pointer has left it, though a critical
    /// one stays on screen (messageTray.js `_ensureBannerFocused`).
    fn prove_hover_takes_the_keyboard(ui: &Rc<NotifyUi>, center: &Arc<Mutex<NotificationCenter>>) {
        settle(ui);
        let id = center
            .lock()
            .unwrap()
            .deliver(sent("Hovered", "", Urgency::Critical));
        ui.refresh();
        settle(ui);
        assert_eq!(ui.showing.get(), Some(id));
        let banner = ui.banner_box.first_child().expect("a banner");
        let controllers = banner.observe_controllers();
        let motion = (0..controllers.n_items())
            .find_map(|i| {
                controllers
                    .item(i)
                    .and_downcast::<gtk::EventControllerMotion>()
            })
            .expect("the banner follows the pointer");
        gtk::prelude::GtkWindowExt::set_focus(&ui.banner_window, gtk::Widget::NONE);
        motion.emit_by_name::<()>("enter", &[&1f64, &1f64]);
        assert_eq!(
            gtk::prelude::GtkWindowExt::focus(&ui.banner_window),
            Some(banner.clone()),
            "the hovered banner has the keyboard focus"
        );
        assert!(ui.hover_focus.get());
        // Focus the user moved inside the banner stays where it is.
        let close = button(&ui.banner_box, "close");
        close.grab_focus();
        motion.emit_by_name::<()>("enter", &[&1f64, &1f64]);
        assert_eq!(
            gtk::prelude::GtkWindowExt::focus(&ui.banner_window),
            Some(close.clone().upcast())
        );
        motion.emit_by_name::<()>("leave", &[]);
        wait_for("the keyboard goes back", || !ui.hover_focus.get());
        assert_eq!(ui.showing.get(), Some(id), "a critical banner stays");
        close.emit_clicked();
        settle(ui);
        ui.clear.emit_clicked();
    }

    /// Date-menu cards are messageList.js's collapsible messages: one body
    /// line until the header's expand button shows up to six and the
    /// actions. In a collapsed group it expands the group and the card.
    fn prove_list_cards_expand(app: &gtk::Application) {
        let center = Arc::new(Mutex::new(NotificationCenter::new()));
        let ui = NotifyUi::build(app, center.clone(), false);
        ui.set_banner_blocked(true);
        let window = gtk::Window::builder()
            .application(app)
            .default_width(380)
            .default_height(600)
            .child(&ui.pane)
            .build();
        window.present();
        let long = "A body that runs on past one line of the list. ".repeat(12);
        let first = center
            .lock()
            .unwrap()
            .deliver(sent("First", &long, Urgency::Normal));
        ui.refresh();
        let list = ui.list.clone().upcast::<gtk::Widget>();
        wait_for("the card is laid out", || {
            ui.list.is_mapped() && body_label(&list).height() > 0
        });
        let line = body_label(&list).height();
        let expand = button(&list, "expand");
        wait_for("there is more to see", || expand.opacity() > 0.0);
        assert!(!button(&list, "Open").is_mapped(), "no actions collapsed");
        expand.emit_clicked();
        wait_for("expanded, the body has six lines", || {
            let six = body_label(&list).height();
            six > line * 5 && six < line * 7
        });
        wait_for("actions expanded", || button(&list, "Open").is_mapped());
        // Another app's arrival rebuilds the list; the card stays expanded.
        let other = center
            .lock()
            .unwrap()
            .deliver(tuna_shell_host::notifications::Incoming {
                app: "Another".to_owned(),
                title: "Short".to_owned(),
                body: "Short".to_owned(),
                ..Default::default()
            });
        ui.refresh();
        wait_for("still expanded", || button(&list, "Open").is_mapped());
        let short = with_class(&list, "message-expand-button").expect("the newest card's");
        wait_for("a short card has nothing to expand", || {
            short.opacity() == 0.0
        });
        ui.remove(&[other]);
        wait_for("the card alone, still expanded", || {
            body_label(&list).height() > line && button(&list, "Open").is_mapped()
        });
        button(&list, "expand").emit_clicked();
        wait_for("collapsed again", || {
            body_label(&list).height() == line && !button(&list, "Open").is_mapped()
        });
        wait_for("and can expand again", || {
            button(&list, "expand").opacity() > 0.0
        });
        // A second one from the app: the collapsed group's top card expands
        // the group and itself, and the group grows with its cards.
        let second = center
            .lock()
            .unwrap()
            .deliver(sent("Second", &long, Urgency::Normal));
        ui.refresh();
        let group = with_class(&list, "collapsed").expect("a collapsed group");
        wait_for("the group is on screen", || group.is_mapped());
        button(&group, "expand").emit_clicked();
        assert_eq!(ui.expanded.borrow().len(), 1, "the group expanded");
        assert_eq!(*ui.cards_expanded.borrow(), HashSet::from([second]));
        let widget = ui
            .group_widgets
            .borrow()
            .values()
            .next()
            .expect("the group")
            .widget
            .clone();
        // Animated open, it follows its content's height again.
        wait_for("the group is open", || {
            widget.max_content_height() == -1
                && widget.height() > line * 6
                && widget.height() == widget.measure(gtk::Orientation::Vertical, widget.width()).1
        });
        let one = widget.height();
        let expander = ui.card_expanders.borrow()[&first].1.clone();
        expander(true, true);
        wait_for("the group grows with its second card", || {
            widget.height() >= one + line * 4
        });
        // Collapsing the group collapses its cards.
        assert!(ui.collapse_expanded());
        assert!(ui.cards_expanded.borrow().is_empty());
        ui.remove(&[second]);
        let laid_out = || {
            wait_for("a card is laid out", || {
                ui.list.is_mapped() && body_label(&list).height() > 0
            })
        };
        let left = || -> Vec<u64> {
            let center = center.lock().unwrap();
            center.history().iter().map(|n| n.id).collect()
        };
        let emptied = || wait_for("the placeholder", || ui.empty.is_mapped());
        // A pressed action reaches the sender once and the card goes, with
        // the list redrawn under it (another sender's Notify) or not.
        laid_out();
        assert_eq!(left(), [first]);
        let open = button(&list, "Open");
        open.emit_clicked();
        assert!(left().is_empty(), "gone as the message starts to leave");
        assert!(
            card_titled(&list, "First").is_some_and(|card| card.is_mapped()),
            "the message is still zooming out"
        );
        open.emit_clicked();
        emptied();
        // One card of an expanded group zooms out inside it before the
        // other is redrawn as a single card.
        let pair: Vec<u64> = ["One", "Two"]
            .map(|title| {
                let mut center = center.lock().unwrap();
                center.deliver(sent(title, "Body", Urgency::Normal))
            })
            .to_vec();
        ui.refresh();
        let key = ui.group_widgets.borrow().keys().next().unwrap().clone();
        ui.set_expanded(&key, true);
        let group = ui.group_widgets.borrow()[&key].widget.clone();
        wait_for("the older card is on screen", || {
            card_titled(&list, "One").is_some_and(|card| card.is_mapped())
        });
        let card = card_titled(&list, "One").expect("the older card");
        button(&card, "Open").emit_clicked();
        assert_eq!(left(), pair[1..]);
        assert!(group.parent().is_some(), "the group stays while it goes");
        wait_for("a single card is left", || {
            ui.group_widgets.borrow().is_empty()
                && card_titled(&list, "Two").is_some_and(|card| card.is_mapped())
        });
        ui.remove(&pair);
        emptied();
        // A refresh right after the press, with news or without.
        for news in [false, true] {
            center
                .lock()
                .unwrap()
                .deliver(sent("Pressed", "Body", Urgency::Normal));
            ui.refresh();
            laid_out();
            button(&list, "Open").emit_clicked();
            let after = news.then(|| {
                let mut center = center.lock().unwrap();
                center.deliver(sent("News", "Body", Urgency::Normal))
            });
            ui.refresh();
            assert_eq!(left(), Vec::from_iter(after));
            run_for(300);
            assert_eq!(left(), Vec::from_iter(after), "and stays gone");
            let text = labels(&list);
            assert!(!text.iter().any(|l| l == "Pressed"), "{text:?}");
            assert_eq!(text.iter().any(|l| l == "News"), news, "{text:?}");
            ui.remove(&Vec::from_iter(after));
            emptied();
        }
        // So too when the calendar closes while the last card is leaving.
        center
            .lock()
            .unwrap()
            .deliver(sent("Closing", "Body", Urgency::Normal));
        ui.refresh();
        laid_out();
        button(&list, "close").emit_clicked();
        window.set_visible(false);
        assert!(left().is_empty());
        window.present();
        emptied();
        // A resident notification's card stays, its action usable again.
        let resident = center
            .lock()
            .unwrap()
            .deliver(tuna_shell_host::notifications::Incoming {
                resident: true,
                ..sent("Resident", "Body", Urgency::Normal)
            });
        ui.refresh();
        laid_out();
        for _ in 0..2 {
            button(&list, "Open").emit_clicked();
            run_for(300);
            assert_eq!(left(), [resident]);
        }
        ui.remove(&[resident]);
        emptied();
        // The shell's own notices are spent with their banner, so their
        // cards draw no buttons to press after it.
        ui.post_with_actions(
            "Shell",
            "",
            "Own",
            "",
            &[("undo".into(), "Undo".into())],
            Urgency::Normal,
            None,
        );
        wait_for("the shell's own card", || {
            labels(&list).iter().any(|l| l == "Own")
        });
        let text = labels(&list);
        assert!(!text.iter().any(|l| l == "Undo"), "{text:?}");
        ui.clear.emit_clicked();
        window.close();
        ui.banner_window.close();
        println!("NOTIFY-LIST-EXPAND pass date-menu cards open on one body line and expand to six with their actions, alone and from a collapsed group; actual GTK under Xvfb");
    }

    /// A policy store that knows one installed app, by its desktop id.
    struct OneApp;

    impl tuna_shell_host::notification_policy::PolicyStore for OneApp {
        fn app_for(&self, desktop_entry: &str, app_name: &str) -> Option<String> {
            tuna_shell_host::notification_policy::resolve_app(desktop_entry, app_name, |id| {
                id == "org.example.Installed"
            })
        }
        fn global(&self) -> tuna_shell_host::notification_policy::GlobalPrefs {
            Default::default()
        }
        fn app(&self, _: &str) -> tuna_shell_host::notification_policy::AppPrefs {
            Default::default()
        }
        fn register(&self, _: &str) {}
    }

    /// A primary click on a message, off its buttons and links.
    fn click(message: &gtk::Widget) {
        let controllers = message.observe_controllers();
        let gesture = (0..controllers.n_items())
            .find_map(|i| controllers.item(i).and_downcast::<gtk::GestureClick>())
            .expect("the message takes clicks");
        for signal in ["pressed", "released"] {
            gesture.emit_by_name::<()>(signal, &[&1i32, &0f64, &0f64]);
        }
    }

    /// `key` pressed with the keyboard focus on `message`; whether it was
    /// handled there.
    fn press_key(message: &gtk::Widget, key: gtk::gdk::Key) -> bool {
        let controllers = message.observe_controllers();
        let keys: Vec<gtk::EventControllerKey> = (0..controllers.n_items())
            .filter_map(|i| controllers.item(i).and_downcast())
            .collect();
        keys.iter().any(|keys| {
            keys.emit_by_name::<bool>(
                "key-pressed",
                &[
                    &gtk::glib::translate::IntoGlib::into_glib(key),
                    &0u32,
                    &gtk::gdk::ModifierType::empty(),
                ],
            )
        })
    }

    /// Activating a notification, from its date-menu card or its banner,
    /// is messageTray.js's `activate()`: the default action, else the
    /// sender's app, then the notification goes unless it is resident.
    fn prove_activation(app: &gtk::Application) {
        use gtk::gdk::Key;
        use tuna_shell_host::notifications::{GtkOrigin, Incoming};
        let center = Arc::new(Mutex::new(NotificationCenter::new()));
        center.lock().unwrap().set_policy(Arc::new(OneApp));
        let ui = NotifyUi::build(app, center.clone(), false);
        ui.set_banner_blocked(true);
        let window = gtk::Window::builder()
            .application(app)
            .default_width(380)
            .default_height(600)
            .child(&ui.pane)
            .build();
        window.present();
        let list = ui.list.clone().upcast::<gtk::Widget>();
        let left = || -> Vec<u64> {
            let center = center.lock().unwrap();
            center.history().iter().map(|n| n.id).collect()
        };
        let emptied = || wait_for("the placeholder", || ui.empty.is_mapped());
        // What the shell is asked to follow up, and whether the
        // notification was still there for the bus to route by.
        let followed = Rc::new(RefCell::new(Vec::new()));
        let follow: GtkActivated = {
            let (log, center) = (followed.clone(), center.clone());
            Rc::new(move |app: &str, open: bool| {
                let kept = !center.lock().unwrap().history().is_empty();
                log.borrow_mut().push((app.to_owned(), open, kept));
            })
        };
        ui.on_gtk_activated(follow.clone());
        let action = |id: &str, label: &str| NotificationAction {
            id: id.to_owned(),
            label: label.to_owned(),
        };
        let file = |n: Incoming| {
            let title = n.title.clone();
            let id = center.lock().unwrap().deliver(n);
            ui.refresh();
            wait_for("the card is on screen", || {
                card_titled(&list, &title).is_some_and(|card| card.is_mapped())
            });
            (id, card_titled(&list, &title).unwrap())
        };
        let with_default = |title: &str| Incoming {
            app: "Activate fixture".to_owned(),
            title: title.to_owned(),
            body: "Body <a href=\"x\">".to_owned(),
            actions: vec![action("default", ""), action("open", "Open")],
            ..Default::default()
        };
        let count = |id: u64| {
            let fired = Rc::new(Cell::new(0));
            let fires = fired.clone();
            ui.on_notification_action(id, "default", Rc::new(move || fires.set(fires.get() + 1)));
            fired
        };

        // A click runs the default action once and the card goes.
        let (id, card) = file(with_default("Clicked"));
        let fired = count(id);
        click(&card);
        assert!(left().is_empty(), "the notification went with the click");
        click(&card);
        assert_eq!(fired.get(), 1, "once, though clicked again as it leaves");
        emptied();

        // The keyboard does the same, only with the focus on the card.
        for key in [Key::Return, Key::KP_Enter, Key::space] {
            let (id, card) = file(with_default("Keyed"));
            let fired = count(id);
            assert!(card.is_focusable());
            button(&card, "close").grab_focus();
            assert!(!press_key(&card, key), "Close has its own keys");
            assert_eq!((fired.get(), left()), (0, vec![id]));
            card.grab_focus();
            assert!(press_key(&card, key));
            assert_eq!((fired.get(), left()), (1, vec![]));
            emptied();
        }

        // A click on a link in the body opens only the link.
        let (id, card) = file(with_default("Linked"));
        let fired = count(id);
        let controllers = card.observe_controllers();
        let gesture = (0..controllers.n_items())
            .find_map(|i| controllers.item(i).and_downcast::<gtk::GestureClick>())
            .expect("the card takes clicks");
        gesture.emit_by_name::<()>("pressed", &[&1i32, &0f64, &0f64]);
        // No app handles this scheme, so nothing is started.
        body_label(&card).emit_by_name::<bool>("activate-link", &[&"x-tuna-no-handler:x"]);
        gesture.emit_by_name::<()>("released", &[&1i32, &0f64, &0f64]);
        assert_eq!((fired.get(), left()), (0, vec![id]));
        // Nor does its expand button activate it, or a click while locked.
        button(&card, "expand").emit_clicked();
        assert_eq!((fired.get(), left()), (0, vec![id]));
        ui.set_locked(true);
        click(&card);
        button(&card, "Open").emit_clicked();
        assert_eq!((fired.get(), left()), (0, vec![id]));
        ui.set_locked(false);
        click(&card);
        assert_eq!((fired.get(), left()), (1, vec![]));
        emptied();
        followed.borrow_mut().clear();

        // An org.gtk.Notifications one reaches its app before it goes; a
        // resident one stays, to be activated again.
        for resident in [false, true] {
            let (id, card) = file(Incoming {
                resident,
                gtk: Some(GtkOrigin {
                    app_id: "org.example.Gtk".to_owned(),
                    id: "n1".to_owned(),
                    ..Default::default()
                }),
                ..with_default("Routed")
            });
            click(&card);
            let reached = ("org.example.Gtk".to_owned(), true, true);
            assert_eq!(followed.take(), std::slice::from_ref(&reached));
            if resident {
                run_for(300);
                assert_eq!(left(), [id]);
                click(&card_titled(&list, "Routed").unwrap());
                assert_eq!(followed.take(), [reached]);
                assert_eq!(left(), [id]);
                ui.remove(&[id]);
            }
            assert!(left().is_empty());
            emptied();
        }

        // Without a default action its app opens, when the notification
        // names an installed one; the sender's display name opens nothing.
        for (entry, opened) in [("org.example.Installed", true), ("", false)] {
            let (_, card) = file(Incoming {
                app: "Installed".to_owned(),
                desktop_entry: entry.to_owned(),
                actions: Vec::new(),
                ..with_default("Plain")
            });
            click(&card);
            assert!(left().is_empty());
            let expected = opened.then(|| (entry.to_owned(), true, true));
            assert_eq!(followed.take(), Vec::from_iter(expected));
            emptied();
        }
        // The shell's own notice under an app's source opens no app.
        ui.post_for_app("org.example.Installed", "Installed", "", "Ready", "")
            .unwrap();
        wait_for("the app's notice", || {
            card_titled(&list, "Ready").is_some_and(|card| card.is_mapped())
        });
        click(&card_titled(&list, "Ready").unwrap());
        assert!(left().is_empty() && followed.borrow().is_empty());
        emptied();

        // The shell's own notice runs its handler while it has one, and
        // nothing once its banner ended.
        for ended in [false, true] {
            let id = ui
                .post_with_actions(
                    "Shell",
                    "",
                    "Own",
                    "",
                    &[("default".into(), String::new())],
                    Urgency::Normal,
                    None,
                )
                .unwrap();
            wait_for("the shell's own card", || {
                card_titled(&list, "Own").is_some_and(|card| card.is_mapped())
            });
            let fired = count(id);
            if ended {
                ui.expire(id);
                ui.refresh();
            }
            click(&card_titled(&list, "Own").unwrap());
            assert_eq!(fired.get(), u32::from(!ended));
            assert!(left().is_empty() && followed.borrow().is_empty());
            emptied();
        }

        // One that keeps them runs it after its banner timed out or was
        // closed, until it leaves the list.
        for ended in ["expired", "closed", "removed"] {
            let id = ui
                .post_with_actions(
                    "Shell",
                    "",
                    "Kept",
                    "",
                    &[("default".into(), String::new())],
                    Urgency::Normal,
                    None,
                )
                .unwrap();
            wait_for("the kept card", || {
                card_titled(&list, "Kept").is_some_and(|card| card.is_mapped())
            });
            let fired = count(id);
            ui.keep_notification_actions(id);
            match ended {
                "expired" => ui.expire(id),
                "closed" => ui.banner_ended(id),
                _ => {
                    ui.remove_notification(id);
                    assert!(!ui.dispatch_local_action(id, "default"));
                    emptied();
                    continue;
                }
            }
            ui.refresh();
            click(&card_titled(&list, "Kept").unwrap());
            assert_eq!(fired.get(), 1, "{ended}");
            assert!(left().is_empty());
            emptied();
        }

        // A notice with a button keeps it once its banner is gone, as GNOME's
        // list does. Pin and unpin's Undo, transient there, ends with it.
        for (key, kept) in [("take", true), ("undo", false)] {
            let id = ui
                .post_with_actions(
                    "Shell",
                    "",
                    "Later",
                    "",
                    &[(key.into(), "Act later".into())],
                    Urgency::Normal,
                    None,
                )
                .unwrap();
            let fired = Rc::new(Cell::new(0));
            let fires = fired.clone();
            ui.on_notification_action(id, key, Rc::new(move || fires.set(fires.get() + 1)));
            ui.expire(id);
            ui.refresh();
            wait_for("the later card", || {
                card_titled(&list, "Later").is_some_and(|card| card.is_mapped())
            });
            let card = card_titled(&list, "Later").unwrap();
            if kept {
                button(&card, "Act later").emit_clicked();
                assert!(left().is_empty(), "a used action takes the card away");
                assert!(!ui.dispatch_local_action(id, key), "once");
            } else {
                assert!(!ui.dispatch_local_action(id, key), "ended with its banner");
                ui.remove(&[id]);
            }
            assert_eq!(fired.get(), u32::from(kept), "{key}");
            emptied();
        }
        println!("NOTIFY-SHELL-ACTIONS pass a date-menu card of the shell's own notice keeps its button after the banner timed out and runs it once, and Undo ends with its banner; actual GTK under Xvfb");

        // As in the running shell: the date menu is open, which blocks the
        // banners, and a handler closes it, which unblocks them and redraws
        // the list from inside the handler. It may post a notice too.
        {
            let ui = Rc::downgrade(&ui);
            ui.upgrade()
                .unwrap()
                .on_gtk_activated(Rc::new(move |_: &str, _| {
                    if let Some(ui) = ui.upgrade() {
                        ui.set_banner_blocked(false);
                    }
                }));
        }
        for (pressed, posts) in [
            ("card", false),
            ("card", true),
            ("button", false),
            ("button", true),
        ] {
            ui.set_banner_blocked(true);
            let id = ui
                .post_with_actions(
                    "Shell",
                    "",
                    "Offer",
                    "",
                    &[
                        ("default".into(), String::new()),
                        ("remove".into(), "Remove".into()),
                    ],
                    Urgency::Normal,
                    None,
                )
                .unwrap();
            wait_for("the offer's card", || {
                card_titled(&list, "Offer").is_some_and(|card| card.is_mapped())
            });
            let posted = Rc::new(Cell::new(None));
            let (weak, after) = (Rc::downgrade(&ui), posted.clone());
            let key = if pressed == "card" {
                "default"
            } else {
                "remove"
            };
            ui.on_notification_action(
                id,
                key,
                Rc::new(move || {
                    let ui = weak.upgrade().unwrap();
                    ui.close_calendar();
                    if posts {
                        let urgency = Urgency::Normal;
                        after.set(ui.post_with_actions(
                            "Shell",
                            "",
                            "After",
                            "",
                            &[],
                            urgency,
                            None,
                        ));
                    }
                }),
            );
            ui.keep_notification_actions(id);
            let card = card_titled(&list, "Offer").unwrap();
            match pressed {
                "card" => click(&card),
                _ => button(&card, "Remove").emit_clicked(),
            }
            assert!(!ui.dispatch_local_action(id, key), "used up");
            assert_eq!(posted.get().is_some(), posts);
            assert_eq!(left(), Vec::from_iter(posted.get()), "{pressed} {posts}");
            ui.remove(&Vec::from_iter(posted.get()));
            emptied();
        }
        ui.set_banner_blocked(true);
        ui.on_gtk_activated(follow);

        // In a group, the collapsed card's click expands the group; a card
        // of the expanded group activates, alone.
        let (one, _) = file(with_default("One"));
        let two = center.lock().unwrap().deliver(with_default("Two"));
        ui.refresh();
        let group = with_class(&list, "collapsed").expect("a collapsed group");
        wait_for("the group is on screen", || group.is_mapped());
        group
            .downcast_ref::<gtk::Button>()
            .expect("the group is a button")
            .emit_clicked();
        assert_eq!(left(), [one, two], "expanding activates nothing");
        wait_for("the older card is on screen", || {
            card_titled(&list, "One").is_some_and(|card| card.is_mapped())
        });
        click(&card_titled(&list, "One").unwrap());
        assert_eq!(left(), [two]);
        ui.remove(&[two]);
        emptied();
        window.close();

        // On the banner: the default action, a button, and no default
        // action each take the notification out of the date menu too; a
        // resident one keeps its banner and its card.
        ui.set_banner_blocked(false);
        for (pressed, resident) in [
            ("body", false),
            ("Open", false),
            ("plain", false),
            ("body", true),
            ("Open", true),
            ("plain", true),
        ] {
            settle(&ui);
            let mut n = Incoming {
                resident,
                ..with_default("Banner")
            };
            if pressed == "plain" {
                n.actions.clear();
            }
            let id = center.lock().unwrap().deliver(n);
            ui.refresh();
            settle(&ui);
            assert_eq!(ui.showing.get(), Some(id));
            let presses = if resident { 2 } else { 1 };
            for _ in 0..presses {
                match pressed {
                    "Open" => button(&ui.banner_box, "Open").emit_clicked(),
                    _ => click(&with_class(ui.banner_box.upcast_ref(), "banner").unwrap()),
                }
            }
            settle(&ui);
            let stays = resident.then_some(id);
            assert_eq!(left(), Vec::from_iter(stays), "{pressed} {resident}");
            assert_eq!(ui.showing.get(), stays, "{pressed} {resident}");
            ui.clear.emit_clicked();
            settle(&ui);
        }
        ui.banner_window.close();
        println!("NOTIFY-LIST-ACTIVATE pass a click, Enter or Space on a date-menu card and an action on a banner run once and take the notification away unless it is resident; actual GTK under Xvfb");
    }

    /// The lock screen's media rows (`NotificationsBox`, messageList.js
    /// `_addPlayer`/`_removePlayer`): a player added while the box shows
    /// zooms in and settles at rest, a change of playback state updates
    /// its message in place (the same widgets, no new zoom), and a player
    /// that leaves zooms out, then takes the box with it.
    fn prove_lock_media_motion(app: &gtk::Application) {
        use crate::lock_notifications::{MediaActions, MediaEntry, NotificationsBox};
        use crate::transient::{Frame, MotionBin};
        use tuna_shell_control::MotionPolicy;
        crate::motion::set(MotionPolicy::default());
        fn bins(root: &gtk::Widget) -> Vec<MotionBin> {
            let mut found = Vec::new();
            let mut child = root.first_child();
            while let Some(widget) = child {
                match widget.clone().downcast::<MotionBin>() {
                    Ok(bin) => found.push(bin),
                    Err(widget) => found.extend(bins(&widget)),
                }
                child = widget.next_sibling();
            }
            found
        }
        let player = |bus: &str, title: &str, playing| MediaEntry {
            bus_name: bus.to_owned(),
            source: "Player".to_owned(),
            source_icon: None,
            title: title.to_owned(),
            body: "Artist".to_owned(),
            cover_url: None,
            playing,
            can_go_previous: true,
            can_go_next: true,
        };
        let act: MediaActions = Rc::new(|_, _| {});
        let lock = NotificationsBox::new();
        let scroller = lock.widget().clone();
        let window = gtk::Window::builder()
            .application(app)
            .default_width(480)
            .default_height(600)
            .child(&scroller)
            .build();
        window.present();
        wait_for("the window maps", || window.is_mapped());
        assert!(!scroller.is_visible(), "no players, no box");

        // A player added while the window shows zooms in and settles.
        let a = player("org.mpris.MediaPlayer2.a", "Song A", false);
        lock.show_media(std::slice::from_ref(&a), &act);
        assert!(scroller.is_visible());
        let root = scroller.clone().upcast::<gtk::Widget>();
        let rows = bins(&root);
        assert_eq!(rows.len(), 1, "one MotionBin row per player");
        let row_a = rows[0].clone();
        assert!(row_a.frame().scale < 1.0, "{:?}", row_a.frame());
        wait_for("the row settles", || row_a.frame() == Frame::REST);
        let message_a = row_a.first_child().expect("the message");
        let toggle = |message: &gtk::Widget| {
            let mut buttons = Vec::new();
            let mut stack = vec![message.clone()];
            while let Some(widget) = stack.pop() {
                if let Some(button) = widget.downcast_ref::<gtk::Button>() {
                    buttons.push(button.clone());
                }
                let mut child = widget.first_child();
                while let Some(widget) = child {
                    child = widget.next_sibling();
                    stack.push(widget);
                }
            }
            assert_eq!(buttons.len(), 3, "previous, play/pause, next");
            buttons.into_iter().find_map(|b| {
                let icon = b.icon_name()?;
                icon.starts_with("media-playback")
                    .then_some(icon.to_string())
            })
        };
        assert_eq!(
            toggle(&message_a).as_deref(),
            Some("media-playback-start-symbolic")
        );

        // Playback state changes update that message where it stands.
        let playing = MediaEntry {
            playing: true,
            ..a.clone()
        };
        lock.show_media(std::slice::from_ref(&playing), &act);
        let rows = bins(&root);
        assert_eq!(
            rows.as_slice(),
            std::slice::from_ref(&row_a),
            "the row is kept, not rebuilt"
        );
        assert_eq!(row_a.first_child().as_ref(), Some(&message_a));
        assert_eq!(row_a.frame(), Frame::REST, "an update does not zoom again");
        assert_eq!(
            toggle(&message_a).as_deref(),
            Some("media-playback-pause-symbolic")
        );

        // A newer player zooms in on top; the first one stays at rest.
        let b = player("org.mpris.MediaPlayer2.b", "Song B", false);
        lock.show_media(&[b.clone(), playing.clone()], &act);
        let rows = bins(&root);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1], row_a, "newest first");
        assert_eq!(row_a.frame(), Frame::REST);
        let row_b = rows[0].clone();
        assert!(row_b.frame().scale < 1.0, "{:?}", row_b.frame());
        wait_for("the newer row settles", || row_b.frame() == Frame::REST);

        // One that leaves zooms out first, and the box stays while it does.
        lock.show_media(std::slice::from_ref(&b), &act);
        assert_eq!(bins(&root).len(), 2, "a departing row is still drawn");
        assert!(scroller.is_visible());
        assert!(!row_a.can_target());
        assert_eq!(row_b.frame(), Frame::REST);
        wait_for("the row leaves", || bins(&root).len() == 1);
        assert_eq!(bins(&root).as_slice(), std::slice::from_ref(&row_b));
        assert!(scroller.is_visible());

        // The last one leaving hides the media box and the whole box.
        lock.show_media(&[], &act);
        assert!(scroller.is_visible(), "it zooms out first");
        wait_for("the box hides", || !scroller.is_visible());
        assert!(bins(&root).is_empty());
        window.close();
        println!("LOCK-MEDIA-MOTION pass actual GTK lock-screen media rows zoom in and out over MESSAGE_MS inside a mapped window, update in place on a playback change without a new zoom, keep newest-first order, and hide the box once the last one has left; Xvfb source scope only");
    }

    /// What the open date menu lists is seen, as in GNOME: a notification
    /// listed there and not used never shows its banner when the menu
    /// closes, queued or arriving under the open menu, while the banner
    /// already on screen when the menu opened returns.
    fn prove_listed_notifications_are_seen(app: &gtk::Application) {
        use tuna_shell_host::notifications::Incoming;
        let center = Arc::new(Mutex::new(NotificationCenter::new()));
        center.lock().unwrap().set_policy(Arc::new(OneApp));
        let ui = NotifyUi::build(app, center.clone(), false);
        let window = gtk::Window::builder()
            .application(app)
            .default_width(380)
            .default_height(600)
            .child(&ui.pane)
            .build();
        let list = ui.list.clone().upcast::<gtk::Widget>();
        let plain = |title: &str| Incoming {
            app: "Installed".to_owned(),
            desktop_entry: "org.example.Installed".to_owned(),
            title: title.to_owned(),
            ..Default::default()
        };
        let state = |id: u64| {
            let center = center.lock().unwrap();
            (
                center
                    .history()
                    .iter()
                    .find(|n| n.id == id)
                    .map(|n| n.acknowledged()),
                center.banners().iter().any(|n| n.id == id),
            )
        };
        let open_menu = || {
            ui.set_banner_blocked(true);
            window.present();
            wait_for("the menu is open", || ui.pane.is_mapped());
        };
        let close_menu = || {
            window.set_visible(false);
            ui.set_banner_blocked(false);
            settle(&ui);
        };
        let card = |title: &str| {
            wait_for("the card is on screen", || {
                card_titled(&list, title).is_some_and(|card| card.is_mapped())
            });
        };
        let shown = Rc::new(Cell::new(0));
        {
            let shown = shown.clone();
            ui.banner_window
                .connect_show(move |_| shown.set(shown.get() + 1));
        }

        // Arriving under the open menu, never used there: seen, no banner.
        open_menu();
        let arrived = center.lock().unwrap().deliver(plain("Arrived"));
        ui.refresh();
        card("Arrived");
        assert_eq!(state(arrived), (Some(true), false), "seen and not queued");
        close_menu();
        assert_eq!(shown.get(), 0, "no banner as the menu closes");
        assert_eq!((ui.tray.get(), ui.showing.get()), (TrayState::Hidden, None));
        ui.clear.emit_clicked();
        settle(&ui);

        // On screen when the menu opens, with another queued behind it:
        // the queued one is seen and dropped, the shown one returns.
        let on_screen = center.lock().unwrap().deliver(plain("On screen"));
        ui.refresh();
        settle(&ui);
        assert_eq!(ui.showing.get(), Some(on_screen));
        let queued = center.lock().unwrap().deliver(plain("Queued"));
        ui.refresh();
        assert_eq!(state(queued), (Some(false), true), "waits unseen");
        open_menu();
        card("Queued");
        assert_eq!(state(queued), (Some(true), false), "seen, off the queue");
        assert_eq!(state(on_screen), (Some(true), true), "the shown one waits");
        assert_eq!(ui.showing.get(), Some(on_screen));
        close_menu();
        assert_eq!(ui.showing.get(), Some(on_screen), "it returns");
        assert_eq!(ui.tray.get(), TrayState::Shown);
        assert!(ui.banner_window.is_visible(), "its banner is on screen");
        ui.remove(&[on_screen]);
        settle(&ui);
        assert_eq!(
            (ui.tray.get(), ui.showing.get()),
            (TrayState::Hidden, None),
            "the queued one never drops in"
        );
        assert!(center.lock().unwrap().banners().is_empty());
        ui.clear.emit_clicked();
        settle(&ui);

        // Queued before the menu opens, nothing on screen: the same.
        ui.set_banner_blocked(true);
        let early = center.lock().unwrap().deliver(plain("Early"));
        ui.refresh();
        assert_eq!(state(early), (Some(false), true), "waits unseen");
        shown.set(0);
        window.present();
        wait_for("the menu is open", || ui.pane.is_mapped());
        card("Early");
        assert_eq!(state(early), (Some(true), false), "seen, off the queue");
        close_menu();
        assert_eq!(shown.get(), 0, "no banner as the menu closes");
        assert_eq!((ui.tray.get(), ui.showing.get()), (TrayState::Hidden, None));
        ui.clear.emit_clicked();
        settle(&ui);

        // The banner on screen updated in place under the open menu is not
        // settled: it shows again with its new content.
        let on_screen = center.lock().unwrap().deliver(plain("Before"));
        ui.refresh();
        settle(&ui);
        assert_eq!(ui.showing.get(), Some(on_screen));
        open_menu();
        center.lock().unwrap().deliver(Incoming {
            replaces_id: Some(on_screen),
            ..plain("After")
        });
        ui.refresh();
        card("After");
        assert_eq!(state(on_screen), (Some(false), true), "unseen, queued");
        shown.set(0);
        close_menu();
        assert_eq!(ui.showing.get(), Some(on_screen));
        assert_eq!(shown.get(), 1, "the updated banner shows again");
        assert_eq!(state(on_screen).0, Some(true));
        ui.clear.emit_clicked();
        settle(&ui);

        // Built while closed by a completion that outlived the menu: the
        // next open still settles what it lists.
        let late = center.lock().unwrap().deliver(plain("Late"));
        ui.set_banner_blocked(true);
        ui.refresh();
        ui.sync_history();
        assert_eq!(state(late), (Some(false), true), "closed: nothing seen");
        shown.set(0);
        open_menu();
        card("Late");
        assert_eq!(state(late), (Some(true), false), "seen on the next open");
        close_menu();
        assert_eq!(shown.get(), 0, "no banner as the menu closes");
        ui.clear.emit_clicked();
        settle(&ui);

        // Arriving while locked under a menu left open: seen on unlock.
        open_menu();
        ui.set_locked(true);
        let locked = center.lock().unwrap().deliver(plain("Locked"));
        ui.refresh();
        card("Locked");
        assert_eq!(state(locked).0, Some(false), "the lock screen counts it");
        ui.set_locked(false);
        settle(&ui);
        assert_eq!(state(locked), (Some(true), false), "seen on unlock");
        shown.set(0);
        close_menu();
        assert_eq!(shown.get(), 0, "no banner as the menu closes");

        window.close();
        ui.banner_window.close();
        println!("NOTIFY-LIST-SEEN pass notifications listed in the open date menu are seen and leave the banner queue, a banner on screen as it opened returns; actual GTK under Xvfb");
    }

    /// Opening an app from the date menu closes the menu, which lets the
    /// waiting banners in: the notification just used is seen, so it never
    /// drops in after that (messageTray.js drops acknowledged ones from its
    /// queue). Opening a `Notify` sender's app also takes its other
    /// notifications away unless they are resident (notificationDaemon.js
    /// `source.open()`).
    fn prove_opening_an_app_settles_its_notifications(app: &gtk::Application) {
        use tuna_shell_host::notifications::{GtkOrigin, Incoming};
        let center = Arc::new(Mutex::new(NotificationCenter::new()));
        center.lock().unwrap().set_policy(Arc::new(OneApp));
        let ui = NotifyUi::build(app, center.clone(), false);
        let window = gtk::Window::builder()
            .application(app)
            .default_width(380)
            .default_height(600)
            .child(&ui.pane)
            .build();
        let list = ui.list.clone().upcast::<gtk::Widget>();
        let left = || -> Vec<u64> {
            let center = center.lock().unwrap();
            center.history().iter().map(|n| n.id).collect()
        };
        let banners = Rc::new(Cell::new(0));
        {
            let banners = banners.clone();
            ui.banner_window
                .connect_show(move |_| banners.set(banners.get() + 1));
        }
        // As main.rs does: the calendar closes, which unblocks the banners.
        let close_menu = {
            let (window, ui) = (window.downgrade(), Rc::downgrade(&ui));
            Rc::new(move || {
                if let (Some(window), Some(ui)) = (window.upgrade(), ui.upgrade()) {
                    window.set_visible(false);
                    ui.set_banner_blocked(false);
                }
            })
        };
        let opened = Rc::new(Cell::new(0));
        {
            let (close_menu, opened) = (close_menu.clone(), opened.clone());
            ui.on_gtk_activated(Rc::new(move |_: &str, _| {
                opened.set(opened.get() + 1);
                close_menu();
            }));
        }
        let open_menu = || {
            ui.set_banner_blocked(true);
            window.present();
            wait_for("the menu is open", || ui.pane.is_mapped());
        };
        let plain = |title: &str| Incoming {
            app: "Installed".to_owned(),
            desktop_entry: "org.example.Installed".to_owned(),
            title: title.to_owned(),
            ..Default::default()
        };
        let default = || NotificationAction {
            id: "default".to_owned(),
            label: String::new(),
        };
        let gtk = || {
            Some(GtkOrigin {
                app_id: "org.example.Installed".to_owned(),
                id: "n1".to_owned(),
                ..Default::default()
            })
        };
        let card = |title: &str| {
            wait_for("the card is on screen", || {
                card_titled(&list, title).is_some_and(|card| card.is_mapped())
            });
            card_titled(&list, title).unwrap()
        };

        // Whatever closes the menu on a card, its own banner stays away.
        for (case, resident, sent, link) in [
            ("no default action", false, plain("Used"), false),
            ("no default action, resident", true, plain("Used"), false),
            (
                "org.gtk.Notifications",
                false,
                Incoming {
                    actions: vec![default()],
                    gtk: gtk(),
                    ..plain("Used")
                },
                false,
            ),
            (
                "org.gtk.Notifications, resident",
                true,
                Incoming {
                    actions: vec![default()],
                    gtk: gtk(),
                    ..plain("Used")
                },
                false,
            ),
            (
                "Notify default action, resident",
                true,
                Incoming {
                    actions: vec![default()],
                    ..plain("Used")
                },
                false,
            ),
            (
                "body link",
                true,
                Incoming {
                    body: "<a href=\"https://a.example\">link</a>".to_owned(),
                    markup: true,
                    ..plain("Used")
                },
                true,
            ),
        ] {
            open_menu();
            banners.set(0);
            let id = center
                .lock()
                .unwrap()
                .deliver(Incoming { resident, ..sent });
            ui.refresh();
            let card = card("Used");
            if link {
                // No app handles this scheme, so nothing is started.
                body_label(&card).emit_by_name::<bool>("activate-link", &[&"x-tuna-no-handler:x"]);
            } else {
                click(&card);
            }
            // A Notify default action leaves the menu to the user.
            close_menu();
            assert_eq!(banners.get(), 0, "no banner after: {case}");
            assert_eq!(ui.tray.get(), TrayState::Hidden, "{case}");
            assert_eq!(left(), Vec::from_iter(resident.then_some(id)), "{case}");
            ui.remove(&[id]);
        }

        // One updated while its banner waits under the menu comes back
        // with the menu's end, but is not shown anew.
        let id = center.lock().unwrap().deliver(Incoming {
            resident: true,
            ..plain("Used")
        });
        ui.refresh();
        settle(&ui);
        assert_eq!(ui.showing.get(), Some(id));
        open_menu();
        center.lock().unwrap().deliver(Incoming {
            resident: true,
            replaces_id: Some(id),
            ..plain("Used")
        });
        ui.refresh();
        click(&card("Used"));
        assert_eq!(ui.showing.get(), Some(id));
        assert_eq!(ui.tray.get(), TrayState::Shown, "it does not drop in again");
        ui.remove(&[id]);
        settle(&ui);

        // The app's other notifications go with it, from a card and from a
        // banner; its resident ones, those it sent through
        // org.gtk.Notifications and other apps' stay. They are quiet, so
        // no banner of theirs is due.
        let quiet = |n: Incoming| Incoming {
            urgency: Urgency::Low,
            ..n
        };
        for (from_card, resident) in [(true, false), (true, true), (false, false), (false, true)] {
            if from_card {
                open_menu();
            }
            banners.set(0);
            opened.set(0);
            let (used, kept) = {
                let mut center = center.lock().unwrap();
                let used = center.deliver(Incoming {
                    resident,
                    ..plain("Used")
                });
                center.deliver(plain("Second"));
                center.deliver(plain("Third"));
                let kept = [
                    center.deliver(quiet(Incoming {
                        resident: true,
                        ..plain("Resident")
                    })),
                    center.deliver(quiet(Incoming {
                        gtk: gtk(),
                        ..plain("Gtk")
                    })),
                    center.deliver(quiet(Incoming {
                        desktop_entry: String::new(),
                        ..plain("Other")
                    })),
                ];
                (used, kept)
            };
            ui.refresh();
            if from_card {
                let group = with_class(&list, "collapsed").expect("a collapsed group");
                wait_for("the group is on screen", || group.is_mapped());
                group
                    .downcast_ref::<gtk::Button>()
                    .expect("the group is a button")
                    .emit_clicked();
                click(&card("Used"));
            } else {
                settle(&ui);
                assert_eq!(ui.showing.get(), Some(used));
                click(&with_class(ui.banner_box.upcast_ref(), "banner").unwrap());
            }
            let what = format!("from a card: {from_card}, resident: {resident}");
            assert_eq!(opened.get(), 1, "{what}");
            let stays: Vec<u64> = resident.then_some(used).into_iter().chain(kept).collect();
            assert_eq!(left(), stays, "{what}");
            settle(&ui);
            assert_eq!(banners.get(), i32::from(!from_card), "{what}");
            ui.clear.emit_clicked();
            settle(&ui);
        }

        // Without a default action and without an installed app, activating
        // clears other non-resident Notify notifications from the same
        // sender_pid and app name (and stops them from bannering), while
        // keeping resident ones, other sender_pids, other app names,
        // installed apps, and sender_pid: None.
        let unapped = |title: &str, sender_pid: Option<u32>| Incoming {
            app: "Unapped".to_owned(),
            title: title.to_owned(),
            sender_pid,
            ..Default::default()
        };
        for (from_card, resident) in [(true, false), (true, true), (false, false), (false, true)] {
            if from_card {
                open_menu();
            }
            banners.set(0);
            opened.set(0);
            let (used, kept) = {
                let mut center = center.lock().unwrap();
                let used = center.deliver(Incoming {
                    resident,
                    ..unapped("Used", Some(111))
                });
                // Normal urgency so it queues a banner that must not show.
                center.deliver(unapped("Same pid", Some(111)));
                let kept = [
                    center.deliver(quiet(Incoming {
                        resident: true,
                        ..unapped("Resident same pid", Some(111))
                    })),
                    center.deliver(quiet(unapped("Other pid", Some(222)))),
                    center.deliver(quiet(Incoming {
                        app: "Other unapped".to_owned(),
                        ..unapped("Different app same pid", Some(111))
                    })),
                    center.deliver(quiet(Incoming {
                        sender_pid: Some(111),
                        ..plain("Installed app")
                    })),
                    center.deliver(quiet(unapped("No pid", None))),
                ];
                (used, kept)
            };
            ui.refresh();
            if from_card {
                if let Some(group) = with_class(&list, "collapsed") {
                    wait_for("the group is on screen", || group.is_mapped());
                    group
                        .downcast_ref::<gtk::Button>()
                        .expect("the group is a button")
                        .emit_clicked();
                }
                click(&card("Used"));
                close_menu();
            } else {
                settle(&ui);
                assert_eq!(ui.showing.get(), Some(used));
                click(&with_class(ui.banner_box.upcast_ref(), "banner").unwrap());
            }
            let what = format!("un-apped from card: {from_card}, resident: {resident}");
            assert_eq!(opened.get(), 0, "{what}");
            let stays: Vec<u64> = resident.then_some(used).into_iter().chain(kept).collect();
            assert_eq!(left(), stays, "{what}");
            settle(&ui);
            assert_eq!(banners.get(), i32::from(!from_card), "{what}");
            ui.clear.emit_clicked();
            settle(&ui);
        }

        // Restored un-apped notifications (sender_pid: None) still settle
        // their own banner without taking other notifications away.
        for (from_card, resident) in [(true, false), (true, true), (false, false), (false, true)] {
            if from_card {
                open_menu();
            }
            banners.set(0);
            let (used, kept) = {
                let mut center = center.lock().unwrap();
                let used = center.deliver(Incoming {
                    resident,
                    ..unapped("Restored", None)
                });
                let kept = [
                    center.deliver(quiet(unapped("Other none", None))),
                    center.deliver(quiet(Incoming {
                        app: "Other unapped".to_owned(),
                        ..unapped("Different app none", None)
                    })),
                    center.deliver(quiet(unapped("Other pid", Some(333)))),
                ];
                (used, kept)
            };
            ui.refresh();
            if from_card {
                if let Some(group) = with_class(&list, "collapsed") {
                    wait_for("the group is on screen", || group.is_mapped());
                    group
                        .downcast_ref::<gtk::Button>()
                        .expect("the group is a button")
                        .emit_clicked();
                }
                click(&card("Restored"));
                close_menu();
            } else {
                settle(&ui);
                assert_eq!(ui.showing.get(), Some(used));
                click(&with_class(ui.banner_box.upcast_ref(), "banner").unwrap());
            }
            let what = format!("restored un-apped from card: {from_card}, resident: {resident}");
            let stays: Vec<u64> = resident.then_some(used).into_iter().chain(kept).collect();
            assert_eq!(left(), stays, "{what}");
            settle(&ui);
            assert_eq!(banners.get(), i32::from(!from_card), "{what}");
            ui.clear.emit_clicked();
            settle(&ui);
        }
        window.close();
        ui.banner_window.close();
        println!("NOTIFY-OPEN-APP pass opening an app takes its other non-resident notifications away, and a card used in the date menu never banners as the menu closes; actual GTK under Xvfb");
    }

    #[test]
    #[ignore = "requires an owned Xvfb/private D-Bus session and explicit admission"]
    fn actual_gtk_captured_actions_obey_resident_lifecycle() {
        assert_eq!(std::env::var("TUNA_REQUIRE_NOTIFY_UI").as_deref(), Ok("1"));
        assert!(std::env::var("DBUS_SESSION_BUS_ADDRESS").is_ok());
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
        assert!(std::env::var_os("WAYLAND_SOCKET").is_none());
        gtk::init().expect("real GTK display required");
        let app = gtk::Application::builder()
            .application_id("org.tuna.NotifyCallbackProof")
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        super::gtk_list_layout_tests::prove_many_notifications_stack_without_overlap(&app);
        super::gtk_list_layout_tests::prove_conversation_groups_show_their_count(&app);
        let center = Arc::new(Mutex::new(NotificationCenter::new()));
        let ui = NotifyUi::build(&app, center.clone(), false);
        // Clear is named by its label property, which the relation to its
        // own text would override (A11Y-GOLDEN reads the name itself).
        assert!(gtk::test_accessible_has_property(
            &ui.clear,
            gtk::AccessibleProperty::Label
        ));
        assert!(!gtk::test_accessible_has_relation(
            &ui.clear,
            gtk::AccessibleRelation::LabelledBy
        ));
        // Real clicked callbacks, retained even after their widgets leave the UI.
        let (id, take, delay, fired) = post(&ui);
        // Tab from the focused banner skips the expand arrow, as St's
        // focus chain does, and lands on Close.
        assert!(!button(&ui.banner_box, "expand").is_focusable());
        assert!(button(&ui.banner_box, "close").is_focusable());
        take.emit_clicked();
        take.emit_clicked();
        delay.emit_clicked();
        assert_eq!(
            fired.get(),
            1,
            "Take wins exactly once, stale sibling stays inert"
        );
        assert!(!ui.is_live(id), "acted on");
        assert!(
            center.lock().unwrap().history().is_empty(),
            "a notification acted on from its banner is destroyed"
        );
        ui.clear.emit_clicked();
        assert!(center.lock().unwrap().history().is_empty());
        assert!(ui.bus.borrow().invoke_action(id as u32, "delay").is_err());

        for terminal in [
            "user-close",
            "remove",
            "replacement",
            "timeout",
            "history-close",
            "center-remove",
            "clear",
        ] {
            let (id, take, delay, fired) = post(&ui);
            ui.refresh(); // Unchanged visible state must preserve admitted actions.
            assert_eq!(ui.local_actions.borrow().handlers.len(), 2);
            assert!(ui.local_actions.borrow().live.contains(&id));
            match terminal {
                "user-close" => button(&ui.banner_box, "close").emit_clicked(),
                "remove" => ui.remove_notification(id),
                "replacement" => {
                    // Production wellbeing updates its resident in place
                    // through these public APIs: old callbacks retire.
                    ui.drop_notification_actions(id);
                    let same = ui.post_with_actions(
                        "Owned callback fixture",
                        "",
                        "Break 2",
                        "",
                        &[],
                        Urgency::High,
                        Some(id),
                    );
                    assert_eq!(same, Some(id));
                }
                "timeout" => {
                    *ui.timer.borrow_mut() = Some(BannerTimer {
                        shown: Instant::now() - Duration::from_secs(10),
                        deadline: Some(Instant::now() - Duration::from_secs(1)),
                    });
                    ui.update(); // Real expiry and retirement path, no sleep/retry.
                    assert!(!center.lock().unwrap().banners().iter().any(|n| n.id == id));
                }
                "history-close" => {
                    // This window never maps the list: build it as opening
                    // the calendar would.
                    ui.sync_history();
                    button(&ui.list, "close").emit_clicked()
                }
                "center-remove" => {
                    center.lock().unwrap().remove(id);
                    ui.refresh();
                }
                "clear" => ui.clear.emit_clicked(),
                _ => unreachable!(),
            }
            // Timed out or updated it is still the user's to see; closed,
            // or gone from the list, it is not.
            assert_eq!(
                ui.is_live(id),
                matches!(terminal, "timeout" | "replacement"),
                "live after {terminal}"
            );
            // A banner that ended leaves the listed card its buttons.
            let kept = matches!(terminal, "user-close" | "timeout");
            assert_eq!(
                ui.local_actions.borrow().handlers.len(),
                if kept { 2 } else { 0 },
                "callbacks after {terminal}"
            );
            assert_eq!(
                ui.local_actions.borrow().live.contains(&id),
                kept,
                "admission after {terminal}"
            );
            assert_eq!(
                Rc::strong_count(&fired),
                if kept { 3 } else { 1 },
                "callback captures after {terminal}"
            );
            // A banner only closed, timed out or updated stays listed.
            let gone = matches!(
                terminal,
                "clear" | "history-close" | "center-remove" | "remove"
            );
            let listed = center.lock().unwrap().history().iter().any(|n| n.id == id);
            assert_eq!(listed, !gone, "history after {terminal}");
            take.emit_clicked();
            delay.emit_clicked();
            assert_eq!(
                fired.get(),
                u32::from(kept),
                "captured old callbacks after {terminal}"
            );
            assert!(ui.bus.borrow().invoke_action(id as u32, "take").is_err());
            ui.clear.emit_clicked();
            let (_, new_take, _, new_fired) = post(&ui);
            new_take.emit_clicked();
            assert_eq!(
                new_fired.get(),
                1,
                "fresh resident remains actionable after {terminal}"
            );
            ui.clear.emit_clicked();
        }
        // External notices have no local handler. Dismiss keeps the history
        // entry and its actions, a captured button's too; the first one used
        // takes the notification away.
        settle(&ui);
        let id = ui
            .post_with_actions(
                "External fixture",
                "",
                "External",
                "",
                &[
                    ("take".into(), "Take".into()),
                    ("delay".into(), "Delay".into()),
                ],
                Urgency::Normal,
                None,
            )
            .unwrap();
        let take = button(&ui.banner_box, "Take");
        let delay = button(&ui.banner_box, "Delay");
        button(&ui.banner_box, "close").emit_clicked();
        assert_eq!(center.lock().unwrap().history().len(), 1);
        take.emit_clicked();
        assert!(center.lock().unwrap().history().is_empty());
        delay.emit_clicked();
        assert!(ui.bus.borrow().invoke_action(id as u32, "take").is_err());
        assert!(ui.bus.borrow().invoke_action(id as u32, "delay").is_err());
        ui.clear.emit_clicked();
        // Activating a shell-own notice by its body (GNOME's `activated`:
        // the removable-media notice opens the file manager) runs its
        // "default" handler once; its buttons are spent with it.
        settle(&ui);
        let id = ui
            .post_with_actions(
                "Owned default fixture",
                "",
                "“STICK” connected",
                "",
                &[
                    ("open-0".into(), "Open with Files".into()),
                    ("default".into(), String::new()),
                ],
                Urgency::Normal,
                None,
            )
            .unwrap();
        settle(&ui);
        let opened = Rc::new(Cell::new(0));
        for key in ["open-0", "default"] {
            let count = opened.clone();
            ui.on_notification_action(id, key, Rc::new(move || count.set(count.get() + 1)));
        }
        let open_with = button(&ui.banner_box, "Open with Files");
        let body = banner_body(&ui.banner_box);
        body.emit_by_name::<()>("released", &[&1i32, &0f64, &0f64]);
        body.emit_by_name::<()>("released", &[&1i32, &0f64, &0f64]);
        open_with.emit_clicked();
        assert_eq!(opened.get(), 1, "the body activates exactly once");
        assert!(ui.local_actions.borrow().handlers.is_empty());
        assert!(ui.local_actions.borrow().live.is_empty());
        ui.clear.emit_clicked();
        // A sender's body-markup is drawn on the banner and the list card,
        // what is not markup as text, and a click on its link opens the
        // link without activating the banner.
        settle(&ui);
        let marked = center
            .lock()
            .unwrap()
            .deliver(tuna_shell_host::notifications::Incoming {
                app: "Markup fixture".to_owned(),
                title: "Markup".to_owned(),
                body: "<b>Ada</b> <blink> <a href=\"https://a.example\">link</a>".to_owned(),
                markup: true,
                ..Default::default()
            });
        ui.refresh();
        settle(&ui);
        assert_eq!(ui.showing.get(), Some(marked));
        ui.sync_history();
        for root in [
            ui.banner_box.upcast_ref::<gtk::Widget>(),
            ui.list.upcast_ref(),
        ] {
            let body = body_label(root);
            assert_eq!(body.text(), "Ada <blink> link");
            assert!(body.label().starts_with("<b>Ada</b> &lt;blink&gt; <a "));
        }
        // No app handles this scheme, so nothing is started.
        body_label(&ui.banner_box).emit_by_name::<bool>("activate-link", &[&"x-tuna-no-handler:x"]);
        let click = banner_body(&ui.banner_box);
        click.emit_by_name::<()>("released", &[&1i32, &0f64, &0f64]);
        assert_eq!(ui.showing.get(), Some(marked), "the banner stays");
        click.emit_by_name::<()>("pressed", &[&1i32, &0f64, &0f64]);
        click.emit_by_name::<()>("released", &[&1i32, &0f64, &0f64]);
        settle(&ui);
        assert_eq!(ui.showing.get(), None, "the next click activates it");
        ui.clear.emit_clicked();
        // A resident notice updated in place (GNOME's screen-time warning
        // turning into "Limit Reached") shows again on the banner already
        // up with its new text, never queued behind a later arrival.
        settle(&ui);
        let warning = ui
            .post_replacing(
                "Wellbeing",
                "",
                "Screen Time Limit in 10 Minutes",
                "",
                Urgency::High,
                None,
            )
            .unwrap();
        settle(&ui);
        assert_eq!(ui.showing.get(), Some(warning));
        let later = ui
            .post_replacing("Later", "", "Later", "", Urgency::Normal, None)
            .unwrap();
        settle(&ui);
        assert_eq!(ui.showing.get(), Some(warning), "the later one waits");
        // The list as the open calendar would draw it, before the update.
        ui.sync_history();
        assert!(labels(&ui.list).iter().any(|l| l.contains("10 Minutes")));
        let reached = ui.post_replacing(
            "Wellbeing",
            "",
            "Screen Time Limit Reached",
            "",
            Urgency::High,
            Some(warning),
        );
        assert_eq!(reached, Some(warning), "updated in place");
        settle(&ui);
        assert_eq!(ui.showing.get(), Some(warning), "shown again, not queued");
        let text = labels(&ui.banner_box);
        assert!(
            text.iter().any(|l| l == "Screen Time Limit Reached"),
            "{text:?}"
        );
        assert!(!text.iter().any(|l| l.contains("10 Minutes")), "{text:?}");
        // The list entry takes the new text too (same id, new content).
        ui.sync_history();
        let listed = labels(&ui.list);
        assert!(
            listed.iter().any(|l| l == "Screen Time Limit Reached"),
            "{listed:?}"
        );
        assert!(
            !listed.iter().any(|l| l.contains("10 Minutes")),
            "{listed:?}"
        );
        {
            let center = center.lock().unwrap();
            assert_eq!(center.history().len(), 2);
            assert!(center
                .history()
                .iter()
                .any(|n| n.id == warning && n.acknowledged()));
            assert!(center.banners().iter().any(|n| n.id == later));
        }
        ui.clear.emit_clicked();
        prove_inline_reply(&ui, &center);
        prove_hover_takes_the_keyboard(&ui, &center);
        ui.banner_window.close();
        prove_list_cards_expand(&app);
        prove_activation(&app);
        prove_opening_an_app_settles_its_notifications(&app);
        prove_listed_notifications_are_seen(&app);
        prove_lock_media_motion(&app);
        println!("G-NOTIFY-LOCAL-LIFECYCLE pass actual GTK clicked handlers and in-memory NotificationCenter; Xvfb source scope only");
    }
}
