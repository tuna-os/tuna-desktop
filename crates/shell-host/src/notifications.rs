//! Notification center: local store behind the freedesktop seam
//! (002 notifications).
//!
//! The 004 daemon will serve `org.freedesktop.Notifications` on top of
//! this store unchanged: [`NotificationCenter::notify`] takes the
//! freedesktop shape (app name, summary, body, action list, urgency,
//! replace id) and applies queue/history/DND rules here. Banners never
//! take focus — the center owns no selection and touches none — and
//! action invocations are single-use with typed errors, replay-guarded
//! like activation tokens.
//!
//! Privacy: [`Notification`] `Debug` is redacted (ids and counts
//! only). Logs must never carry app names, titles, bodies, or action
//! labels.
//!
//! Persistence: the queue survives restarts through a versioned JSON
//! file under the XDG state dir ([`NotificationCenter::load`] /
//! [`NotificationCenter::save`]). Writes are atomic (temp file plus
//! rename) and fire on every mutation once the center knows its path,
//! so the unread list on disk always matches memory. Missing, corrupt,
//! or version-skewed files load as empty — fail-closed, never a
//! startup error.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::body_markup;
use crate::notification_policy::{self, LockSource, PolicyStore, SourcePolicy};

/// GNOME's `MAX_NOTIFICATIONS_IN_QUEUE`: how many banners may wait,
/// the one on screen included, before a new arrival goes to history
/// only. Critical ones always queue.
pub const MAX_BANNERS: usize = 3;
/// How many notifications history retains (oldest drop first).
pub const MAX_HISTORY: usize = 50;
/// Longest display text kept (app name, summary, action label), in
/// bytes. Longer text is cut at a character boundary.
pub const MAX_TEXT_BYTES: usize = 1024;
/// Longest body kept, in bytes, cut the same way.
pub const MAX_BODY_BYTES: usize = 16 * 1024;
/// Longest identifier or path kept (icon, desktop entry, action key,
/// sound). A longer one is dropped whole: cut short it would name
/// something else.
pub const MAX_NAME_BYTES: usize = 4096;
/// Most actions kept per notification.
pub const MAX_ACTIONS: usize = 8;
/// Shell state dir name under `$XDG_STATE_HOME`.
pub const STATE_DIR_NAME: &str = "tuna-shell";
/// Versioned notification queue file name.
pub const QUEUE_FILE: &str = "notifications.json";
/// Queue file schema version (a mismatch loads as empty).
const QUEUE_VERSION: u64 = 1;

/// Notification urgency: the freedesktop levels plus GNOME's shell-only
/// `MessageTray.Urgency.HIGH`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Urgency {
    /// Background information.
    Low,
    /// Normal notification (the default).
    #[default]
    Normal,
    /// GNOME's `Urgency.HIGH`, used by shell sources (screen-time limits,
    /// break reminders): it queues ahead of normal banners but, unlike
    /// critical, is still held back by Do Not Disturb, the per-app banner
    /// switch and the full banner queue, and it expires like any banner.
    /// D-Bus clients cannot ask for it (freedesktop has no such level).
    High,
    /// Breaks through Do Not Disturb onto the banner queue.
    Critical,
}

impl Urgency {
    /// Stable queue-file spelling.
    fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }

    /// Parse a queue-file spelling; unknown reads as normal.
    fn from_str(text: &str) -> Self {
        match text {
            "low" => Self::Low,
            "high" => Self::High,
            "critical" => Self::Critical,
            _ => Self::Normal,
        }
    }
}

/// One invokable notification action (freedesktop `actions` pairs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationAction {
    /// Action key (`"default"` activates the notification itself).
    pub id: String,
    /// Human-readable label (rendered by the banner surface later).
    pub label: String,
}

/// Where a notification filed through `org.gtk.Notifications` came
/// from (notificationDaemon.js `GtkNotificationDaemonNotification`):
/// the app and the app's own notification id, and what its default
/// action and buttons do. GNOME keeps the serialized notification
/// (`serialize()`, saved with the shell's persistent state); Tuna keeps
/// this, which is what activation needs, in its queue file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GtkOrigin {
    /// The sending app's id (`<app_id>.desktop` names it).
    pub app_id: String,
    /// The app's id for the notification (`AddNotification`'s `id`).
    pub id: String,
    /// `default-action`, when the notification names one.
    pub default_action: Option<String>,
    /// `default-action-target`, D-Bus encoded as a variant.
    pub default_target: Option<Vec<u8>>,
    /// The buttons' actions, in order: button `n` is action key
    /// [`gtk_button_key`]`(n)`.
    pub buttons: Vec<GtkButton>,
}

/// One `buttons` entry's action (its label is the action's label).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GtkButton {
    /// The detailed action name (`app.reply`).
    pub action: String,
    /// Its `target`, D-Bus encoded as a variant.
    pub target: Option<Vec<u8>>,
    /// Its `purpose` asks for a typed reply
    /// ([`crate::gtk_notifications::REPLY_PURPOSE`]).
    pub reply: bool,
}

impl GtkOrigin {
    /// The conversation the app's own id names, if any
    /// ([`gtk_thread_prefix`]).
    pub fn thread_prefix(&self) -> Option<&str> {
        gtk_thread_prefix(&self.id)
    }

    /// Whether the action `key` is a button that takes a typed reply.
    pub fn takes_reply(&self, key: &str) -> bool {
        self.button(key).is_some_and(|button| button.reply)
    }

    /// The button whose action key is `key`.
    pub(crate) fn button(&self, key: &str) -> Option<&GtkButton> {
        let index = (0..self.buttons.len()).find(|n| gtk_button_key(*n) == key)?;
        self.buttons.get(index)
    }
}

/// The conversation an `org.gtk.Notifications` id names: everything
/// before its last `:` or `/`, when something follows that separator
/// and the prefix is more than separators (`room-7:42` is in `room-7`).
fn gtk_thread_prefix(id: &str) -> Option<&str> {
    const SEPARATORS: [char; 2] = [':', '/'];
    let (prefix, rest) = id.rsplit_once(SEPARATORS)?;
    let named = prefix.contains(|c| !SEPARATORS.contains(&c));
    (named && !rest.is_empty()).then_some(prefix)
}

/// The conversation a `Notify` sender files a notification under. Two
/// notifications of one source share it when both fields match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    /// The `category` hint; empty when absent.
    pub category: String,
    /// The `x-tuna-thread` hint, never empty.
    pub id: String,
}

impl Thread {
    /// The conversation these hints name. `None` without an id, and when
    /// either is longer than [`MAX_NAME_BYTES`]: cut short, it could name
    /// another conversation.
    pub fn new(category: String, id: String) -> Option<Self> {
        let fits = category.len() <= MAX_NAME_BYTES && id.len() <= MAX_NAME_BYTES;
        (fits && !id.is_empty()).then_some(Self { category, id })
    }
}

/// The action key of a GTK notification's button `n`.
pub fn gtk_button_key(n: usize) -> String {
    format!("button-{n}")
}

/// One stored notification. `Debug` is redacted: ids and counts only.
#[derive(Clone, PartialEq, Eq)]
pub struct Notification {
    /// Store-assigned id (also the daemon's outward id).
    pub id: u64,
    /// Sending application name.
    app: String,
    /// Summary line.
    title: String,
    /// Body as sent, cut to [`MAX_BODY_BYTES`].
    body: String,
    /// The body is freedesktop `body-markup`. Only a `Notify` call sets
    /// it: notices the shell files itself (which quote window titles) and
    /// `org.gtk.Notifications` bodies are plain text. A first-party sender
    /// that goes through `Notify` escapes its text.
    markup: bool,
    /// Source icon: the sender's `app_icon` (icon name, path or file
    /// URI), shown when no desktop entry names the app (GNOME's
    /// notificationDaemon.js). Empty for none.
    icon: String,
    /// The `desktop-entry` hint, without `.desktop`; empty for none.
    desktop_entry: String,
    /// The installed app whose policy governs it (desktop id without
    /// `.desktop`); empty for the generic policy.
    app_id: String,
    /// Seen by the user: shown as a banner or in the open message list
    /// (GNOME's `acknowledged`). The lock screen counts the rest.
    acknowledged: bool,
    /// When it arrived (or was last replaced), in Unix seconds, for
    /// GNOME's "Just now" / "5 minutes ago" label.
    received: u64,
    /// Invokable actions.
    actions: Vec<NotificationAction>,
    /// Urgency.
    pub urgency: Urgency,
    /// Expanded in the banner (body shown).
    pub expanded: bool,
    /// Action keys already invoked (replay guard).
    consumed: HashSet<String>,
    /// The sound its banner plays (`sound-name`, `sound-file`). Not
    /// kept across restarts: GNOME's notifications do not outlive the
    /// shell, so a restored banner comes back silent.
    sound: Sound,
    /// Sent with `x-gnome-privacy-scope` `system` (GNOME's
    /// `PrivacyScope.SYSTEM`): a source of only these shows its details
    /// on the lock screen.
    system_scope: bool,
    /// Filed by the shell itself, not over the bus: its action keys run
    /// the shell's own callbacks. Kept across restarts, where those
    /// callbacks are not: its card then still offers no button.
    shell_owned: bool,
    /// The notification's own icon (GNOME's `Notification.gicon`, drawn
    /// as the message's icon beside its text): an icon name, path or
    /// file URI; empty for none. An `org.gtk.Notifications` `icon` or a
    /// freedesktop image hint sets it.
    image: String,
    /// Filed through `org.gtk.Notifications`: its actions activate the
    /// app, not `ActionInvoked` on the freedesktop interface.
    gtk: Option<GtkOrigin>,
    /// The conversation its `Notify` hints name.
    thread: Option<Thread>,
    /// Sent with the `resident` hint (GNOME's `Notification.resident`): its
    /// actions can be used again and leave it where it is, for the sender
    /// to update in place.
    resident: bool,
    /// Sent with the `transient` hint, or marked by the shell: it goes with
    /// its banner instead of staying in the list, as GNOME's does.
    transient: bool,
    /// Unix process ID of the `Notify` D-Bus sender (runtime-only).
    sender_pid: Option<u32>,
}

impl Notification {
    /// Summary line (the banner paints this).
    pub fn summary(&self) -> &str {
        &self.title
    }

    /// Body as sent, markup included. Views draw
    /// [`body_pango`](Self::body_pango) or [`body_text`](Self::body_text).
    pub fn body(&self) -> &str {
        &self.body
    }

    /// The body as Pango markup, always valid (see [`body_markup`]).
    pub fn body_pango(&self) -> String {
        if self.markup {
            body_markup::to_pango(&self.body)
        } else {
            body_markup::escape(&self.body)
        }
    }

    /// The body as plain text (empty means no body line).
    pub fn body_text(&self) -> String {
        if self.markup {
            body_markup::to_text(&self.body)
        } else {
            self.body.clone()
        }
    }

    /// Sending application name.
    pub fn app(&self) -> &str {
        &self.app
    }

    /// Source icon from `Notify` (empty when none was given).
    pub fn icon(&self) -> &str {
        &self.icon
    }

    /// The `desktop-entry` hint (empty when absent).
    pub fn desktop_entry(&self) -> &str {
        &self.desktop_entry
    }

    /// The installed app whose notification policy applies (empty for
    /// the generic policy).
    pub fn app_id(&self) -> &str {
        &self.app_id
    }

    /// The source it belongs to: its app, else its desktop-entry hint,
    /// else the sender's name.
    pub fn source_key(&self) -> &str {
        [&self.app_id, &self.desktop_entry, &self.app]
            .into_iter()
            .find(|k| !k.is_empty())
            .map_or("", |k| k.as_str())
    }

    /// Whether the user has seen it.
    pub fn acknowledged(&self) -> bool {
        self.acknowledged
    }

    /// Arrival time in Unix seconds.
    pub fn received(&self) -> u64 {
        self.received
    }

    /// Every action with its label, in sender order.
    pub fn actions(&self) -> &[NotificationAction] {
        &self.actions
    }

    /// Whether the shell filed it itself, so its action keys run the
    /// shell's own callbacks.
    pub fn shell_owned(&self) -> bool {
        self.shell_owned
    }

    /// Whether an action leaves the notification in place.
    pub fn resident(&self) -> bool {
        self.resident
    }

    /// Action keys still available (never the consumed ones).
    pub fn pending_actions(&self) -> Vec<&str> {
        self.actions
            .iter()
            .map(|action| action.id.as_str())
            .filter(|id| !self.consumed.contains(*id))
            .collect()
    }

    /// The sound its banner plays (empty for none).
    pub fn sound(&self) -> &Sound {
        &self.sound
    }

    /// Whether it is system-scoped (`x-gnome-privacy-scope` `system`).
    pub fn system_scope(&self) -> bool {
        self.system_scope
    }

    /// The notification's own icon (empty for none).
    pub fn image(&self) -> &str {
        &self.image
    }

    /// Where an `org.gtk.Notifications` notification came from.
    pub fn gtk(&self) -> Option<&GtkOrigin> {
        self.gtk.as_ref()
    }

    /// The conversation its `Notify` hints name. An
    /// `org.gtk.Notifications` one is in [`GtkOrigin::thread_prefix`].
    pub fn thread(&self) -> Option<&Thread> {
        self.thread.as_ref()
    }

    /// Unix process ID of the `Notify` D-Bus sender, when known in this
    /// session (never persisted across restarts).
    pub fn sender_pid(&self) -> Option<u32> {
        self.sender_pid
    }
}

impl std::fmt::Debug for Notification {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Notification")
            .field("id", &self.id)
            .field("urgency", &self.urgency)
            .field("actions", &self.actions.len())
            .field("expanded", &self.expanded)
            .finish()
    }
}

/// Typed notification-center failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationError {
    /// No notification with this id.
    UnknownNotification,
    /// This notification has no such action key.
    UnknownAction,
    /// This action key was already invoked (replay).
    ActionReplayed,
}

impl std::fmt::Display for NotificationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownNotification => write!(f, "unknown notification"),
            Self::UnknownAction => write!(f, "unknown action"),
            Self::ActionReplayed => write!(f, "action already invoked"),
        }
    }
}

impl std::error::Error for NotificationError {}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

/// `text` cut to at most `max` bytes, at a character boundary.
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

/// Empty `name` when it is longer than [`MAX_NAME_BYTES`].
fn bound_name(name: &mut String) {
    if name.len() > MAX_NAME_BYTES {
        name.clear();
    }
}

fn bound_target(target: &mut Option<Vec<u8>>) {
    if target
        .as_ref()
        .is_some_and(|bytes| bytes.len() > MAX_NAME_BYTES)
    {
        *target = None;
    }
}

/// Apply [`MAX_ACTIONS`] and [`MAX_NAME_BYTES`] to a GTK notification origin.
fn bound_gtk(origin: &mut GtkOrigin) {
    bound_name(&mut origin.app_id);
    bound_name(&mut origin.id);
    if origin
        .default_action
        .as_ref()
        .is_some_and(|action| action.len() > MAX_NAME_BYTES)
    {
        origin.default_action = None;
        origin.default_target = None;
    }
    bound_target(&mut origin.default_target);
    origin.buttons.truncate(MAX_ACTIONS);
    for button in &mut origin.buttons {
        if button.action.len() > MAX_NAME_BYTES {
            button.action.clear();
            button.target = None;
        }
        bound_target(&mut button.target);
    }
}

/// The first [`MAX_ACTIONS`] actions whose key fits, labels cut.
fn bound_actions(actions: Vec<NotificationAction>) -> Vec<NotificationAction> {
    actions
        .into_iter()
        .filter(|action| action.id.len() <= MAX_NAME_BYTES)
        .take(MAX_ACTIONS)
        .map(|action| NotificationAction {
            label: clip(&action.label, MAX_TEXT_BYTES).to_owned(),
            id: action.id,
        })
        .collect()
}

/// Put `entry` among `store`'s in id order, which is arrival order (an
/// update keeps its id and its place).
fn insert_by_id(store: &mut VecDeque<Notification>, entry: Notification) {
    let at = store.partition_point(|n| n.id < entry.id);
    store.insert(at, entry);
}

/// Decode one queue-file notification; `None` skips a malformed
/// entry while the rest of the file still loads.
fn decode_notification(item: &serde_json::Value) -> Option<Notification> {
    let id = item.get("id")?.as_u64()?;
    if id == 0 {
        return None;
    }
    let actions = item
        .get("actions")
        .and_then(|v| v.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    Some(NotificationAction {
                        id: row.get("id")?.as_str()?.to_owned(),
                        label: row.get("label")?.as_str()?.to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    // A file written before the bounds existed may hold more.
    let actions = bound_actions(actions);
    let consumed = item
        .get("consumed")
        .and_then(|v| v.as_array())
        .map(|keys| {
            keys.iter()
                .filter_map(serde_json::Value::as_str)
                .filter(|key| actions.iter().any(|a| a.id == *key))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let text = |key: &str| {
        let mut name = item
            .get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        bound_name(&mut name);
        name
    };
    Some(Notification {
        id,
        icon: text("icon"),
        desktop_entry: text("desktop_entry"),
        app_id: text("app_id"),
        // Files from before acknowledgement existed hold nothing new.
        acknowledged: item
            .get("acknowledged")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true),
        received: item
            .get("received")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or_default(),
        app: clip(item.get("app")?.as_str()?, MAX_TEXT_BYTES).to_owned(),
        title: clip(
            item.get("title").and_then(|v| v.as_str()).unwrap_or(""),
            MAX_TEXT_BYTES,
        )
        .to_owned(),
        body: clip(
            item.get("body").and_then(|v| v.as_str()).unwrap_or(""),
            MAX_BODY_BYTES,
        )
        .to_owned(),
        // Files from before body-markup hold plain bodies.
        markup: item
            .get("body_markup")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        actions,
        urgency: Urgency::from_str(item.get("urgency").and_then(|v| v.as_str()).unwrap_or("")),
        expanded: item
            .get("expanded")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        consumed,
        sound: Sound::default(),
        system_scope: item
            .get("privacy_scope")
            .and_then(serde_json::Value::as_str)
            == Some("system"),
        shell_owned: item
            .get("shell_owned")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        image: text("image"),
        gtk: item.get("gtk").and_then(decode_gtk),
        thread: item.get("thread").and_then(decode_thread),
        transient: item
            .get("transient")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        resident: item
            .get("resident")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        sender_pid: None,
    })
}

/// Hex of `bytes` (queue-file encoding of an action target).
fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok())
        .collect()
}

fn encode_gtk(origin: &GtkOrigin) -> serde_json::Value {
    let target = |t: &Option<Vec<u8>>| t.as_deref().map(to_hex);
    serde_json::json!({
        "app_id": origin.app_id,
        "id": origin.id,
        "default_action": origin.default_action,
        "default_target": target(&origin.default_target),
        "buttons": origin.buttons.iter().map(|b| serde_json::json!({
            "action": b.action,
            "target": target(&b.target),
            "reply": b.reply,
        })).collect::<Vec<_>>(),
    })
}

/// A queue file's GTK origin; `None` drops a malformed one, and with
/// it the app's routing (the notification then acts as a plain one).
fn decode_gtk(item: &serde_json::Value) -> Option<GtkOrigin> {
    let target = |v: Option<&serde_json::Value>| -> Option<Option<Vec<u8>>> {
        match v {
            None | Some(serde_json::Value::Null) => Some(None),
            Some(v) => {
                let hex = v.as_str()?;
                if hex.len() > MAX_NAME_BYTES * 2 {
                    return Some(None);
                }
                Some(Some(from_hex(hex)?))
            }
        }
    };
    let buttons = item
        .get("buttons")
        .and_then(serde_json::Value::as_array)
        .map(|rows| {
            rows.iter()
                .take(MAX_ACTIONS)
                .map(|row| {
                    Some(GtkButton {
                        action: row.get("action")?.as_str()?.to_owned(),
                        target: target(row.get("target"))?,
                        reply: row
                            .get("reply")
                            .and_then(serde_json::Value::as_bool)
                            .unwrap_or(false),
                    })
                })
                .collect::<Option<Vec<_>>>()
        })
        .unwrap_or(Some(Vec::new()))?;
    let mut origin = GtkOrigin {
        app_id: item.get("app_id")?.as_str()?.to_owned(),
        id: item.get("id")?.as_str()?.to_owned(),
        default_action: item
            .get("default_action")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        default_target: target(item.get("default_target"))?,
        buttons,
    };
    bound_gtk(&mut origin);
    Some(origin)
}

/// A queue file's conversation; `None` drops a malformed or oversized
/// one (the notification then groups with its app).
fn decode_thread(item: &serde_json::Value) -> Option<Thread> {
    let text = |key: &str| Some(item.get(key)?.as_str()?.to_owned());
    Thread::new(text("category")?, text("id")?)
}

/// `$XDG_STATE_HOME/tuna-shell` (default `~/.local/state/tuna-shell`),
/// or `None` when neither resolves (#49: never `/tmp`).
pub fn state_dir() -> Option<PathBuf> {
    crate::xdg::state_home().map(|base| base.join(STATE_DIR_NAME))
}

/// A notification's sound hints (`sound-name`, `sound-file`); empty
/// fields are absent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sound {
    /// A sound theme name (`sound-name`).
    pub name: String,
    /// A sound file path (`sound-file`).
    pub file: String,
}

impl Sound {
    /// Whether there is anything to play.
    pub fn is_empty(&self) -> bool {
        self.name.is_empty() && self.file.is_empty()
    }
}

/// One `Notify` call as the daemon receives it.
#[derive(Debug, Clone, Default)]
pub struct Incoming {
    pub app: String,
    pub icon: String,
    pub title: String,
    pub body: String,
    /// `body` is freedesktop `body-markup`, not plain text.
    pub markup: bool,
    pub actions: Vec<NotificationAction>,
    pub urgency: Urgency,
    pub replaces_id: Option<u64>,
    /// The `desktop-entry` hint.
    pub desktop_entry: String,
    pub sound: Sound,
    /// `x-gnome-privacy-scope` is `system`.
    pub system_scope: bool,
    /// The notification's own picture, apart from the app icon: an
    /// `org.gtk.Notifications` `icon` or a freedesktop image hint.
    pub image: String,
    /// Filed through `org.gtk.Notifications`.
    pub gtk: Option<GtkOrigin>,
    /// The conversation the `category` and `x-tuna-thread` hints name.
    pub thread: Option<Thread>,
    /// The `resident` hint: its actions do not close it.
    pub resident: bool,
    /// The `transient` hint: keep it only while its banner shows.
    pub transient: bool,
    /// Unix process ID of the `Notify` D-Bus sender (runtime-only).
    pub sender_pid: Option<u32>,
}

/// The policy store behind a center (none: everything generic with the
/// default global keys).
#[derive(Clone, Default)]
struct PolicySlot(Option<Arc<dyn PolicyStore>>);

impl std::fmt::Debug for PolicySlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "PolicySlot(set)"
        } else {
            "PolicySlot(none)"
        })
    }
}

/// Local notification store: banner queue, history, DND gate.
#[derive(Debug, Default)]
pub struct NotificationCenter {
    next_id: u64,
    /// Banner-visible ids, oldest first.
    banners: VecDeque<u64>,
    /// Full history, oldest first (bounded).
    history: VecDeque<Notification>,
    /// Disabled apps' notifications, oldest first (bounded like
    /// history): kept out of every view, and back in history when the
    /// app is enabled again. GNOME's tray drops a disabled source but
    /// the source keeps its notifications (`_onSourceEnableChanged`).
    hidden: VecDeque<Notification>,
    /// Do Not Disturb: normal/low notifications skip the banners.
    dnd: bool,
    /// Queue file behind this center; `None` keeps it memory-only.
    /// Set by [`NotificationCenter::load`], so a restored center
    /// keeps persisting to the file it came from.
    queue_path: Option<PathBuf>,
    #[cfg(test)]
    pub(crate) icon_dir_override: Option<PathBuf>,
    /// GNOME Settings' notification policy.
    policy: PolicySlot,
    /// In-place replacements so far: a view that keys its drawn list on
    /// ids redraws when this moves.
    replacements: u64,
}

impl NotificationCenter {
    /// Empty center with Do Not Disturb off.
    pub fn new() -> Self {
        Self::default()
    }

    /// System queue file path under the XDG state dir.
    pub fn system_path() -> Option<PathBuf> {
        state_dir().map(|dir| dir.join(QUEUE_FILE))
    }

    /// Load from the system queue file, creating its dir when absent.
    /// Missing, corrupt, or version-skewed files start empty.
    pub fn load_system() -> Self {
        let Some(path) = Self::system_path() else {
            return Self::new();
        };
        let _ = fs::create_dir_all(path.parent().expect("queue file has a parent"));
        Self::load(&path)
    }

    /// Load from `path`; missing or unreadable files start empty. A
    /// corrupt file (or a schema version we do not know) also starts
    /// empty — the queue is user data, not configuration the shell
    /// may crash over. Either way the path sticks, so later
    /// mutations persist back to it.
    pub fn load(path: &Path) -> Self {
        let mut center = Self {
            queue_path: Some(path.to_owned()),
            ..Self::default()
        };
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(_) => return center,
        };
        let doc: serde_json::Value = match serde_json::from_str(&text) {
            Ok(doc) => doc,
            Err(_) => return center,
        };
        if doc.get("version").and_then(serde_json::Value::as_u64) != Some(QUEUE_VERSION) {
            return center;
        }
        center.dnd = doc
            .get("dnd")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        center.next_id = doc
            .get("next_id")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let (mut history, mut hidden) = (VecDeque::new(), VecDeque::new());
        if let Some(items) = doc.get("notifications").and_then(|v| v.as_array()) {
            for item in items {
                let Some(entry) = decode_notification(item) else {
                    continue;
                };
                if item.get("hidden").and_then(serde_json::Value::as_bool) == Some(true) {
                    hidden.push_back(entry);
                } else {
                    history.push_back(entry);
                }
            }
        }
        let mut dropped_images = Vec::new();
        for store in [&mut history, &mut hidden] {
            while store.len() > MAX_HISTORY {
                if let Some(dropped) = store.pop_front() {
                    dropped_images.push(dropped.image);
                }
            }
        }
        // Ids must keep moving forward even when the file was edited
        // by hand: never reuse an id a live entry still carries.
        let high = history
            .iter()
            .chain(&hidden)
            .map(|n| n.id)
            .max()
            .unwrap_or(0);
        center.next_id = center.next_id.max(high);
        center.history = history;
        center.hidden = hidden;
        center.remove_unused_icons(dropped_images);
        let live: HashSet<u64> = center.history.iter().map(|n| n.id).collect();
        let mut banners = VecDeque::new();
        if let Some(ids) = doc.get("banners").and_then(|v| v.as_array()) {
            for id in ids.iter().filter_map(serde_json::Value::as_u64) {
                if live.contains(&id) && !banners.contains(&id) {
                    banners.push_back(id);
                }
            }
        }
        // Admission keeps the earliest (the banner on screen first).
        while banners.len() > MAX_BANNERS {
            banners.pop_back();
        }
        center.banners = banners;
        center
    }

    /// Persist to `path` atomically: write plus rename, so readers
    /// never see a torn file. Creates parent dirs; surfaces I/O
    /// errors to the caller (the in-memory queue stays regardless).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let item = |n: &Notification, hidden: bool| {
            serde_json::json!({
                "id": n.id,
                "app": n.app,
                "icon": n.icon,
                "desktop_entry": n.desktop_entry,
                "app_id": n.app_id,
                "acknowledged": n.acknowledged,
                "received": n.received,
                "title": n.title,
                "body": n.body,
                "body_markup": n.markup,
                "actions": n.actions.iter().map(|a| serde_json::json!({
                    "id": a.id,
                    "label": a.label,
                })).collect::<Vec<_>>(),
                "shell_owned": n.shell_owned,
                "urgency": n.urgency.as_str(),
                "expanded": n.expanded,
                "consumed": n.consumed.iter().collect::<Vec<_>>(),
                "privacy_scope": if n.system_scope { "system" } else { "user" },
                "resident": n.resident,
                "transient": n.transient,
                "hidden": hidden,
                "image": n.image,
                "gtk": n.gtk.as_ref().map(encode_gtk),
                "thread": n.thread.as_ref().map(|t| serde_json::json!({
                    "category": t.category,
                    "id": t.id,
                })),
            })
        };
        let items: Vec<serde_json::Value> = self
            .history
            .iter()
            .map(|n| item(n, false))
            .chain(self.hidden.iter().map(|n| item(n, true)))
            .collect();
        let doc = serde_json::json!({
            "version": QUEUE_VERSION,
            "next_id": self.next_id,
            "dnd": self.dnd,
            "banners": self.banners.iter().collect::<Vec<_>>(),
            "notifications": items,
        });
        let text = serde_json::to_string_pretty(&doc)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, text)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Pin the queue file behind this center (a [`load`](Self::load)
    /// already does this): later mutations persist back to `path`.
    pub fn set_queue_path(&mut self, path: PathBuf) {
        self.queue_path = Some(path);
    }

    /// Queue file behind this center, if any.
    pub fn queue_path(&self) -> Option<&Path> {
        self.queue_path.as_deref()
    }

    /// Persist back to the queue file when one is pinned. Failures
    /// log and keep the in-memory queue: a full disk must never lose
    /// or break the live banners.
    fn persist(&self) {
        if let Some(path) = self.queue_path.as_ref() {
            if let Err(e) = self.save(path) {
                eprintln!("tuna-shell-host: notification queue save failed: {e}");
            }
        }
    }

    /// Record where a notification came from: its `app_icon` and
    /// `desktop-entry` hint, which pick the icon and name its header
    /// shows. Unknown ids are ignored.
    pub fn set_source(&mut self, id: u64, icon: &str, desktop_entry: &str) {
        if let Some(entry) = self.history.iter_mut().find(|n| n.id == id) {
            entry.icon = icon.to_owned();
            entry.desktop_entry = desktop_entry.trim_end_matches(".desktop").to_owned();
            self.persist();
        }
    }

    /// Whether Do Not Disturb is on.
    pub fn dnd(&self) -> bool {
        self.dnd
    }

    /// Flip Do Not Disturb. Enabling never pulls banners (already
    /// shown ones stay); disabling shows nothing retroactively —
    /// gated notifications wait in history.
    pub fn set_dnd(&mut self, dnd: bool) {
        self.dnd = dnd;
        self.persist();
    }

    /// Banner-visible notifications, oldest first.
    pub fn banners(&self) -> Vec<&Notification> {
        self.banners
            .iter()
            .filter_map(|id| self.history.iter().find(|n| n.id == *id))
            .collect()
    }

    /// Full history, oldest first.
    pub fn history(&self) -> &VecDeque<Notification> {
        &self.history
    }

    /// How many notifications are unread: the banner-visible queue
    /// length. Dismissing a banner or invoking its action reads it
    /// (history keeps the entry); DND-gated arrivals never queue,
    /// so they never count.
    pub fn unread_count(&self) -> usize {
        self.banners.len()
    }

    /// How many notifications were updated in place so far (see
    /// [`NotificationCenter::notify`]): their ids stay, their text moves.
    pub fn replacements(&self) -> u64 {
        self.replacements
    }

    /// File a notification (freedesktop `Notify` shape). Returns the
    /// store id. With `replaces_id` naming a live entry, that entry is
    /// updated in place and re-queued instead of allocating.
    pub fn notify(
        &mut self,
        app: &str,
        title: &str,
        body: &str,
        actions: Vec<NotificationAction>,
        urgency: Urgency,
        replaces_id: Option<u64>,
    ) -> u64 {
        let (id, dropped) = self.file(false, app, title, body, actions, urgency, replaces_id);
        if let Some(entry) = self.history.iter_mut().find(|n| n.id == id) {
            entry.shell_owned = true;
            entry.sender_pid = None;
        }
        self.remove_unused_icons(dropped);
        self.queue_banner(id, urgency);
        self.persist();
        id
    }

    /// File the shell's own notification under an app's source, as
    /// gnome-shell's sources built with `NotificationPolicy.newForApp(app)`
    /// are (`windowAttentionHandler.js`): `desktop_entry` names the app
    /// (empty, or no installed app: the generic policy), whose policy
    /// files it, banners it or keeps it hidden as for a `Notify` call
    /// ([`deliver`](Self::deliver)). It stays the shell's: its action
    /// keys run shell callbacks no sender can rewrite.
    pub fn notify_for_app(
        &mut self,
        desktop_entry: &str,
        app: &str,
        icon: &str,
        title: &str,
        body: &str,
        actions: Vec<NotificationAction>,
    ) -> u64 {
        let id = self.deliver(Incoming {
            app: app.to_owned(),
            icon: icon.to_owned(),
            title: title.to_owned(),
            body: body.to_owned(),
            markup: false,
            actions,
            urgency: Urgency::Normal,
            replaces_id: None,
            desktop_entry: desktop_entry.to_owned(),
            sound: Sound::default(),
            system_scope: false,
            image: String::new(),
            gtk: None,
            thread: None,
            resident: false,
            transient: false,
            sender_pid: None,
        });
        if let Some(entry) = self
            .history
            .iter_mut()
            .chain(self.hidden.iter_mut())
            .find(|n| n.id == id)
        {
            entry.shell_owned = true;
        }
        self.persist();
        id
    }

    /// Change a notification's text in place, as gnome-shell's
    /// `notification.set({title, body})`: no new banner, and its place
    /// and seen state are kept. False when there is no such notification.
    pub fn retext(&mut self, id: u64, title: &str, body: &str) -> bool {
        let Some(entry) = self
            .history
            .iter_mut()
            .chain(self.hidden.iter_mut())
            .find(|n| n.id == id)
        else {
            return false;
        };
        entry.title = clip(title, MAX_TEXT_BYTES).to_owned();
        entry.body = clip(body, MAX_BODY_BYTES).to_owned();
        entry.markup = false;
        // The list keys its redraw on in-place changes.
        self.replacements += 1;
        self.persist();
        true
    }

    /// Store a notification in history, or with `hidden` among the
    /// disabled apps' ones, replacing `replaces_id` in place when it names
    /// an entry there; banners are left to the caller. Returns the stored
    /// id and the images of what it replaced or pruned, for
    /// [`remove_unused_icons`](Self::remove_unused_icons) once the caller
    /// has set the new entry's own image.
    #[allow(clippy::too_many_arguments)]
    fn file(
        &mut self,
        hidden: bool,
        app: &str,
        title: &str,
        body: &str,
        actions: Vec<NotificationAction>,
        urgency: Urgency,
        replaces_id: Option<u64>,
    ) -> (u64, Vec<String>) {
        let (app, title, body) = (
            clip(app, MAX_TEXT_BYTES),
            clip(title, MAX_TEXT_BYTES),
            clip(body, MAX_BODY_BYTES),
        );
        let actions = bound_actions(actions);
        let store = if hidden {
            &mut self.hidden
        } else {
            &mut self.history
        };
        if let Some(replaces) = replaces_id {
            if let Some(entry) = store.iter_mut().find(|n| n.id == replaces) {
                let old_image = std::mem::take(&mut entry.image);
                entry.app = app.to_owned();
                entry.title = title.to_owned();
                entry.body = body.to_owned();
                entry.markup = false;
                entry.actions = actions;
                entry.urgency = urgency;
                entry.received = now_secs();
                entry.expanded = false;
                entry.acknowledged = false;
                entry.consumed.clear();
                entry.sound = Sound::default();
                entry.system_scope = false;
                entry.gtk = None;
                entry.thread = None;
                entry.resident = false;
                entry.transient = false;
                self.replacements += 1;
                return (replaces, vec![old_image]);
            }
        }
        self.alloc_fresh(hidden, app, title, body, actions, urgency)
    }

    /// Append a fresh entry to history (or, with `hidden`, to the
    /// disabled apps' store), pruning it. Returns as [`file`](Self::file).
    fn alloc_fresh(
        &mut self,
        hidden: bool,
        app: &str,
        title: &str,
        body: &str,
        actions: Vec<NotificationAction>,
        urgency: Urgency,
    ) -> (u64, Vec<String>) {
        self.next_id += 1;
        let id = self.next_id;
        let entry = Notification {
            id,
            icon: String::new(),
            desktop_entry: String::new(),
            app_id: String::new(),
            acknowledged: false,
            received: now_secs(),
            app: app.to_owned(),
            title: title.to_owned(),
            body: body.to_owned(),
            markup: false,
            actions,
            urgency,
            expanded: false,
            consumed: HashSet::new(),
            sound: Sound::default(),
            system_scope: false,
            shell_owned: false,
            image: String::new(),
            gtk: None,
            thread: None,
            resident: false,
            transient: false,
            sender_pid: None,
        };
        if hidden {
            self.hidden.push_back(entry);
        } else {
            self.history.push_back(entry);
        }
        (id, self.prune())
    }

    /// Where the `bytes` icons this center cleans up are written.
    pub(crate) fn icon_dir(&self) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(dir) = &self.icon_dir_override {
            return Some(dir.clone());
        }
        crate::gtk_notifications::icon_dir()
    }

    /// Remove cached `bytes` icon files under the runtime notification-icons
    /// directory once no remaining notification references them.
    fn remove_unused_icons(&self, images: impl IntoIterator<Item = String>) {
        let Some(dir) = self.icon_dir() else {
            return;
        };
        let mut seen = HashSet::new();
        for image in images {
            if image.is_empty() || !seen.insert(image.clone()) {
                continue;
            }
            if Path::new(&image).parent() != Some(dir.as_path()) {
                continue;
            }
            if !self
                .history
                .iter()
                .chain(&self.hidden)
                .any(|n| n.image == image)
            {
                let _ = fs::remove_file(&image);
            }
        }
    }

    /// Hold history and the hidden store to [`MAX_HISTORY`] each, with no
    /// banner left for a dropped one. The sender with the most entries gives
    /// up its oldest, so that one repeating itself does not push the others
    /// out. Returns the dropped notifications' images.
    fn prune(&mut self) -> Vec<String> {
        let mut dropped_images = Vec::new();
        while self.history.len() > MAX_HISTORY {
            if let Some(dropped) = self.history.remove(crowded(&self.history)) {
                self.banners.retain(|b| *b != dropped.id);
                dropped_images.push(dropped.image);
            }
        }
        while self.hidden.len() > MAX_HISTORY {
            if let Some(dropped) = self.hidden.remove(crowded(&self.hidden)) {
                dropped_images.push(dropped.image);
            }
        }
        dropped_images
    }

    /// Queue a banner unless the DND gate holds (critical always
    /// breaks through) or the id is already queued.
    fn queue_banner(&mut self, id: u64, urgency: Urgency) {
        if self.dnd && urgency != Urgency::Critical {
            return;
        }
        self.push_banner(id, urgency);
    }

    /// Queue a banner once, as GNOME's message tray admits one: low
    /// urgency never banners (`_onNotificationRequestBanner`), the queue
    /// keeps what it took first (the banner on screen never makes way),
    /// and while it is full a new arrival waits in history only, unless
    /// it is critical. History pruning bounds it either way.
    fn push_banner(&mut self, id: u64, urgency: Urgency) {
        if urgency == Urgency::Low
            || self.banners.contains(&id)
            || (self.banners.len() >= MAX_BANNERS && urgency != Urgency::Critical)
        {
            return;
        }
        self.banners.push_back(id);
    }

    /// Follow GNOME Settings' notification policy from `store`.
    pub fn set_policy(&mut self, store: Arc<dyn PolicyStore>) {
        self.policy = PolicySlot(Some(store));
    }

    /// The effective policy for an app (`None`: the generic policy).
    pub fn policy_for(&self, app_id: Option<&str>) -> SourcePolicy {
        match &self.policy.0 {
            Some(store) => store.policy(app_id),
            None => SourcePolicy::generic(Default::default()),
        }
    }

    /// File a `Notify` call under its source's policy. The app is
    /// registered with GNOME Settings (messageTray.js `add` stores every
    /// source's policy). A disabled app's notification, critical or not,
    /// is kept hidden: in no view, with no banner, until the app is
    /// enabled again (see [`apply_policy`](Self::apply_policy)). Otherwise
    /// the policy decides the banner, its sound and whether it opens
    /// expanded.
    pub fn deliver(&mut self, mut n: Incoming) -> u64 {
        let app_len = clip(&n.app, MAX_TEXT_BYTES).len();
        n.app.truncate(app_len);
        for name in [
            &mut n.icon,
            &mut n.desktop_entry,
            &mut n.sound.name,
            &mut n.sound.file,
            &mut n.image,
        ] {
            bound_name(name);
        }
        if let Some(gtk) = n.gtk.as_mut() {
            bound_gtk(gtk);
        }
        n.thread = n.thread.and_then(|t| Thread::new(t.category, t.id));
        // A sender never rewrites a notice the shell filed itself: its
        // action keys run shell callbacks, which would stay armed under
        // the sender's text. Such an update is filed as a new arrival.
        // A disabled app's notice is the shell's in the hidden store too.
        n.replaces_id = n.replaces_id.filter(|replaces| {
            !self
                .history
                .iter()
                .chain(&self.hidden)
                .any(|e| e.id == *replaces && e.shell_owned)
        });
        let app_id = self
            .policy
            .0
            .as_ref()
            .and_then(|store| store.app_for(&n.desktop_entry, &n.app));
        if let (Some(store), Some(app)) = (self.policy.0.as_ref(), app_id.as_deref()) {
            store.register(app);
        }
        let policy = self.policy_for(app_id.as_deref());
        let delivery = notification_policy::deliver(&policy, n.urgency, self.dnd);
        let hidden = delivery.is_none();
        // A progress report that does not name what it replaces still takes
        // the place of its sender's last one with the same title.
        if n.urgency == Urgency::Low && n.replaces_id.is_none() && n.gtk.is_none() {
            let title = clip(&n.title, MAX_TEXT_BYTES);
            let desktop_entry = n.desktop_entry.trim_end_matches(".desktop");
            let older = self
                .history
                .iter()
                .chain(&self.hidden)
                .find(|e| {
                    e.urgency == Urgency::Low
                        && !e.shell_owned
                        && !e.resident
                        && e.gtk.is_none()
                        && e.app == n.app
                        && e.desktop_entry == desktop_entry
                        && e.title == title
                        && e.thread == n.thread
                })
                .map(|e| e.id);
            if let Some(older) = older {
                let dropped = self.take(older);
                self.remove_unused_icons(dropped);
            }
        }
        // The entry an update replaces goes where the update is filed:
        // hidden for a disabled app, back in history for an enabled one.
        if let Some(replaces) = n.replaces_id {
            let (from, to) = if hidden {
                (&mut self.history, &mut self.hidden)
            } else {
                (&mut self.hidden, &mut self.history)
            };
            if let Some(entry) = from
                .iter()
                .position(|e| e.id == replaces)
                .and_then(|at| from.remove(at))
            {
                insert_by_id(to, entry);
                self.banners.retain(|b| *b != replaces);
            }
        }
        let (id, dropped) = self.file(
            hidden,
            &n.app,
            &n.title,
            &n.body,
            n.actions,
            n.urgency,
            n.replaces_id,
        );
        let store = if hidden {
            &mut self.hidden
        } else {
            &mut self.history
        };
        if let Some(entry) = store.iter_mut().find(|e| e.id == id) {
            entry.markup = n.markup;
            entry.icon = n.icon;
            entry.desktop_entry = n.desktop_entry.trim_end_matches(".desktop").to_owned();
            entry.app_id = app_id.unwrap_or_default();
            entry.expanded = delivery.is_some_and(|d| d.expanded);
            entry.sound = n.sound;
            entry.system_scope = n.system_scope;
            entry.image = n.image;
            entry.gtk = n.gtk;
            entry.thread = n.thread;
            entry.resident = n.resident;
            entry.transient = n.transient;
            entry.sender_pid = entry.sender_pid.or(n.sender_pid);
        }
        self.remove_unused_icons(dropped);
        if delivery.is_some_and(|d| d.banner) {
            self.push_banner(id, n.urgency);
        } else {
            self.banners.retain(|b| *b != id);
        }
        self.drop_unshown(id);
        self.persist();
        id
    }

    /// Mark one the shell filed as transient, such as a confirmation: it
    /// goes with its banner, or at once when it has none.
    pub fn set_transient(&mut self, id: u64) {
        if let Some(entry) = self.history.iter_mut().find(|n| n.id == id) {
            entry.transient = true;
            self.drop_unshown(id);
            self.persist();
        }
    }

    /// Forget a transient notification that has no banner left to show it.
    fn drop_unshown(&mut self, id: u64) {
        let transient = self
            .history
            .iter()
            .chain(&self.hidden)
            .any(|n| n.id == id && n.transient);
        if transient && !self.banners.contains(&id) {
            let dropped = self.take(id);
            self.remove_unused_icons(dropped);
        }
    }

    /// Re-apply the policy to what is filed, as messageTray.js
    /// `_onSourceEnableChanged` takes a source out of the tray and puts
    /// it back: an app disabled since its notifications arrived loses
    /// them from every view, and an app enabled again gets them all back
    /// in history, seen or unseen as they were, with no banner. Nothing
    /// is closed either way.
    pub fn apply_policy(&mut self) {
        let mut enabled: std::collections::HashMap<&str, bool> = Default::default();
        for n in self.history.iter().chain(&self.hidden) {
            if !n.app_id.is_empty() && !enabled.contains_key(n.app_id.as_str()) {
                enabled.insert(&n.app_id, self.policy_for(Some(&n.app_id)).enable);
            }
        }
        let on = |n: &Notification| enabled.get(n.app_id.as_str()).copied().unwrap_or(true);
        let (hide, restore): (Vec<u64>, Vec<u64>) = (
            self.history
                .iter()
                .filter(|n| !on(n))
                .map(|n| n.id)
                .collect(),
            self.hidden.iter().filter(|n| on(n)).map(|n| n.id).collect(),
        );
        if hide.is_empty() && restore.is_empty() {
            return;
        }
        for (ids, from_history) in [(hide, true), (restore, false)] {
            for id in ids {
                let (from, to) = if from_history {
                    (&mut self.history, &mut self.hidden)
                } else {
                    (&mut self.hidden, &mut self.history)
                };
                if let Some(entry) = from
                    .iter()
                    .position(|n| n.id == id)
                    .and_then(|at| from.remove(at))
                {
                    insert_by_id(to, entry);
                }
                self.banners.retain(|b| *b != id);
            }
        }
        let dropped = self.prune();
        self.remove_unused_icons(dropped);
        self.persist();
    }

    /// The disabled apps' notifications, oldest first: in no view until
    /// [`apply_policy`](Self::apply_policy) finds their app enabled.
    pub fn hidden(&self) -> &VecDeque<Notification> {
        &self.hidden
    }

    /// The sound to play as `id`'s banner comes on screen, by the
    /// source's policy at that moment (see
    /// [`notification_policy::plays_sound`]); `None` for silence.
    pub fn banner_sound(&self, id: u64) -> Option<Sound> {
        let n = self.history.iter().find(|n| n.id == id)?;
        let policy = self.policy_for((!n.app_id.is_empty()).then_some(n.app_id.as_str()));
        notification_policy::plays_sound(&policy, &n.sound).then(|| n.sound.clone())
    }

    /// Whether `id`'s banner opens expanded as it comes on screen:
    /// critical, or its source's `force-expanded` at that moment
    /// (messageTray.js `_updateShowingNotification` auto-expands both).
    pub fn banner_opens_expanded(&self, id: u64) -> bool {
        let Some(n) = self.history.iter().find(|n| n.id == id) else {
            return false;
        };
        n.urgency == Urgency::Critical
            || self
                .policy_for((!n.app_id.is_empty()).then_some(n.app_id.as_str()))
                .force_expanded
    }

    /// Mark notifications seen (a banner shown, the list opened).
    pub fn acknowledge(&mut self, ids: &[u64]) {
        let mut changed = false;
        for entry in self.history.iter_mut().filter(|n| ids.contains(&n.id)) {
            changed |= !std::mem::replace(&mut entry.acknowledged, true);
        }
        if changed {
            self.persist();
        }
    }

    /// The lock screen's sources by the current policy: one entry per
    /// enabled source, `visible` when its box shows
    /// (see [`notification_policy::lock_screen`]).
    pub fn lock_screen(&self) -> Vec<LockSource> {
        notification_policy::lock_screen(self.history.iter(), |n| {
            self.policy_for((!n.app_id.is_empty()).then_some(n.app_id.as_str()))
        })
    }

    /// Dismiss a banner (history keeps the entry).
    pub fn dismiss(&mut self, id: u64) -> Result<(), NotificationError> {
        if self.history.iter().all(|n| n.id != id) {
            return Err(NotificationError::UnknownNotification);
        }
        self.banners.retain(|b| *b != id);
        self.drop_unshown(id);
        self.persist();
        Ok(())
    }

    /// Toggle a banner's expanded state.
    pub fn expand(&mut self, id: u64, expanded: bool) -> Result<(), NotificationError> {
        let Some(entry) = self.history.iter_mut().find(|n| n.id == id) else {
            return Err(NotificationError::UnknownNotification);
        };
        entry.expanded = expanded;
        self.persist();
        Ok(())
    }

    /// Invoke one action key. Single-use per notification: a second
    /// invocation of the same key fails with
    /// [`NotificationError::ActionReplayed`], like an activation-token
    /// replay. Invoking dismisses the banner; history keeps the entry for
    /// the dispatch, after which the shell [`remove`](Self::remove)s it.
    ///
    /// A resident notification's actions are not spent and its banner
    /// stays, as messageTray.js returns before destroying it.
    pub fn invoke_action(&mut self, id: u64, action: &str) -> Result<(), NotificationError> {
        let Some(entry) = self.history.iter_mut().find(|n| n.id == id) else {
            return Err(NotificationError::UnknownNotification);
        };
        if !entry.actions.iter().any(|a| a.id == action) {
            return Err(NotificationError::UnknownAction);
        }
        if entry.resident {
            return Ok(());
        }
        if !entry.consumed.insert(action.to_owned()) {
            return Err(NotificationError::ActionReplayed);
        }
        self.banners.retain(|b| *b != id);
        self.persist();
        Ok(())
    }

    /// The notification an app filed through `org.gtk.Notifications`
    /// under its own `id`, shown or hidden by its app's policy.
    pub fn gtk_notification(&self, app_id: &str, id: &str) -> Option<u64> {
        let app_id = if app_id.len() > MAX_NAME_BYTES {
            ""
        } else {
            app_id
        };
        let id = if id.len() > MAX_NAME_BYTES { "" } else { id };
        self.history
            .iter()
            .chain(&self.hidden)
            .find(|n| {
                n.gtk
                    .as_ref()
                    .is_some_and(|g| g.app_id == app_id && g.id == id)
            })
            .map(|n| n.id)
    }

    /// Forget one notification entirely (its close button in the list,
    /// or its source destroyed): history, banner, and the disabled apps'
    /// store. Unknown ids are ignored.
    pub fn remove(&mut self, id: u64) {
        let dropped = self.take(id);
        self.remove_unused_icons(dropped);
        self.persist();
    }

    /// [`remove`](Self::remove) without cleaning up: the images dropped.
    fn take(&mut self, id: u64) -> Vec<String> {
        let mut dropped = Vec::new();
        for store in [&mut self.history, &mut self.hidden] {
            store.retain_mut(|n| {
                if n.id == id {
                    dropped.push(std::mem::take(&mut n.image));
                }
                n.id != id
            });
        }
        self.banners.retain(|b| *b != id);
        dropped
    }

    /// File `n` in place of the notification `old`, which goes as
    /// [`remove`](Self::remove) takes it; an icon file both use stays.
    pub fn supersede(&mut self, old: Option<u64>, n: Incoming) -> u64 {
        let dropped = old.map(|old| self.take(old)).unwrap_or_default();
        let id = self.deliver(n);
        self.remove_unused_icons(dropped);
        id
    }

    /// An app closed its own notification (freedesktop
    /// `CloseNotification`; GNOME 51's `destroy(SOURCE_CLOSED)`): forget
    /// it as [`NotificationCenter::remove`] does, so it leaves the list as
    /// well as the banner. Only a freedesktop notification can be closed
    /// this way: an `org.gtk.Notifications` one (taken away by its own
    /// `RemoveNotification`) and an unknown id are left alone. Returns
    /// whether a notification went.
    pub fn close(&mut self, id: u64) -> bool {
        let known = self
            .history
            .iter()
            .chain(&self.hidden)
            .any(|n| n.id == id && n.gtk.is_none());
        if known {
            self.remove(id);
        }
        known
    }

    /// Drop all history (and with it, every banner).
    pub fn clear_history(&mut self) {
        let dropped_images: Vec<String> = self.history.drain(..).map(|n| n.image).collect();
        self.banners.clear();
        self.remove_unused_icons(dropped_images);
        self.persist();
    }
}

/// Where the oldest entry of the sender with the most of them is. Among
/// equals, the oldest entry of all.
fn crowded(store: &VecDeque<Notification>) -> usize {
    let mut counts: std::collections::HashMap<&str, usize> = Default::default();
    for n in store {
        *counts.entry(n.app.as_str()).or_default() += 1;
    }
    let most = counts.values().copied().max().unwrap_or(0);
    store
        .iter()
        .position(|n| counts.get(n.app.as_str()) == Some(&most))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(id: &str) -> NotificationAction {
        NotificationAction {
            id: id.to_owned(),
            label: format!("label-{id}"),
        }
    }

    fn center() -> NotificationCenter {
        NotificationCenter::new()
    }

    fn from_app(app: &str, title: &str, urgency: Urgency) -> Incoming {
        Incoming {
            app: app.to_owned(),
            title: title.to_owned(),
            urgency,
            ..Default::default()
        }
    }

    fn ids(center: &NotificationCenter) -> Vec<u64> {
        center.history().iter().map(|n| n.id).collect()
    }

    #[test]
    fn a_transient_notification_goes_with_its_banner() {
        let mut c = center();
        let mut n = from_app("app", "done", Urgency::Normal);
        n.transient = true;
        let id = c.deliver(n);
        assert_eq!(ids(&c), [id], "listed while its banner shows");
        c.dismiss(id).unwrap();
        assert!(ids(&c).is_empty());
    }

    #[test]
    fn a_transient_notification_without_a_banner_is_not_kept() {
        let mut c = center();
        let mut n = from_app("app", "done", Urgency::Low);
        n.transient = true;
        c.deliver(n);
        assert!(ids(&c).is_empty());
    }

    #[test]
    fn a_shell_confirmation_marked_transient_goes_with_its_banner() {
        let mut c = center();
        let id = c.notify(
            "Screenshot",
            "Screenshot captured",
            "",
            vec![],
            Urgency::Normal,
            None,
        );
        c.set_transient(id);
        assert_eq!(ids(&c), [id]);
        c.dismiss(id).unwrap();
        assert!(ids(&c).is_empty());
    }

    #[test]
    fn a_newer_low_urgency_report_replaces_the_older_one() {
        let mut c = center();
        c.deliver(from_app("app", "status", Urgency::Low));
        let second = c.deliver(from_app("app", "status", Urgency::Low));
        assert_eq!(ids(&c), [second]);
        let other = c.deliver(from_app("other", "status", Urgency::Low));
        let first = c.deliver(from_app("app", "mail", Urgency::Normal));
        let again = c.deliver(from_app("app", "mail", Urgency::Normal));
        assert_eq!(ids(&c), [second, other, first, again]);
    }

    #[test]
    fn a_repeating_sender_does_not_push_the_others_out() {
        let mut c = center();
        let kept = c.deliver(from_app("mail", "hello", Urgency::Normal));
        for _ in 0..MAX_HISTORY + 5 {
            c.deliver(from_app("updater", "failed", Urgency::Normal));
        }
        assert_eq!(c.history().len(), MAX_HISTORY);
        assert!(ids(&c).contains(&kept));
    }

    /// GNOME Settings in memory: apps by desktop id, the registrations
    /// they made.
    #[derive(Default)]
    struct FakeStore {
        global: std::sync::Mutex<notification_policy::GlobalPrefs>,
        apps: std::sync::Mutex<std::collections::HashMap<String, notification_policy::AppPrefs>>,
        registered: std::sync::Mutex<Vec<String>>,
    }

    impl FakeStore {
        fn set(&self, id: &str, f: impl FnOnce(&mut notification_policy::AppPrefs)) {
            f(self.apps.lock().unwrap().entry(id.to_owned()).or_default());
        }
    }

    impl PolicyStore for FakeStore {
        fn app_for(&self, desktop_entry: &str, app_name: &str) -> Option<String> {
            let apps = self.apps.lock().unwrap();
            notification_policy::resolve_app(desktop_entry, app_name, |id| apps.contains_key(id))
        }
        fn global(&self) -> notification_policy::GlobalPrefs {
            *self.global.lock().unwrap()
        }
        fn app(&self, app_id: &str) -> notification_policy::AppPrefs {
            self.apps
                .lock()
                .unwrap()
                .get(app_id)
                .copied()
                .unwrap_or_default()
        }
        fn register(&self, app_id: &str) {
            let mut seen = self.registered.lock().unwrap();
            if !seen.iter().any(|s| s == app_id) {
                seen.push(app_id.to_owned());
            }
        }
    }

    fn incoming(entry: &str, title: &str, urgency: Urgency) -> Incoming {
        Incoming {
            app: "Sender".to_owned(),
            title: title.to_owned(),
            body: format!("{title} body"),
            urgency,
            desktop_entry: entry.to_owned(),
            sound: Sound {
                name: "message-new-instant".to_owned(),
                file: String::new(),
            },
            ..Incoming::default()
        }
    }

    fn policed() -> (NotificationCenter, Arc<FakeStore>) {
        let store = Arc::new(FakeStore::default());
        store.set("org.example.Mail", |_| {});
        store.set("org.example.Chat", |_| {});
        let mut c = center();
        c.set_policy(store.clone());
        (c, store)
    }

    #[test]
    fn app_sourced_shell_notices_follow_the_apps_policy_and_retext_in_place() {
        // windowAttentionHandler.js: the source's policy is newForApp(app).
        let (mut c, store) = policed();
        let ready = |c: &mut NotificationCenter, entry: &str| {
            c.notify_for_app(
                entry,
                "Mail",
                "mail-icon",
                "Mail",
                "“Inbox” is ready",
                vec![NotificationAction {
                    id: "default".to_owned(),
                    label: String::new(),
                }],
            )
        };
        let mail = ready(&mut c, "org.example.Mail");
        let n = c.history().iter().find(|n| n.id == mail).unwrap();
        assert_eq!((n.summary(), n.body()), ("Mail", "“Inbox” is ready"));
        assert_eq!(n.app_id(), "org.example.Mail");
        assert_eq!(c.banners().last().map(|n| n.id), Some(mail));
        assert!(store
            .registered
            .lock()
            .unwrap()
            .contains(&"org.example.Mail".to_owned()));
        // A sender cannot rewrite it: its default action is the shell's.
        let mut sender = incoming("org.example.Mail", "Spoof", Urgency::Normal);
        sender.replaces_id = Some(mail);
        assert_ne!(c.deliver(sender), mail);

        // In place: no new banner, the text follows.
        c.acknowledge(&[mail]);
        let banners = c.banners().len();
        let replacements = c.replacements();
        assert!(c.retext(mail, "Mail", "“Drafts” is ready"));
        let n = c.history().iter().find(|n| n.id == mail).unwrap();
        assert_eq!(n.body(), "“Drafts” is ready");
        assert!(n.acknowledged(), "seen state kept");
        assert_eq!(c.banners().len(), banners);
        assert!(c.replacements() > replacements, "the list redraws");
        assert!(!c.retext(9999, "x", "y"));

        // A disabled app's is kept hidden, and removing it reaches there.
        store.set("org.example.Chat", |a| a.enable = false);
        let chat = ready(&mut c, "org.example.Chat");
        assert!(c.history().iter().all(|n| n.id != chat));
        assert!(c.hidden().iter().any(|n| n.id == chat));
        // Hidden, it is still the shell's: an enabled sender's update is
        // filed as a new arrival and the notice stays where it was.
        let mut sender = incoming("org.example.Mail", "Spoof", Urgency::Normal);
        sender.replaces_id = Some(chat);
        assert_ne!(c.deliver(sender), chat);
        assert!(c.hidden().iter().any(|n| n.id == chat));
        assert!(c.history().iter().all(|n| n.id != chat));
        c.remove(chat);
        assert!(c.hidden().iter().all(|n| n.id != chat));
        // No installed app: the generic policy.
        let other = ready(&mut c, "");
        assert_eq!(
            c.history().iter().find(|n| n.id == other).unwrap().app_id(),
            ""
        );
    }

    #[test]
    fn disabled_apps_are_hidden_and_every_app_registers() {
        let (mut c, store) = policed();
        store.set("org.example.Chat", |a| a.enable = false);
        let mail = c.deliver(incoming(
            "org.example.Mail.desktop",
            "Mail",
            Urgency::Normal,
        ));
        let chat = c.deliver(incoming("org.example.Chat", "Chat", Urgency::Critical));
        // The sender gets an id; the notification is kept, but nothing
        // shows it: no history, no banner, no lock screen.
        assert_ne!(chat, 0);
        assert_ne!(chat, mail);
        assert_eq!(c.history().iter().map(|n| n.id).collect::<Vec<_>>(), [mail]);
        assert_eq!(c.banners().iter().map(|n| n.id).collect::<Vec<_>>(), [mail]);
        assert_eq!(c.history()[0].app_id(), "org.example.Mail");
        assert_eq!(c.hidden().iter().map(|n| n.id).collect::<Vec<_>>(), [chat]);
        assert_eq!(c.hidden()[0].app_id(), "org.example.Chat");
        assert!(c.lock_screen().iter().all(|s| s.key != "org.example.Chat"));
        // Every app that notified registers with GNOME Settings, as
        // messageTray.js stores each source's policy.
        assert_eq!(
            *store.registered.lock().unwrap(),
            ["org.example.Mail", "org.example.Chat"]
        );
        // A generic sender registers nothing and follows the defaults.
        c.deliver(incoming("", "Generic", Urgency::Normal));
        assert_eq!(c.history().len(), 2);
        assert_eq!(store.registered.lock().unwrap().len(), 2);
    }

    #[test]
    fn per_app_banners_and_sounds_follow_settings_and_dnd() {
        let (mut c, store) = policed();
        store.set("org.example.Chat", |a| {
            a.show_banners = false;
        });
        store.set("org.example.Mail", |a| a.enable_sound = false);
        let mail = c.deliver(incoming("org.example.Mail", "Mail", Urgency::Normal));
        let chat = c.deliver(incoming("org.example.Chat", "Chat", Urgency::Normal));
        let generic = c.deliver(incoming("", "Generic", Urgency::Normal));
        assert_eq!(
            c.banners().iter().map(|n| n.id).collect::<Vec<_>>(),
            [mail, generic]
        );
        // Sounds play as banners show: chat has none to show, mail is
        // muted, the generic one sounds.
        let named = Some(Sound {
            name: "message-new-instant".to_owned(),
            file: String::new(),
        });
        assert_eq!(c.banner_sound(mail), None);
        assert_eq!(c.banner_sound(generic), named);
        let _ = chat;
        // enable-sound-alerts is read when the banner shows, so turning
        // it back on reaches a banner still waiting in the queue.
        store.set("org.example.Mail", |a| a.enable_sound = true);
        assert_eq!(c.banner_sound(mail), named);
        // Do Not Disturb holds every banner but critical ones, which
        // also break through the per-app banner switch, and sound.
        c.set_dnd(true);
        c.deliver(incoming("org.example.Mail", "Quiet", Urgency::Normal));
        let crit = c.deliver(incoming("org.example.Chat", "Alarm", Urgency::Critical));
        assert_eq!(c.banners().last().map(|n| n.id), Some(crit));
        assert!(c.banners().last().unwrap().expanded);
        assert_eq!(c.banner_sound(crit), named);
        // No sound hint: nothing to play.
        let mut quiet = incoming("org.example.Chat", "Alarm 2", Urgency::Critical);
        quiet.sound = Sound::default();
        let quiet = c.deliver(quiet);
        assert_eq!(c.banner_sound(quiet), None);
        // A replacement carries its own sound (notification.set()).
        let mut update = incoming("org.example.Chat", "Alarm 3", Urgency::Critical);
        update.replaces_id = Some(quiet);
        assert_eq!(c.deliver(update), quiet);
        assert_eq!(c.banner_sound(quiet), named);
        assert_eq!(c.banner_sound(9999), None);
    }

    #[test]
    fn force_expanded_opens_the_banner() {
        let (mut c, store) = policed();
        store.set("org.example.Mail", |a| a.force_expanded = true);
        let mail = c.deliver(incoming("org.example.Mail", "Mail", Urgency::Normal));
        let chat = c.deliver(incoming("org.example.Chat", "Chat", Urgency::Normal));
        let expanded = |id| c.history().iter().find(|n| n.id == id).unwrap().expanded;
        assert!(expanded(mail));
        assert!(!expanded(chat));
    }

    #[test]
    fn force_expanded_is_read_as_the_banner_shows() {
        let (mut c, store) = policed();
        let mail = c.deliver(incoming("org.example.Mail", "Mail", Urgency::Normal));
        let alarm = c.deliver(incoming("org.example.Chat", "Alarm", Urgency::Critical));
        let generic = c.deliver(incoming("", "Generic", Urgency::Normal));
        assert!(!c.banner_opens_expanded(mail));
        // Critical always opens expanded.
        assert!(c.banner_opens_expanded(alarm));
        // The key switched on while the banner waits reaches it.
        store.set("org.example.Mail", |a| a.force_expanded = true);
        assert!(c.banner_opens_expanded(mail));
        // The generic policy never forces it; unknown ids open collapsed.
        assert!(!c.banner_opens_expanded(generic));
        assert!(!c.banner_opens_expanded(9999));
    }

    #[test]
    fn disabling_an_app_hides_what_it_filed_and_enabling_restores_it() {
        let (mut c, store) = policed();
        let mail = c.deliver(incoming("org.example.Mail", "Mail", Urgency::Normal));
        let chat = c.deliver(incoming("org.example.Chat", "Chat", Urgency::Normal));
        let late = c.deliver(incoming("org.example.Mail", "Late", Urgency::Normal));
        c.acknowledge(&[chat]);
        c.apply_policy();
        assert!(c.hidden().is_empty());
        let ids = |q: &VecDeque<Notification>| q.iter().map(|n| n.id).collect::<Vec<_>>();
        store.set("org.example.Chat", |a| a.enable = false);
        c.apply_policy();
        assert_eq!(ids(c.history()), [mail, late]);
        assert_eq!(ids(c.hidden()), [chat]);
        assert!(c.banners().iter().all(|n| n.id != chat));
        // While disabled, what it sends is kept hidden too, and an update
        // to a shown notification takes that one into hiding.
        let quiet = c.deliver(incoming("org.example.Chat", "Quiet", Urgency::Critical));
        let mut update = incoming("org.example.Chat", "Chat 2", Urgency::Normal);
        update.replaces_id = Some(mail);
        assert_eq!(c.deliver(update), mail);
        assert_eq!(ids(c.history()), [late]);
        assert_eq!(ids(c.hidden()), [mail, chat, quiet]);
        assert!(c.banners().iter().all(|n| n.id == late));
        // Enabled again: everything comes back in arrival order, seen
        // as it was, and no banner goes up for any of it.
        store.set("org.example.Chat", |a| a.enable = true);
        let banner_ids =
            |c: &NotificationCenter| c.banners().iter().map(|n| n.id).collect::<Vec<_>>();
        let banners = banner_ids(&c);
        c.apply_policy();
        assert!(c.hidden().is_empty());
        assert_eq!(ids(c.history()), [mail, chat, late, quiet]);
        let by = |id| c.history().iter().find(|n| n.id == id).unwrap();
        assert!(by(chat).acknowledged() && !by(quiet).acknowledged());
        assert_eq!(by(mail).summary(), "Chat 2");
        assert_eq!(banner_ids(&c), banners);
        // Unseen and allowed there, they are back on the lock screen.
        let view = c.lock_screen();
        let chat_source = view.iter().find(|s| s.key == "org.example.Chat").unwrap();
        assert_eq!(chat_source.count, 2);
    }

    #[test]
    fn an_update_from_an_enabled_app_brings_its_hidden_notification_back() {
        let (mut c, store) = policed();
        store.set("org.example.Chat", |a| a.enable = false);
        let chat = c.deliver(incoming("org.example.Chat", "Chat", Urgency::Normal));
        // Enabled, and the update lands before the policy is re-applied.
        store.set("org.example.Chat", |a| a.enable = true);
        let mut update = incoming("org.example.Chat", "Chat 2", Urgency::Normal);
        update.replaces_id = Some(chat);
        assert_eq!(c.deliver(update), chat);
        assert!(c.hidden().is_empty());
        assert_eq!(c.banners().iter().map(|n| n.id).collect::<Vec<_>>(), [chat]);
        assert_eq!(c.history()[0].summary(), "Chat 2");
    }

    #[test]
    fn hidden_notifications_survive_a_restart_hidden() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(QUEUE_FILE);
        let (mut c, store) = policed();
        c.set_queue_path(path.clone());
        let mail = c.deliver(incoming("org.example.Mail", "Mail", Urgency::Normal));
        store.set("org.example.Chat", |a| a.enable = false);
        let chat = c.deliver(incoming("org.example.Chat", "Chat", Urgency::Normal));
        let mut back = NotificationCenter::load(&path);
        assert_eq!(
            back.history().iter().map(|n| n.id).collect::<Vec<_>>(),
            [mail]
        );
        assert_eq!(
            back.hidden().iter().map(|n| n.id).collect::<Vec<_>>(),
            [chat]
        );
        // Ids keep moving past the hidden one.
        assert!(back.notify("x", "t", "b", vec![], Urgency::Normal, None) > chat);
        // Enabled while the shell was down: the next policy pass restores.
        store.set("org.example.Chat", |a| a.enable = true);
        back.set_policy(store);
        back.apply_policy();
        assert!(back.history().iter().any(|n| n.id == chat));
    }

    #[test]
    fn lock_screen_follows_live_policy_and_acknowledgement() {
        let (mut c, store) = policed();
        let mail = c.deliver(incoming("org.example.Mail", "Invoice", Urgency::Normal));
        let view = c.lock_screen();
        assert_eq!(view.len(), 1);
        assert_eq!((view[0].newest, view[0].count), (mail, 1));
        assert!(view[0].details.is_none());
        store.set("org.example.Mail", |a| a.details_in_lock_screen = true);
        assert_eq!(
            c.lock_screen()[0].details.as_deref(),
            Some(&[("Invoice".to_owned(), "Invoice body".to_owned())][..])
        );
        store.global.lock().unwrap().show_in_lock_screen = false;
        assert!(c.lock_screen().iter().all(|s| !s.visible));
        store.global.lock().unwrap().show_in_lock_screen = true;
        c.acknowledge(&[mail]);
        assert!(c.lock_screen().iter().all(|s| !s.visible));
    }

    #[test]
    fn app_identity_and_acknowledgement_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(QUEUE_FILE);
        let (mut c, _store) = policed();
        c.set_queue_path(path.clone());
        let a = c.deliver(incoming("org.example.Mail", "A", Urgency::Normal));
        let mut system = incoming("org.example.Mail", "B", Urgency::Normal);
        system.system_scope = true;
        let b = c.deliver(system);
        c.acknowledge(&[a]);
        let back = NotificationCenter::load(&path);
        let by = |id| back.history().iter().find(|n| n.id == id).unwrap();
        assert_eq!(by(b).app_id(), "org.example.Mail");
        assert!(by(a).acknowledged() && !by(b).acknowledged());
        // The privacy scope survives; the sound does not (a restored
        // banner comes back silent).
        assert!(by(b).system_scope() && !by(a).system_scope());
        assert!(by(b).sound().is_empty());
    }

    #[test]
    fn notify_queues_banner_and_history_in_order() {
        let mut c = center();
        let a = c.notify("app", "t1", "b1", vec![], Urgency::Normal, None);
        let b = c.notify("app", "t2", "b2", vec![], Urgency::Low, None);
        assert_eq!((a, b), (1, 2));
        assert_eq!(c.history().len(), 2);
        // GNOME never banners a low-urgency notification; history keeps it.
        assert_eq!(
            c.banners().iter().map(|n| n.id).collect::<Vec<_>>(),
            vec![a]
        );
    }

    #[test]
    fn banner_queue_caps_and_history_prunes() {
        let mut c = center();
        for i in 0..(MAX_BANNERS + 2) {
            c.notify("app", "t", "b", vec![], Urgency::Normal, None);
            let _ = i;
        }
        assert_eq!(c.banners().len(), MAX_BANNERS);
        for _ in 0..(MAX_HISTORY + 5) {
            c.notify("app", "t", "b", vec![], Urgency::Normal, None);
        }
        assert_eq!(c.history().len(), MAX_HISTORY);
        // Pruned ids leave no dangling banners.
        let live: Vec<u64> = c.history().iter().map(|n| n.id).collect();
        assert!(c.banners().iter().all(|n| live.contains(&n.id)));
    }

    #[test]
    fn dnd_gates_banners_but_not_critical_or_history() {
        let mut c = center();
        c.set_dnd(true);
        assert!(c.dnd());
        let a = c.notify("app", "t", "b", vec![], Urgency::Normal, None);
        let b = c.notify("app", "t", "b", vec![], Urgency::Low, None);
        let crit = c.notify("app", "t", "b", vec![], Urgency::Critical, None);
        assert!(c.banners().iter().all(|n| n.id == crit));
        assert_eq!(c.history().len(), 3);
        // Disabling shows nothing retroactively.
        c.set_dnd(false);
        assert_eq!(c.banners().len(), 1);
        let _ = (a, b);
    }

    #[test]
    fn high_urgency_is_held_by_dnd_and_persists() {
        // GNOME's Urgency.HIGH: only CRITICAL breaks through a busy tray.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(QUEUE_FILE);
        let mut c = center();
        c.set_queue_path(path.clone());
        c.set_dnd(true);
        let high = c.notify("Wellbeing", "t", "b", vec![], Urgency::High, None);
        assert!(c.banners().is_empty());
        c.set_dnd(false);
        c.notify("Wellbeing", "t2", "b", vec![], Urgency::High, Some(high));
        assert_eq!(
            c.banners().iter().map(|n| n.id).collect::<Vec<_>>(),
            vec![high]
        );
        let again = NotificationCenter::load(&path);
        let entry = again.history().iter().find(|n| n.id == high).unwrap();
        assert_eq!(entry.urgency, Urgency::High);
    }

    #[test]
    fn unread_count_tracks_the_banner_queue() {
        let mut c = center();
        assert_eq!(c.unread_count(), 0);
        let a = c.notify("app", "t", "b", vec![], Urgency::Normal, None);
        assert_eq!(c.unread_count(), 1);
        c.notify("app", "t", "b", vec![], Urgency::Normal, None);
        assert_eq!(c.unread_count(), 2);
        // Dismissing reads the banner; history keeps the entry.
        c.dismiss(a).unwrap();
        assert_eq!(c.unread_count(), 1);
        assert_eq!(c.history().len(), 2);
        // DND-gated arrivals never queue, so they never read as unread.
        c.set_dnd(true);
        c.notify("app", "t", "b", vec![], Urgency::Normal, None);
        assert_eq!(c.unread_count(), 1);
        assert_eq!(c.history().len(), 3);
        // Critical breaks through DND and counts again.
        c.notify("app", "t", "b", vec![], Urgency::Critical, None);
        assert_eq!(c.unread_count(), 2);
    }

    #[test]
    fn dismiss_and_expand_keep_history() {
        let mut c = center();
        let id = c.notify("app", "t", "b", vec![], Urgency::Normal, None);
        assert!(c.expand(id, true).is_ok());
        assert!(c.banners()[0].expanded);
        assert!(c.dismiss(id).is_ok());
        assert!(c.banners().is_empty());
        assert_eq!(c.history().len(), 1);
        assert_eq!(
            c.dismiss(id + 99),
            Err(NotificationError::UnknownNotification)
        );
        assert_eq!(
            c.expand(id + 99, true),
            Err(NotificationError::UnknownNotification)
        );
    }

    #[test]
    fn actions_replay_guard_like_tokens() {
        let mut c = center();
        let id = c.notify(
            "app",
            "t",
            "b",
            vec![action("open"), action("default")],
            Urgency::Normal,
            None,
        );
        assert_eq!(c.invoke_action(id, "open"), Ok(()));
        // Banner dismissed by the invocation, history kept.
        assert!(c.banners().is_empty());
        assert_eq!(c.history().len(), 1);
        // Replay of the same key fails; the other key still works once.
        assert_eq!(
            c.invoke_action(id, "open"),
            Err(NotificationError::ActionReplayed)
        );
        assert_eq!(c.invoke_action(id, "default"), Ok(()));
        assert_eq!(
            c.invoke_action(id, "nope"),
            Err(NotificationError::UnknownAction)
        );
        assert_eq!(
            c.invoke_action(id + 99, "open"),
            Err(NotificationError::UnknownNotification)
        );
        // The shell removes what was acted on once it is dispatched: no
        // key of it works again.
        c.remove(id);
        assert!(c.history().is_empty());
        assert_eq!(
            c.invoke_action(id, "default"),
            Err(NotificationError::UnknownNotification)
        );
    }

    #[test]
    fn replaces_id_updates_in_place_and_requeues() {
        let mut c = center();
        let id = c.notify("app", "old", "b", vec![], Urgency::Normal, None);
        assert!(c.dismiss(id).is_ok());
        let same = c.notify(
            "app",
            "new",
            "b2",
            vec![action("x")],
            Urgency::Normal,
            Some(id),
        );
        assert_eq!(same, id);
        assert_eq!(c.history().len(), 1);
        assert_eq!(c.history()[0].title, "new");
        assert_eq!(c.banners().len(), 1);
        // Same id, new text: views keyed on ids learn of it here.
        assert_eq!(c.replacements(), 1);
        // Unknown replace ids allocate fresh.
        let fresh = c.notify("app", "t", "b", vec![], Urgency::Normal, Some(999));
        assert_ne!(fresh, 999);
        assert_eq!(c.replacements(), 1);
    }

    #[test]
    fn debug_is_redacted_ids_and_counts_only() {
        let mut c = center();
        let id = c.notify(
            "secret-app",
            "secret title",
            "secret body",
            vec![action("open")],
            Urgency::Critical,
            None,
        );
        let rendered = format!("{:?}", c.history()[0]);
        assert!(rendered.contains(&id.to_string()));
        for secret in [
            "secret-app",
            "secret title",
            "secret body",
            "label-open",
            "open",
        ] {
            assert!(!rendered.contains(secret), "leaked {secret}: {rendered}");
        }
    }

    #[test]
    fn gtk_notifications_keep_their_routing_and_icon_across_a_restart() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(QUEUE_FILE);
        let mut c = NotificationCenter::load(&path);
        let origin = GtkOrigin {
            app_id: "org.example.Notes".into(),
            id: "n1".into(),
            default_action: Some("app.open".into()),
            default_target: Some(vec![1, b'u', 0, 0, 42, 0, 0, 0]),
            buttons: vec![
                GtkButton {
                    action: "app.reply".into(),
                    target: None,
                    reply: true,
                },
                GtkButton {
                    action: "snooze".into(),
                    target: Some(vec![1, b's', 0, 0, 1, 0, 0, 0, b'x', 0]),
                    reply: false,
                },
            ],
        };
        let id = c.deliver(Incoming {
            app: "Notes".into(),
            title: "New".into(),
            actions: vec![action("default"), action(&gtk_button_key(0))],
            desktop_entry: "org.example.Notes".into(),
            image: "mail-unread-symbolic".into(),
            gtk: Some(origin.clone()),
            ..Incoming::default()
        });
        assert_eq!(c.gtk_notification("org.example.Notes", "n1"), Some(id));
        assert_eq!(c.gtk_notification("org.example.Notes", "n2"), None);
        let back = NotificationCenter::load(&path);
        let n = back.history().iter().find(|n| n.id == id).expect("kept");
        assert_eq!(n.gtk(), Some(&origin));
        assert_eq!(n.image(), "mail-unread-symbolic");
        assert_eq!(back.gtk_notification("org.example.Notes", "n1"), Some(id));
        // A freedesktop update of it is a plain notification again.
        let mut c = back;
        c.deliver(Incoming {
            app: "Notes".into(),
            replaces_id: Some(id),
            ..Incoming::default()
        });
        assert_eq!(c.gtk_notification("org.example.Notes", "n1"), None);
    }

    /// A queue file from before reply buttons has no `reply` field.
    #[test]
    fn a_gtk_button_without_a_reply_flag_loads_as_a_plain_one() {
        let mut origin = GtkOrigin {
            app_id: "org.example.Notes".into(),
            id: "n1".into(),
            buttons: vec![GtkButton {
                action: "app.reply".into(),
                target: None,
                reply: true,
            }],
            ..GtkOrigin::default()
        };
        let mut saved = encode_gtk(&origin);
        assert_eq!(decode_gtk(&saved).as_ref(), Some(&origin));
        saved["buttons"][0]
            .as_object_mut()
            .unwrap()
            .remove("reply")
            .expect("the flag is saved");
        origin.buttons[0].reply = false;
        assert_eq!(decode_gtk(&saved), Some(origin));
    }

    fn thread(category: &str, id: &str) -> Option<Thread> {
        Thread::new(category.to_owned(), id.to_owned())
    }

    #[test]
    fn gtk_ids_name_a_conversation_by_their_prefix() {
        for (id, prefix) in [
            ("room-7:42", Some("room-7")),
            ("chat/alice/9", Some("chat/alice")),
            ("chat/alice:9", Some("chat/alice")),
            (":room:4", Some(":room")),
            ("caf\u{e9}:\u{e9}", Some("caf\u{e9}")),
            ("new-mail", None),
            (":4", None),
            ("//4", None),
            ("room:", None),
            ("", None),
        ] {
            assert_eq!(gtk_thread_prefix(id), prefix, "{id:?}");
        }
    }

    #[test]
    fn a_replacement_sets_and_clears_the_conversation() {
        let mut c = center();
        let send = |c: &mut NotificationCenter, replaces_id, thread: Option<Thread>| {
            let id = c.deliver(Incoming {
                app: "Chat".to_owned(),
                replaces_id,
                thread,
                ..Incoming::default()
            });
            let n = c.history().iter().find(|n| n.id == id).expect("filed");
            (id, n.thread().cloned())
        };
        let room = thread("im.received", "room-7");
        let (id, first) = send(&mut c, None, None);
        assert_eq!(first, None);
        assert_eq!(send(&mut c, Some(id), room.clone()), (id, room.clone()));
        assert_eq!(send(&mut c, Some(id), None), (id, None));
        // The shell's own replacement clears it too.
        send(&mut c, Some(id), room);
        c.notify("Chat", "", "", vec![], Urgency::Normal, Some(id));
        assert_eq!(c.history()[0].thread(), None);
    }

    #[test]
    fn an_oversized_conversation_is_dropped_whole() {
        let (fits, long) = ("t".repeat(MAX_NAME_BYTES), "t".repeat(MAX_NAME_BYTES + 1));
        assert!(thread(&fits, &fits).is_some());
        assert_eq!(thread("im", &long), None);
        assert_eq!(thread(&long, "room-7"), None);
        // However it was built, the store keeps none over the bound.
        let mut c = center();
        c.deliver(Incoming {
            thread: Some(Thread {
                category: long,
                id: "room-7".to_owned(),
            }),
            ..Incoming::default()
        });
        assert_eq!(c.history()[0].thread(), None);
    }

    #[test]
    fn conversations_survive_a_restart_and_old_queue_files_have_none() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(QUEUE_FILE);
        let mut c = NotificationCenter::load(&path);
        for thread in [thread("im.received", "room-7"), thread("", "room-7"), None] {
            c.deliver(Incoming {
                app: "Chat".to_owned(),
                thread,
                ..Incoming::default()
            });
        }
        let threads = |c: &NotificationCenter| -> Vec<Option<Thread>> {
            c.history().iter().map(|n| n.thread().cloned()).collect()
        };
        assert_eq!(
            threads(&NotificationCenter::load(&path)),
            [thread("im.received", "room-7"), thread("", "room-7"), None]
        );
        // A file from before conversations, and one edited past the bound.
        let mut doc: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let items = doc["notifications"].as_array_mut().unwrap();
        items[0].as_object_mut().unwrap().remove("thread");
        items[1]["thread"]["id"] = "t".repeat(MAX_NAME_BYTES + 1).into();
        std::fs::write(&path, doc.to_string()).unwrap();
        assert_eq!(
            threads(&NotificationCenter::load(&path)),
            [None, None, None]
        );
    }

    #[test]
    fn queue_roundtrip_preserves_unread_list_and_guards() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(QUEUE_FILE);
        let mut c = center();
        c.set_dnd(true);
        let gated = c.notify("app", "gated", "b", vec![], Urgency::Normal, None);
        assert!(
            c.banners().iter().all(|n| n.id != gated),
            "DND-gated arrival never queues"
        );
        let crit = c.notify(
            "app",
            "loud",
            "boom",
            vec![action("open")],
            Urgency::Critical,
            None,
        );
        c.expand(crit, true).unwrap();
        // A second critical whose key a banner press consumes: the
        // invocation dismisses it from the unread list, but history
        // keeps the consumed key.
        let acted = c.notify(
            "app",
            "acted",
            "b",
            vec![action("open"), action("later")],
            Urgency::Critical,
            None,
        );
        c.invoke_action(acted, "open").unwrap();
        c.save(&path).expect("save");
        // Atomic write: no temp file left behind.
        assert!(
            dir.path()
                .join("notifications.json.tmp")
                .symlink_metadata()
                .is_err(),
            "rename must consume the temp file"
        );

        let again = NotificationCenter::load(&path);
        assert!(again.dnd(), "DND survives the restart");
        assert_eq!(
            again.banners().iter().map(|n| n.id).collect::<Vec<_>>(),
            c.banners().iter().map(|n| n.id).collect::<Vec<_>>(),
            "restart preserves the unread list"
        );
        assert_eq!(again.history().len(), c.history().len());
        let entry = again
            .history()
            .iter()
            .find(|n| n.id == crit)
            .expect("entry");
        assert_eq!(entry.summary(), "loud");
        assert_eq!(entry.body(), "boom");
        assert!(entry.expanded, "expand flag survives");
        assert_eq!(
            entry.pending_actions(),
            vec!["open"],
            "pending key survives"
        );
        assert_eq!(entry.urgency, Urgency::Critical);
        let acted_entry = again
            .history()
            .iter()
            .find(|n| n.id == acted)
            .expect("entry");
        assert_eq!(
            acted_entry.pending_actions(),
            vec!["later"],
            "consumed key stays consumed"
        );
        // Ids keep moving forward: the next file never reuses one.
        let mut again = again;
        let fresh = again.notify("app", "t", "b", vec![], Urgency::Normal, None);
        assert!(fresh > crit, "no id reuse after reload");
    }

    #[test]
    fn queue_mutations_persist_back_to_the_loaded_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(QUEUE_FILE);
        let mut c = center();
        c.set_queue_path(path.clone());
        let id = c.notify("app", "t", "b", vec![], Urgency::Normal, None);
        assert!(path.exists(), "notify writes the queue file");
        c.dismiss(id).unwrap();
        let again = NotificationCenter::load(&path);
        assert!(again.banners().is_empty(), "dismiss reaches the disk queue");
        assert_eq!(again.history().len(), 1, "history still kept");
    }

    #[test]
    fn remove_forgets_one_notification() {
        let mut c = center();
        let a = c.notify("app", "a", "", vec![], Urgency::Normal, None);
        let b = c.notify("app", "b", "", vec![], Urgency::Normal, None);
        c.remove(a);
        assert_eq!(
            c.history().iter().map(|n| n.id).collect::<Vec<_>>(),
            vec![b]
        );
        assert!(c.banners().iter().all(|n| n.id != a), "its banner goes too");
    }

    #[test]
    fn close_takes_an_app_notification_off_the_list_and_the_disk() {
        // GNOME 51's CloseNotification: destroy(SOURCE_CLOSED), so the
        // message list drops it, not just the banner (#1601).
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(QUEUE_FILE);
        let mut c = center();
        c.set_queue_path(path.clone());
        let a = c.notify("app", "a", "", vec![], Urgency::Normal, None);
        let b = c.notify("app", "b", "", vec![], Urgency::Normal, None);
        assert!(c.close(a));
        assert_eq!(
            c.history().iter().map(|n| n.id).collect::<Vec<_>>(),
            vec![b]
        );
        assert!(c.banners().iter().all(|n| n.id != a), "its banner goes too");
        assert_eq!(
            NotificationCenter::load(&path)
                .history()
                .iter()
                .map(|n| n.id)
                .collect::<Vec<_>>(),
            vec![b],
            "the closed notification does not come back after a restart"
        );
        assert!(!c.close(a), "a second close finds nothing");
        assert!(!c.close(9999), "an unknown id is ignored");
        assert_eq!(c.history().len(), 1);
    }

    #[test]
    fn close_reaches_a_disabled_apps_hidden_notification() {
        let (mut c, store) = policed();
        let chat = c.deliver(incoming("org.example.Chat", "Chat", Urgency::Normal));
        store.set("org.example.Chat", |a| a.enable = false);
        c.apply_policy();
        assert_eq!(c.hidden().len(), 1);
        assert!(c.close(chat));
        store.set("org.example.Chat", |a| a.enable = true);
        c.apply_policy();
        assert!(
            c.history().is_empty() && c.hidden().is_empty(),
            "re-enabling the app does not bring a closed notification back"
        );
    }

    #[test]
    fn close_leaves_gtk_notifications_to_their_own_remove() {
        let mut c = center();
        let id = c.deliver(Incoming {
            app: "Notes".into(),
            desktop_entry: "org.example.Notes".into(),
            gtk: Some(GtkOrigin {
                app_id: "org.example.Notes".into(),
                id: "n1".into(),
                default_action: None,
                default_target: None,
                buttons: Vec::new(),
            }),
            ..Incoming::default()
        });
        assert!(!c.close(id), "not a freedesktop notification");
        assert_eq!(c.gtk_notification("org.example.Notes", "n1"), Some(id));
    }

    #[test]
    fn source_and_arrival_survive_a_reload() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(QUEUE_FILE);
        let mut c = center();
        c.set_queue_path(path.clone());
        let id = c.notify("Files", "t", "b", vec![], Urgency::Normal, None);
        c.set_source(id, "folder-symbolic", "org.gnome.Nautilus.desktop");
        let again = NotificationCenter::load(&path);
        let n = &again.history()[0];
        assert_eq!(n.icon(), "folder-symbolic");
        assert_eq!(n.desktop_entry(), "org.gnome.Nautilus", "suffix dropped");
        assert!(n.received() > 1_700_000_000, "arrival time recorded");
    }

    #[test]
    fn queue_load_is_fail_closed() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Missing file starts empty but remembers its path.
        let missing = dir.path().join("nope.json");
        let c = NotificationCenter::load(&missing);
        assert!(c.history().is_empty());
        assert!(c.banners().is_empty());
        assert_eq!(c.queue_path(), Some(missing.as_path()));
        // Corrupt content starts empty.
        let corrupt = dir.path().join(QUEUE_FILE);
        std::fs::write(&corrupt, "{ not json").expect("write corrupt");
        let c = NotificationCenter::load(&corrupt);
        assert!(c.history().is_empty());
        assert!(c.banners().is_empty());
        // Unknown schema versions start empty (never half-read).
        std::fs::write(&corrupt, r#"{"version": 999, "notifications": []}"#).expect("write skewed");
        let c = NotificationCenter::load(&corrupt);
        assert!(c.history().is_empty());
        // Dangling banner ids and oversized queues clamp on load.
        let doc = serde_json::json!({
            "version": 1,
            "next_id": 3,
            "dnd": false,
            "banners": [1, 2, 3, 999],
            "notifications": [
                {"id": 1, "app": "a", "title": "t", "body": "b",
                 "actions": [], "urgency": "normal", "expanded": false, "consumed": []},
                {"id": 2, "app": "a", "title": "t", "body": "b",
                 "actions": [], "urgency": "bogus", "expanded": false, "consumed": []},
                {"id": 0, "app": "a", "title": "t", "body": "b",
                 "actions": [], "urgency": "normal", "expanded": false, "consumed": []},
                {"no-id": true},
            ],
        });
        std::fs::write(&corrupt, serde_json::to_string(&doc).unwrap()).expect("write clamped");
        let c = NotificationCenter::load(&corrupt);
        assert_eq!(c.history().len(), 2, "zero-id and id-less rows skipped");
        assert_eq!(
            c.history()[1].urgency,
            Urgency::Normal,
            "bogus urgency reads normal"
        );
        assert!(
            c.banners().iter().all(|n| n.id == 1 || n.id == 2),
            "dangling banner id 999 dropped"
        );
    }

    #[test]
    fn flood_keeps_ten_thousand_notifies_bounded_and_newest() {
        let mut c = center();
        for _ in 0..10_000 {
            c.notify("app", "t", "b", vec![], Urgency::Normal, None);
        }
        assert_eq!(c.history().len(), MAX_HISTORY, "history stays capped");
        assert_eq!(c.banners().len(), MAX_BANNERS, "banner queue stays capped");
        let ids: Vec<u64> = c.history().iter().map(|n| n.id).collect();
        assert_eq!(
            ids,
            (9951..=10_000).collect::<Vec<_>>(),
            "newest kept in history"
        );
        let queued: Vec<u64> = c.banners().iter().map(|n| n.id).collect();
        assert_eq!(
            queued,
            vec![9951, 9952, 9953],
            "the queue keeps the oldest live arrivals it admitted"
        );
        // A second flood changes nothing about the bounds: flat.
        for _ in 0..10_000 {
            c.notify("app", "t", "b", vec![], Urgency::Normal, None);
        }
        assert_eq!(c.history().len(), MAX_HISTORY);
        assert_eq!(c.banners().len(), MAX_BANNERS);
        let ids: Vec<u64> = c.history().iter().map(|n| n.id).collect();
        assert_eq!(ids, (19951..=20_000).collect::<Vec<_>>());
    }

    #[test]
    fn full_queue_leaves_new_arrivals_in_history_like_gnome() {
        let mut c = center();
        let first: Vec<u64> = (0..MAX_BANNERS)
            .map(|_| c.notify("app", "t", "b", vec![], Urgency::Normal, None))
            .collect();
        // Full, the banner on screen included: the next waits in history.
        let skipped = c.notify("app", "t", "b", vec![], Urgency::Normal, None);
        let queued = |c: &NotificationCenter| c.banners().iter().map(|n| n.id).collect::<Vec<_>>();
        assert_eq!(queued(&c), first, "the banner on screen never makes way");
        assert_eq!(c.history().len(), MAX_BANNERS + 1);
        // A critical one always queues.
        let alarm = c.notify("app", "t", "b", vec![], Urgency::Critical, None);
        assert_eq!(queued(&c).last(), Some(&alarm));
        // Room again: the next arrival takes it, never the skipped one.
        c.dismiss(first[0]).unwrap();
        c.dismiss(first[1]).unwrap();
        let next = c.notify("app", "t", "b", vec![], Urgency::Normal, None);
        assert_eq!(queued(&c), vec![first[2], alarm, next]);
        assert!(!queued(&c).contains(&skipped));
    }

    #[test]
    fn center_never_touches_window_selection() {
        use crate::model::ShellModel;
        let mut model = ShellModel::new();
        model.apply_window_list(
            vec![
                crate::model::WindowEntry::new(1, "a", true),
                crate::model::WindowEntry::new(2, "b", false),
            ],
            vec![0],
        );
        let mut c = center();
        let id = c.notify(
            "app",
            "t",
            "b",
            vec![action("open")],
            Urgency::Critical,
            None,
        );
        let _ = c.expand(id, true);
        let _ = c.invoke_action(id, "open");
        let _ = c.dismiss(id);
        c.set_dnd(true);
        // No banner, action, dismiss, or DND path selects anything.
        assert_eq!(model.selected(), Some(1));
    }

    #[test]
    fn a_senders_oversized_fields_are_bounded_before_they_are_kept() {
        let mut c = center();
        let mut actions: Vec<NotificationAction> = (0..MAX_ACTIONS + 1)
            .map(|i| NotificationAction {
                id: format!("key-{i}"),
                label: "l".repeat(MAX_TEXT_BYTES + 1),
            })
            .collect();
        actions.insert(
            0,
            NotificationAction {
                id: "k".repeat(MAX_NAME_BYTES + 1),
                label: "a key too long to keep".to_owned(),
            },
        );
        let id = c.deliver(Incoming {
            app: "a".repeat(MAX_TEXT_BYTES + 1),
            // The cut would fall inside the last two-byte character.
            title: format!("t{}", "\u{e9}".repeat(MAX_TEXT_BYTES)),
            body: "b".repeat(MAX_BODY_BYTES + 1),
            icon: "i".repeat(MAX_NAME_BYTES + 1),
            desktop_entry: "d".repeat(MAX_NAME_BYTES + 1),
            sound: Sound {
                name: "n".repeat(MAX_NAME_BYTES + 1),
                file: "f".repeat(MAX_NAME_BYTES + 1),
            },
            actions,
            ..Incoming::default()
        });
        let n = &c.history()[0];
        assert_eq!(n.id, id);
        assert_eq!(n.app().len(), MAX_TEXT_BYTES);
        assert_eq!(n.summary().len(), MAX_TEXT_BYTES - 1, "whole characters");
        assert_eq!(n.body().len(), MAX_BODY_BYTES);
        assert_eq!(n.icon(), "", "a cut path would name another file");
        assert_eq!(n.desktop_entry(), "");
        assert!(n.sound().is_empty());
        assert_eq!(n.actions().len(), MAX_ACTIONS);
        assert_eq!(n.actions()[0].id, "key-0", "the oversized key is dropped");
        assert!(n.actions().iter().all(|a| a.label.len() == MAX_TEXT_BYTES));
        // What fits is kept as sent.
        let id = c.deliver(incoming("org.example.Mail", "Hello", Urgency::Normal));
        let n = c.history().iter().find(|n| n.id == id).expect("filed");
        assert_eq!(
            (n.summary(), n.body(), n.desktop_entry()),
            ("Hello", "Hello body", "org.example.Mail")
        );
    }

    #[test]
    fn the_shells_own_notices_are_bounded_too() {
        let mut c = center();
        let id = c.notify(
            "app",
            &"t".repeat(MAX_TEXT_BYTES + 1),
            &"b".repeat(MAX_BODY_BYTES + 1),
            vec![],
            Urgency::Normal,
            None,
        );
        let again = c.notify(
            &"a".repeat(MAX_TEXT_BYTES + 1),
            "t",
            &"b".repeat(MAX_BODY_BYTES + 1),
            vec![],
            Urgency::Normal,
            Some(id),
        );
        assert_eq!(again, id);
        let n = &c.history()[0];
        assert_eq!(
            (n.app().len(), n.summary(), n.body().len()),
            (MAX_TEXT_BYTES, "t", MAX_BODY_BYTES)
        );
    }

    #[test]
    fn a_queue_file_from_before_the_bounds_loads_bounded() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(QUEUE_FILE);
        let long_key = "k".repeat(MAX_NAME_BYTES + 1);
        let doc = serde_json::json!({
            "version": 1,
            "next_id": 1,
            "dnd": false,
            "banners": [1],
            "notifications": [{
                "id": 1,
                "app": "a".repeat(MAX_TEXT_BYTES + 1),
                "title": "t".repeat(MAX_TEXT_BYTES + 1),
                "body": "b".repeat(MAX_BODY_BYTES + 1),
                "icon": "i".repeat(MAX_NAME_BYTES + 1),
                "desktop_entry": "d".repeat(MAX_NAME_BYTES + 1),
                "app_id": "p".repeat(MAX_NAME_BYTES + 1),
                "actions": [
                    {"id": long_key, "label": "dropped"},
                    {"id": "open", "label": "l".repeat(MAX_TEXT_BYTES + 1)},
                ],
                "urgency": "normal",
                "expanded": false,
                "consumed": [long_key, "open", "never-an-action"],
            }],
        });
        std::fs::write(&path, serde_json::to_string(&doc).unwrap()).expect("write");
        let mut c = NotificationCenter::load(&path);
        let n = &c.history()[0];
        assert_eq!(n.app().len(), MAX_TEXT_BYTES);
        assert_eq!(n.summary().len(), MAX_TEXT_BYTES);
        assert_eq!(n.body().len(), MAX_BODY_BYTES);
        assert_eq!((n.icon(), n.desktop_entry(), n.app_id()), ("", "", ""));
        assert_eq!(n.actions().len(), 1);
        assert_eq!(n.actions()[0].label.len(), MAX_TEXT_BYTES);
        assert_eq!(
            c.invoke_action(1, "open"),
            Err(NotificationError::ActionReplayed),
            "a kept action's replay guard survives"
        );
        // The next save writes the bounded queue back.
        c.set_dnd(true);
        let saved = std::fs::metadata(&path).expect("saved").len();
        assert!(saved < 2 * MAX_BODY_BYTES as u64, "{saved} bytes");
    }

    #[test]
    fn a_sender_cannot_rewrite_a_notice_the_shell_filed() {
        let mut c = center();
        let own = c.notify(
            "Wellbeing",
            "Time for a break",
            "",
            vec![action("take")],
            Urgency::Normal,
            None,
        );
        let sent = c.deliver(Incoming {
            app: "Sender".to_owned(),
            title: "Claim your prize".to_owned(),
            actions: vec![action("take")],
            replaces_id: Some(own),
            ..Incoming::default()
        });
        assert_ne!(sent, own, "filed as a new notification");
        assert_eq!(c.replacements(), 0);
        let kept = c.history().iter().find(|n| n.id == own).expect("kept");
        assert_eq!(
            (kept.app(), kept.summary()),
            ("Wellbeing", "Time for a break")
        );
        // A sender still updates what it sent, and the shell its own.
        let again = c.deliver(Incoming {
            app: "Sender".to_owned(),
            title: "Second".to_owned(),
            replaces_id: Some(sent),
            ..Incoming::default()
        });
        assert_eq!(again, sent);
        let updated = c.notify(
            "Wellbeing",
            "Break over",
            "",
            vec![],
            Urgency::Normal,
            Some(own),
        );
        assert_eq!(updated, own);
        assert_eq!(c.replacements(), 2);
        assert_eq!(c.history().len(), 2);
    }

    /// The shell's callbacks end with it: after a restart its notices are
    /// still known as its own, so no card offers a button that does nothing.
    #[test]
    fn a_restart_remembers_which_notices_are_the_shells() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("queue.json");
        let mut c = center();
        let own = c.notify(
            "Shell",
            "Own",
            "",
            vec![action("undo")],
            Urgency::Normal,
            None,
        );
        let sent = c.deliver(Incoming {
            app: "Sender".to_owned(),
            title: "Sent".to_owned(),
            actions: vec![action("open")],
            ..Incoming::default()
        });
        c.save(&path).expect("saved");
        let back = NotificationCenter::load(&path);
        let owned = |id: u64| {
            let n = back.history().iter().find(|n| n.id == id);
            n.expect("kept").shell_owned()
        };
        assert_eq!((owned(own), owned(sent)), (true, false));
    }

    /// messageTray.js returns before `destroy()` for a resident
    /// notification: its actions work again and again, also after a
    /// restart, until the sender updates it to be an ordinary one.
    #[test]
    fn a_resident_notifications_actions_are_not_spent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("queue.json");
        let mut c = center();
        let player = |resident, replaces_id| Incoming {
            app: "Player".to_owned(),
            title: "Song".to_owned(),
            actions: vec![action("next")],
            resident,
            replaces_id,
            ..Incoming::default()
        };
        let id = c.deliver(player(true, None));
        for _ in 0..2 {
            assert_eq!(c.invoke_action(id, "next"), Ok(()));
            assert_eq!(c.banners().len(), 1, "its banner stays");
        }
        assert_eq!(
            c.invoke_action(id, "nope"),
            Err(NotificationError::UnknownAction)
        );
        c.save(&path).expect("saved");
        let mut c = NotificationCenter::load(&path);
        assert!(c.history()[0].resident());
        assert_eq!(c.history()[0].pending_actions(), ["next"]);
        assert_eq!(c.deliver(player(false, Some(id))), id);
        assert_eq!(c.invoke_action(id, "next"), Ok(()));
        assert!(c.banners().is_empty());
        assert_eq!(
            c.invoke_action(id, "next"),
            Err(NotificationError::ActionReplayed)
        );
    }

    #[test]
    fn only_a_senders_marked_up_body_is_read_as_markup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(QUEUE_FILE);
        let mut c = center();
        c.set_queue_path(path.clone());
        let body = "<b>Ada</b> &amp; co";
        let sent = Incoming {
            app: "Chat".to_owned(),
            body: body.to_owned(),
            markup: true,
            ..Incoming::default()
        };
        let marked = c.deliver(sent.clone());
        // A GTK notification's body, and a window title in the shell's own.
        let plain = c.deliver(Incoming {
            markup: false,
            ..sent.clone()
        });
        let own = c.notify("Windows", "", body, vec![], Urgency::Normal, None);
        let drawn = |c: &NotificationCenter, id: u64| {
            let n = c.history().iter().find(|n| n.id == id).expect("filed");
            (n.body_pango(), n.body_text())
        };
        let interpreted = ("<b>Ada</b> &amp; co".to_owned(), "Ada & co".to_owned());
        let literal = (
            "&lt;b&gt;Ada&lt;/b&gt; &amp;amp; co".to_owned(),
            body.to_owned(),
        );
        // Kept across a restart.
        for c in [&c, &NotificationCenter::load(&path)] {
            assert_eq!(drawn(c, marked), interpreted);
            assert_eq!(drawn(c, plain), literal);
            assert_eq!(drawn(c, own), literal);
        }
        // An update brings its own kind of body.
        c.deliver(Incoming {
            replaces_id: Some(plain),
            ..sent
        });
        assert_eq!(drawn(&c, plain), interpreted);
        c.retext(plain, "", body);
        assert_eq!(drawn(&c, plain), literal);
    }

    #[test]
    fn an_oversized_marked_up_body_is_cut_then_sanitized() {
        let mut c = center();
        c.deliver(Incoming {
            body: format!("<b>a</b><i>{}</i>", "b".repeat(MAX_BODY_BYTES)),
            markup: true,
            ..Incoming::default()
        });
        let n = &c.history()[0];
        assert_eq!(n.body().len(), MAX_BODY_BYTES);
        // The cut took `</i>`, so `<i>` is unbalanced.
        assert!(n.body_pango().starts_with("<b>a</b>&lt;i&gt;bbb"));
        assert_eq!(n.body_text().len(), MAX_BODY_BYTES - "<b></b>".len());
    }

    #[test]
    fn gtk_origin_bounds_apply_on_deliver_and_on_load() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(QUEUE_FILE);
        let mut c = center();
        c.set_queue_path(path.clone());
        let big_target = vec![0xabu8; MAX_NAME_BYTES + 1];
        let buttons = (0..MAX_ACTIONS + 4)
            .map(|i| GtkButton {
                reply: false,
                action: if i == 0 {
                    "x".repeat(MAX_NAME_BYTES + 1)
                } else {
                    format!("app.b{i}")
                },
                target: if i == 1 {
                    Some(big_target.clone())
                } else {
                    Some(vec![1, 2, 3])
                },
            })
            .collect();
        c.deliver(Incoming {
            app: "Notes".to_owned(),
            title: "T".to_owned(),
            gtk: Some(GtkOrigin {
                app_id: "a".repeat(MAX_NAME_BYTES + 1),
                id: "i".repeat(MAX_NAME_BYTES + 1),
                default_action: Some("d".repeat(MAX_NAME_BYTES + 1)),
                default_target: Some(big_target.clone()),
                buttons,
            }),
            ..Incoming::default()
        });
        let gtk = c.history()[0].gtk().expect("gtk");
        assert!(gtk.app_id.is_empty());
        assert!(gtk.id.is_empty());
        assert_eq!(gtk.default_action, None);
        assert_eq!(gtk.default_target, None);
        assert_eq!(gtk.buttons.len(), MAX_ACTIONS);
        assert!(gtk.buttons[0].action.is_empty());
        assert_eq!(gtk.buttons[0].target, None);
        assert_eq!(gtk.buttons[1].target, None);
        assert_eq!(gtk.buttons[2].target, Some(vec![1, 2, 3]));

        // Also enforce on load from an unbounded queue file.
        let huge_hex = "ab".repeat(MAX_NAME_BYTES + 1);
        let buttons_json: Vec<_> = (0..MAX_ACTIONS + 4)
            .map(|i| {
                serde_json::json!({
                    "action": if i == 0 { "x".repeat(MAX_NAME_BYTES + 1) } else { format!("app.b{i}") },
                    "target": if i == 1 { serde_json::Value::String(huge_hex.clone()) } else { serde_json::Value::String("0102".to_owned()) },
                })
            })
            .collect();
        let doc = serde_json::json!({
            "version": 1,
            "next_id": 1,
            "dnd": false,
            "banners": [],
            "notifications": [{
                "id": 1,
                "app": "Notes",
                "title": "T",
                "body": "",
                "actions": [],
                "urgency": "normal",
                "gtk": {
                    "app_id": "a".repeat(MAX_NAME_BYTES + 1),
                    "id": "i".repeat(MAX_NAME_BYTES + 1),
                    "default_action": "d".repeat(MAX_NAME_BYTES + 1),
                    "default_target": huge_hex,
                    "buttons": buttons_json,
                }
            }]
        });
        std::fs::write(&path, serde_json::to_string(&doc).unwrap()).unwrap();
        let loaded = NotificationCenter::load(&path);
        let gtk = loaded.history()[0].gtk().expect("loaded gtk");
        assert!(gtk.app_id.is_empty());
        assert!(gtk.id.is_empty());
        assert_eq!(gtk.default_action, None);
        assert_eq!(gtk.default_target, None);
        assert_eq!(gtk.buttons.len(), MAX_ACTIONS);
        assert!(gtk.buttons[0].action.is_empty());
        assert_eq!(gtk.buttons[1].target, None);
    }

    #[test]
    fn runtime_bytes_icon_is_removed_with_last_notice() {
        let dir = tempfile::tempdir().expect("tempdir");
        let icon_dir = dir.path().join("notification-icons");
        std::fs::create_dir_all(&icon_dir).unwrap();
        let shared = icon_dir.join("0123456789abcdef-4");
        let extra = dir.path().join("user-file.png");
        std::fs::write(&shared, b"icon").unwrap();
        std::fs::write(&extra, b"keep").unwrap();

        let mut c = center();
        c.icon_dir_override = Some(icon_dir.clone());
        let first = c.deliver(Incoming {
            app: "Notes".to_owned(),
            title: "One".to_owned(),
            image: shared.to_str().unwrap().to_owned(),
            ..Incoming::default()
        });
        let second = c.deliver(Incoming {
            app: "Notes".to_owned(),
            title: "Two".to_owned(),
            image: shared.to_str().unwrap().to_owned(),
            ..Incoming::default()
        });
        let outside = c.deliver(Incoming {
            app: "Notes".to_owned(),
            title: "Outside".to_owned(),
            image: extra.to_str().unwrap().to_owned(),
            ..Incoming::default()
        });
        c.remove(first);
        assert!(shared.exists(), "still used by second");
        c.remove(second);
        assert!(!shared.exists(), "removed with last notice");
        c.remove(outside);
        assert!(extra.exists(), "files outside icon_dir are never deleted");

        // Pruning past MAX_HISTORY also removes an icon file.
        let pruned_icon = icon_dir.join("fedcba9876543210-4");
        std::fs::write(&pruned_icon, b"old!").unwrap();
        c.deliver(Incoming {
            app: "Notes".to_owned(),
            title: "Old".to_owned(),
            image: pruned_icon.to_str().unwrap().to_owned(),
            ..Incoming::default()
        });
        for i in 0..MAX_HISTORY {
            c.deliver(Incoming {
                app: "Notes".to_owned(),
                title: format!("New {i}"),
                ..Incoming::default()
            });
        }
        assert!(!pruned_icon.exists(), "removed when pruned from history");

        // A new notice with the icon of the one it pushes out keeps the file.
        c.clear_history();
        let icon = icon_dir.join("00000000000000aa-4");
        std::fs::write(&icon, b"same").unwrap();
        for image in [icon.to_str().unwrap()]
            .into_iter()
            .chain(std::iter::repeat_n("", MAX_HISTORY - 1))
            .chain([icon.to_str().unwrap()])
        {
            c.deliver(Incoming {
                app: "Notes".to_owned(),
                title: "Full".to_owned(),
                image: image.to_owned(),
                ..Incoming::default()
            });
        }
        assert_eq!(c.history().back().unwrap().image(), icon.to_str().unwrap());
        assert!(icon.exists(), "the newest notice still shows it");
    }

    #[test]
    fn sender_pid_is_runtime_only_and_preserved_on_replace() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(QUEUE_FILE);
        let mut c = center();
        c.set_queue_path(path.clone());

        let first = c.deliver(Incoming {
            app: "Sender".to_owned(),
            title: "First".to_owned(),
            sender_pid: Some(4242),
            ..Incoming::default()
        });
        assert_eq!(
            c.history()
                .iter()
                .find(|n| n.id == first)
                .unwrap()
                .sender_pid(),
            Some(4242)
        );

        let replaced = c.deliver(Incoming {
            app: "Sender".to_owned(),
            title: "Updated".to_owned(),
            replaces_id: Some(first),
            sender_pid: Some(5353),
            ..Incoming::default()
        });
        assert_eq!(replaced, first);
        assert_eq!(
            c.history()
                .iter()
                .find(|n| n.id == first)
                .unwrap()
                .sender_pid(),
            Some(4242)
        );

        let failed_lookup = c.deliver(Incoming {
            app: "Sender".to_owned(),
            title: "Lookup failed".to_owned(),
            replaces_id: Some(first),
            sender_pid: None,
            ..Incoming::default()
        });
        assert_eq!(failed_lookup, first);
        assert_eq!(
            c.history()
                .iter()
                .find(|n| n.id == first)
                .unwrap()
                .sender_pid(),
            Some(4242)
        );

        let shell_own = c.notify("Shell", "Own", "", Vec::new(), Urgency::Normal, None);
        let shell_app = c.notify_for_app("org.example.App", "App", "", "ForApp", "", Vec::new());
        assert_eq!(
            c.history()
                .iter()
                .find(|n| n.id == shell_own)
                .unwrap()
                .sender_pid(),
            None
        );
        assert_eq!(
            c.history()
                .iter()
                .find(|n| n.id == shell_app)
                .unwrap()
                .sender_pid(),
            None
        );

        let mut loaded = NotificationCenter::load(&path);
        assert_eq!(
            loaded
                .history()
                .iter()
                .find(|n| n.id == first)
                .unwrap()
                .sender_pid(),
            None
        );
        let saved = std::fs::read_to_string(&path).expect("queue file");
        assert!(!saved.contains("sender_pid"));

        loaded.deliver(Incoming {
            app: "Sender".to_owned(),
            title: "After restart".to_owned(),
            replaces_id: Some(first),
            sender_pid: Some(6464),
            ..Incoming::default()
        });
        assert_eq!(
            loaded
                .history()
                .iter()
                .find(|n| n.id == first)
                .unwrap()
                .sender_pid(),
            Some(6464)
        );
    }
}
