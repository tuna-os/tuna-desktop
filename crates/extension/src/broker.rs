//! The broker's per-extension session: the capability and resource
//! policy every request passes before the shell draws anything.
//!
//! Pure state, no I/O: the shell feeds it frames and a clock and acts
//! on the [`Outcome`]s. A [`Fault`] ends the connection and counts as
//! one failure against the extension's restart budget
//! ([`crate::supervisor`]). A refusal that an honest extension can hit
//! (a revoked grant, a full quota, an over-long label, a
//! notification flood, an unknown request from a newer API) is a
//! [`Outcome::Reply`] with [`Event::Denied`] and nothing else changes.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use crate::capability::Capability;
use crate::decoration::{Anchor, Badge, Tone};
use crate::limits::{self, *};
use crate::manifest::Manifest;
use crate::protocol::{
    decode_request, DecodeError, Event, IconTone, IndicatorArea, MenuItem, MenuItemKind,
    NotifyAction, PanelPlacement, Request, SearchResult, SecretText, FEATURES,
};
use crate::system_status::{Readings, Subscriptions, Topic};
use crate::API_VERSION;

/// What the shell draws for one contribution.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Contribution {
    Indicator {
        icon: String,
        label: String,
        tooltip: String,
        area: IndicatorArea,
        tone: IconTone,
    },
    PanelMenu {
        icon: String,
        label: String,
        tooltip: String,
        items: Vec<MenuItem>,
        /// Where it goes; `None` is with the other extension items.
        placement: Option<PanelPlacement>,
        tone: IconTone,
    },
    Toggle {
        title: String,
        subtitle: String,
        icon: String,
        active: bool,
        menu_title: String,
        items: Vec<MenuItem>,
        tone: IconTone,
    },
    /// A tone and badge on a shell-owned control. Which extension's
    /// decoration is drawn is the shell's call ([`crate::decoration::resolve`]).
    Decoration {
        anchor: Anchor,
        tone: Tone,
        badge: Option<Badge>,
    },
}

impl Contribution {
    pub fn capability(&self) -> Capability {
        match self {
            Contribution::Indicator { .. } => Capability::AddIndicator,
            Contribution::PanelMenu { .. } => Capability::AddPanelMenu,
            Contribution::Toggle { .. } => Capability::AddQuickSettingsToggle,
            Contribution::Decoration { .. } => Capability::DecorateShell,
        }
    }

    /// Whether `item` names an activatable row of this contribution's
    /// menu: the shell reports only rows the extension drew.
    pub fn has_item(&self, item: &str) -> bool {
        self.item(item).is_some()
    }

    /// The activatable row `item`, if this contribution's menu has it.
    pub fn item(&self, item: &str) -> Option<&MenuItem> {
        self.items().iter().find(|i| {
            i.id == item
                && i.sensitive
                && !matches!(
                    i.kind,
                    MenuItemKind::Header
                        | MenuItemKind::Separator
                        | MenuItemKind::Submenu
                        | MenuItemKind::Gauge
                        | MenuItemKind::Progress
                )
        })
    }

    fn items(&self) -> &[MenuItem] {
        match self {
            Contribution::PanelMenu { items, .. } | Contribution::Toggle { items, .. } => items,
            Contribution::Indicator { .. } | Contribution::Decoration { .. } => &[],
        }
    }

    fn items_mut(&mut self) -> &mut [MenuItem] {
        match self {
            Contribution::PanelMenu { items, .. } | Contribution::Toggle { items, .. } => items,
            Contribution::Indicator { .. } | Contribution::Decoration { .. } => &mut [],
        }
    }
}

/// What the shell must do after one frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing visible changed.
    Nothing,
    /// Hello accepted: send this welcome.
    Welcome(Event),
    /// Draw or update the contribution under this key.
    Upsert(String),
    /// Remove the contribution under this key.
    Removed(String),
    /// Show a notification from this extension.
    Notify {
        title: String,
        body: String,
        icon: String,
        id: String,
        actions: Vec<NotifyAction>,
    },
    /// A topic was subscribed: send what [`Session::status_due`] owes.
    Subscribed,
    /// The rows for the search in progress: show them.
    SearchResults(Vec<SearchResult>),
    /// Put this on the clipboard as a secret.
    CopySecret(SecretText),
    /// Send this event back (a refusal).
    Reply(Event),
}

/// Why the connection is closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    Malformed(String),
    FrameTooLarge,
    /// Anything before hello, or a second hello.
    NotHello(&'static str),
    WrongId(String),
    UnsupportedApi(u32),
    /// A capability the manifest never declared.
    Undeclared(Capability),
    Flood,
    MissedHeartbeat,
    HelloTimeout,
    /// The process exited or the socket closed.
    Exited(String),
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // Display text reaches the Extensions window and a shell
            // notification (#1656): it never repeats bytes the process
            // sent. The payloads stay for logs through `Debug`.
            Fault::Malformed(_) => write!(f, "sent a malformed message"),
            Fault::FrameTooLarge => write!(f, "sent a message over {MAX_FRAME} bytes"),
            Fault::NotHello(got) => write!(f, "sent `{got}` out of order"),
            Fault::WrongId(_) => write!(f, "introduced itself as a different extension"),
            Fault::UnsupportedApi(api) => write!(f, "speaks extension API {api}"),
            Fault::Undeclared(cap) => {
                write!(f, "used `{cap}`, which its manifest does not declare")
            }
            Fault::Flood => write!(f, "sent too many messages"),
            Fault::MissedHeartbeat => write!(f, "stopped responding"),
            Fault::HelloTimeout => write!(f, "did not start in time"),
            Fault::Exited(why) => write!(f, "stopped ({why})"),
        }
    }
}

/// A token bucket.
#[derive(Debug, Clone)]
struct Bucket {
    tokens: f64,
    burst: f64,
    per_second: f64,
    last: Instant,
}

impl Bucket {
    fn new(burst: f64, per_second: f64, now: Instant) -> Self {
        Self {
            tokens: burst,
            burst,
            per_second,
            last: now,
        }
    }

    fn take(&mut self, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        self.tokens = (self.tokens + elapsed * self.per_second).min(self.burst);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// The search the extension was last sent.
#[derive(Debug)]
struct Search {
    serial: u64,
    /// The ids of the rows it answered with; `None` until it answers.
    rows: Option<BTreeSet<String>>,
}

/// The words of `query` after `prefix`, when it starts with it and says
/// anything more. A query past [`MAX_TEXT`] is not a search for a name
/// and yields nothing. This is the one matcher: [`Session::search`] decides
/// with it what an extension is sent, and a shell with a stand-alone broker
/// which extensions a query is sent to at all.
pub fn search_terms(prefix: &str, query: &str) -> Option<Vec<String>> {
    let head = query.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) || query.len() > MAX_TEXT {
        return None;
    }
    let terms: Vec<String> = query[prefix.len()..]
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    (!terms.is_empty()).then_some(terms)
}

/// One extension's connection, from hello to close.
#[derive(Debug)]
pub struct Session {
    id: String,
    declared: BTreeSet<Capability>,
    granted: BTreeSet<Capability>,
    welcomed: bool,
    contributions: BTreeMap<String, Contribution>,
    rate: Bucket,
    notify: Bucket,
    /// Notification ids with the actions sent on them, oldest first.
    notices: Vec<(String, BTreeSet<String>)>,
    ping_serial: u64,
    awaiting_pong: Option<u64>,
    /// Something but a ping or its pong passed since the last ping.
    busy: Cell<bool>,
    pinged: Option<Instant>,
    subscriptions: Subscriptions,
    search_prefix: Option<String>,
    search_serial: u64,
    search: Option<Search>,
    /// When the user last chose something of this extension's, until a
    /// secret is copied for it.
    chosen: Cell<Option<Instant>>,
}

impl Session {
    /// A new connection for `manifest` with its declared capabilities
    /// minus `revoked`.
    pub fn new(manifest: &Manifest, revoked: &BTreeSet<Capability>, now: Instant) -> Self {
        let declared = manifest.capabilities.clone();
        let granted = declared.difference(revoked).copied().collect();
        Self {
            id: manifest.id.clone(),
            declared,
            granted,
            welcomed: false,
            contributions: BTreeMap::new(),
            rate: Bucket::new(RATE_BURST, RATE_PER_SECOND, now),
            notify: Bucket::new(NOTIFY_BURST, 1.0 / NOTIFY_EVERY_SECONDS, now),
            notices: Vec::new(),
            ping_serial: 0,
            awaiting_pong: None,
            busy: Cell::new(true),
            pinged: None,
            subscriptions: Subscriptions::default(),
            search_prefix: manifest.search_prefix.clone(),
            search_serial: 0,
            search: None,
            chosen: Cell::new(None),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn welcomed(&self) -> bool {
        self.welcomed
    }

    pub fn granted(&self) -> &BTreeSet<Capability> {
        &self.granted
    }

    /// Whether the shell should hide this extension's superseded tray
    /// items now.
    pub fn supersedes_tray(&self) -> bool {
        self.welcomed && self.granted.contains(&Capability::SupersedeTrayItems)
    }

    pub fn contributions(&self) -> &BTreeMap<String, Contribution> {
        &self.contributions
    }

    pub fn contribution(&self, key: &str) -> Option<&Contribution> {
        self.contributions.get(key)
    }

    /// Handle one received frame.
    pub fn handle_frame(&mut self, frame: &[u8], now: Instant) -> Result<Outcome, Fault> {
        if frame.len() > MAX_FRAME {
            return Err(Fault::FrameTooLarge);
        }
        if !self.rate.take(now) {
            return Err(Fault::Flood);
        }
        let request = match decode_request(frame) {
            Ok(request) => request,
            Err(DecodeError::Unknown(kind)) if self.welcomed => {
                return Ok(deny(&kind, "not supported by this shell"))
            }
            Err(DecodeError::Unknown(kind)) => return Err(Fault::Malformed(kind)),
            Err(DecodeError::Malformed(why)) => return Err(Fault::Malformed(why)),
        };
        self.handle(request, now)
    }

    fn handle(&mut self, request: Request, now: Instant) -> Result<Outcome, Fault> {
        if !self.welcomed {
            return match request {
                Request::Hello { api, id } => {
                    if api != API_VERSION {
                        return Err(Fault::UnsupportedApi(api));
                    }
                    if id != self.id {
                        return Err(Fault::WrongId(id));
                    }
                    self.welcomed = true;
                    Ok(Outcome::Welcome(Event::Welcome {
                        api: API_VERSION,
                        granted: self.granted.iter().copied().collect(),
                        features: FEATURES.iter().map(|f| f.to_string()).collect(),
                    }))
                }
                other => Err(Fault::NotHello(other.kind())),
            };
        }
        if let Some(cap) = request.capability() {
            if !self.declared.contains(&cap) {
                return Err(Fault::Undeclared(cap));
            }
            if !self.granted.contains(&cap) {
                return Ok(deny(request.kind(), &format!("`{cap}` was revoked")));
            }
        }
        let kind = request.kind();
        if !matches!(request, Request::Pong { .. }) {
            self.busy.set(true);
        }
        match request {
            Request::Hello { .. } => Err(Fault::NotHello("hello")),
            Request::Pong { serial } => {
                if self.awaiting_pong == Some(serial) {
                    self.awaiting_pong = None;
                }
                Ok(Outcome::Nothing)
            }
            Request::Subscribe { topic } => Ok(match Topic::parse(&topic) {
                Some(topic) => {
                    self.subscriptions.add(topic);
                    Outcome::Subscribed
                }
                None => deny(kind, "unknown topic"),
            }),
            Request::Unsubscribe { topic } => Ok(match Topic::parse(&topic) {
                Some(topic) => {
                    self.subscriptions.remove(topic);
                    Outcome::Nothing
                }
                None => deny(kind, "unknown topic"),
            }),
            Request::SearchResults { serial, results } => {
                if let Err(why) = check_search_results(&results) {
                    return Ok(deny(kind, &why));
                }
                // An answer to an older search, or a second one, is an
                // honest race: dropped, not refused.
                Ok(match self.search.as_mut() {
                    Some(search) if search.serial == serial && search.rows.is_none() => {
                        search.rows = Some(results.iter().map(|r| r.id.clone()).collect());
                        Outcome::SearchResults(results)
                    }
                    _ => Outcome::Nothing,
                })
            }
            Request::CopySecret { text } => {
                if text.0.is_empty() || text.0.len() > MAX_SECRET || text.0.contains('\0') {
                    return Ok(deny(kind, "not a text the clipboard takes"));
                }
                // Each choice is good for one copy, so the clipboard never
                // changes under the user.
                let chosen = self.chosen.take();
                Ok(
                    if chosen.is_some_and(|at| {
                        now.saturating_duration_since(at) <= Duration::from_secs(CHOICE_SECONDS)
                    }) {
                        Outcome::CopySecret(text)
                    } else {
                        deny(kind, "the user chose nothing to copy")
                    },
                )
            }
            Request::Remove { key } => Ok(if self.contributions.remove(&key).is_some() {
                Outcome::Removed(key)
            } else {
                Outcome::Nothing
            }),
            Request::Notify {
                title,
                body,
                icon,
                id,
                actions,
            } => {
                if let Err(why) = check_notification(&title, &body, &icon, &id, &actions) {
                    return Ok(deny(kind, &why));
                }
                if !self.notify.take(now) {
                    return Ok(deny(kind, "too many notifications"));
                }
                self.remember_actions(&id, &actions);
                Ok(Outcome::Notify {
                    title,
                    body,
                    icon,
                    id,
                    actions,
                })
            }
            Request::SetIndicator {
                key,
                icon,
                label,
                tooltip,
                area,
                tone,
            } => self.upsert(
                kind,
                key,
                Contribution::Indicator {
                    icon,
                    label,
                    tooltip,
                    area,
                    tone,
                },
            ),
            Request::SetPanelMenu {
                key,
                icon,
                label,
                tooltip,
                items,
                placement,
                tone,
            } => self.upsert(
                kind,
                key,
                Contribution::PanelMenu {
                    icon,
                    label,
                    tooltip,
                    items,
                    placement,
                    tone,
                },
            ),
            Request::SetToggle {
                key,
                title,
                subtitle,
                icon,
                active,
                menu_title,
                items,
                tone,
            } => self.upsert(
                kind,
                key,
                Contribution::Toggle {
                    title,
                    subtitle,
                    icon,
                    active,
                    menu_title,
                    items,
                    tone,
                },
            ),
            Request::SetDecoration {
                key,
                anchor,
                tone,
                badge,
            } => {
                let Some(anchor) = Anchor::parse(&anchor) else {
                    return Ok(deny(kind, "not a decoratable anchor"));
                };
                let Some(tone) = Tone::parse(&tone) else {
                    return Ok(deny(kind, "tone must be accent, warning or error"));
                };
                let badge = match badge.as_ref().map(Badge::from_wire).transpose() {
                    Ok(badge) => badge,
                    Err(why) => return Ok(deny(kind, &why)),
                };
                // One decoration per anchor, even within one extension.
                let taken = self.contributions.iter().any(|(k, c)| {
                    *k != key
                        && matches!(c, Contribution::Decoration { anchor: a, .. } if *a == anchor)
                });
                if taken {
                    return Ok(deny(kind, "anchor already decorated by another key"));
                }
                self.upsert(
                    kind,
                    key,
                    Contribution::Decoration {
                        anchor,
                        tone,
                        badge,
                    },
                )
            }
        }
    }

    fn upsert(&mut self, kind: &str, key: String, mut c: Contribution) -> Result<Outcome, Fault> {
        // Copying rows need their own grant; revoked, they copy nothing.
        if c.items().iter().any(|i| !i.copy.is_empty()) {
            if !self.declared.contains(&Capability::SetClipboard) {
                return Err(Fault::Undeclared(Capability::SetClipboard));
            }
            if !self.granted.contains(&Capability::SetClipboard) {
                c.items_mut().iter_mut().for_each(|i| i.copy.clear());
            }
        }
        if !limits::valid_key(&key) {
            return Ok(deny(kind, "invalid key"));
        }
        if let Err(why) = check_contribution(&c) {
            return Ok(deny(kind, &why));
        }
        match self.contributions.get(&key) {
            Some(old) if old.capability() != c.capability() => {
                return Ok(deny(kind, "key already used by another kind"))
            }
            None if self.contributions.len() >= MAX_CONTRIBUTIONS => {
                return Ok(deny(kind, "too many contributions"))
            }
            _ => {}
        }
        self.contributions.insert(key.clone(), c);
        Ok(Outcome::Upsert(key))
    }

    /// Revoke `cap` mid-session: returns the keys whose contributions
    /// must disappear now. Later requests for it are refused.
    pub fn revoke(&mut self, cap: Capability) -> Vec<String> {
        self.granted.remove(&cap);
        if cap == Capability::SetClipboard {
            for c in self.contributions.values_mut() {
                c.items_mut().iter_mut().for_each(|i| i.copy.clear());
            }
        }
        if cap == Capability::ReadSystemStatus {
            self.subscriptions.clear();
        }
        if cap == Capability::AddSearchProvider {
            self.search = None;
        }
        let gone: Vec<String> = self
            .contributions
            .iter()
            .filter(|(_, c)| c.capability() == cap)
            .map(|(k, _)| k.clone())
            .collect();
        for key in &gone {
            self.contributions.remove(key);
        }
        gone
    }

    /// The topics this extension is subscribed to.
    pub fn topics(&self) -> impl Iterator<Item = Topic> + '_ {
        self.subscriptions.topics()
    }

    /// The status events owed now: each subscribed topic's first or
    /// changed value.
    pub fn status_due(&mut self, readings: &Readings, now: Instant) -> Vec<Event> {
        self.subscriptions.due(readings, now)
    }

    /// The user's overview search is now `query`. The event to send, only
    /// when the query starts with the prefix the manifest declares and the
    /// capability is granted: it holds the words after the prefix, so
    /// nothing else that is typed leaves the shell. Either way the
    /// previous search is over; `""` ends it.
    pub fn search(&mut self, query: &str) -> Option<Event> {
        self.search = None;
        if !self.welcomed || !self.granted.contains(&Capability::AddSearchProvider) {
            return None;
        }
        let terms = search_terms(self.search_prefix.as_deref()?, query)?;
        self.search_serial += 1;
        self.search = Some(Search {
            serial: self.search_serial,
            rows: None,
        });
        Some(Event::Search {
            serial: self.search_serial,
            terms,
        })
    }

    /// The event for a chosen search result, only for rows of the search
    /// in progress.
    pub fn activate_result(&self, id: &str) -> Option<Event> {
        let rows = self.search.as_ref()?.rows.as_ref()?;
        rows.contains(id).then(|| {
            self.chosen.set(Some(Instant::now()));
            Event::ActivateResult { id: id.to_owned() }
        })
    }

    /// Note that the extension was sent `event`, for [`Self::heartbeat`].
    pub fn sent(&self, event: &Event) {
        if !matches!(event, Event::Ping { .. }) {
            self.busy.set(true);
        }
    }

    /// What a heartbeat every [`HEARTBEAT_SECONDS`] sends: a ping, or
    /// nothing to an extension that answered the last one and has been left
    /// alone since. A hang there bothers nobody, and each ping wakes the
    /// shell and the extension, so it is asked every
    /// [`IDLE_HEARTBEAT_SECONDS`] (#1542).
    pub fn heartbeat(&mut self, now: Instant) -> Result<Option<Event>, Fault> {
        let quiet = !self.busy.get()
            && self.pinged.is_some_and(|at| {
                now.saturating_duration_since(at) < Duration::from_secs(IDLE_HEARTBEAT_SECONDS)
            });
        if quiet && self.awaiting_pong.is_none() {
            return Ok(None);
        }
        let ping = self.ping()?;
        self.busy.set(false);
        self.pinged = Some(now);
        Ok(Some(ping))
    }

    /// The next ping. `Err` when the previous one went unanswered: the
    /// extension is hung.
    pub fn ping(&mut self) -> Result<Event, Fault> {
        if self.awaiting_pong.is_some() {
            return Err(Fault::MissedHeartbeat);
        }
        self.ping_serial += 1;
        self.awaiting_pong = Some(self.ping_serial);
        Ok(Event::Ping {
            serial: self.ping_serial,
        })
    }

    /// The event for a user press on `key`, if the extension owns it.
    /// For a toggle, `active` is the state the user asked for.
    pub fn press(&self, key: &str, active: bool) -> Option<Event> {
        self.contributions.get(key).map(|_| Event::Activate {
            key: key.to_owned(),
            active,
        })
    }

    /// Remember the actions sent on notification `id` (a resend replaces
    /// them), forgetting the oldest id past [`MAX_NOTIFY_KEYS`].
    fn remember_actions(&mut self, id: &str, actions: &[NotifyAction]) {
        if id.is_empty() {
            return;
        }
        self.notices.retain(|(known, _)| known != id);
        if actions.is_empty() {
            return;
        }
        if self.notices.len() >= MAX_NOTIFY_KEYS {
            self.notices.remove(0);
        }
        let ids = actions.iter().map(|a| a.id.clone()).collect();
        self.notices.push((id.to_owned(), ids));
    }

    /// The event for a notification button, only for actions this
    /// extension sent on that notification.
    pub fn notification_action(&self, id: &str, action: &str) -> Option<Event> {
        self.notices
            .iter()
            .find(|(known, actions)| known == id && actions.contains(action))
            .map(|_| {
                self.chosen.set(Some(Instant::now()));
                Event::NotificationAction {
                    id: id.to_owned(),
                    action: action.to_owned(),
                }
            })
    }

    /// The event for a menu row, only for rows the extension drew.
    /// `value` is kept only for a slider.
    pub fn menu_item(&self, key: &str, item: &str, value: Option<u8>) -> Option<Event> {
        let row = self.row(key, item)?;
        self.chosen.set(Some(Instant::now()));
        Some(Event::MenuItem {
            key: key.to_owned(),
            item: item.to_owned(),
            value: value
                .filter(|_| row.kind == MenuItemKind::Slider)
                .map(|v| v.min(100)),
        })
    }

    /// The activatable row the shell drew for `key`, if any.
    pub fn row(&self, key: &str, item: &str) -> Option<&MenuItem> {
        self.contributions.get(key)?.item(item)
    }
}

fn deny(request: &str, reason: &str) -> Outcome {
    Outcome::Reply(Event::Denied {
        request: request.to_owned(),
        reason: reason.to_owned(),
    })
}

fn check_icon(icon: &str, required: bool) -> Result<(), String> {
    if icon.is_empty() && !required {
        return Ok(());
    }
    if limits::valid_icon_name(icon) {
        Ok(())
    } else {
        Err("icon must be a themed icon name".into())
    }
}

fn check_text(text: &str) -> Result<(), String> {
    if limits::valid_text(text, MAX_TEXT, false) {
        Ok(())
    } else {
        Err(format!(
            "text must be at most {MAX_TEXT} bytes without control characters"
        ))
    }
}

/// A country, then its cities, is the deepest menu needed.
const MAX_SUBMENU_DEPTH: usize = 2;

fn check_items(items: &[MenuItem]) -> Result<(), String> {
    if items.len() > MAX_MENU_ITEMS {
        return Err(format!("more than {MAX_MENU_ITEMS} menu items"));
    }
    let mut ids = BTreeSet::new();
    // Each submenu and how deep it is (1 at the top level).
    let mut submenus = BTreeMap::new();
    for item in items {
        check_text(&item.label)?;
        check_text(&item.copy)?;
        check_text(&item.subtitle)?;
        // Also refuses NaN, which is in no range.
        if item.fraction.is_some_and(|f| !(0.0..=1.0).contains(&f)) {
            return Err("a fraction must be 0 to 1".into());
        }
        if item.value > 100 {
            return Err("a value must be 0 to 100".into());
        }
        let mut depth = 0;
        if !item.parent.is_empty() {
            depth = *submenus
                .get(item.parent.as_str())
                .ok_or_else(|| format!("`{}` is not a submenu above its row", item.parent))?;
        }
        if item.kind == MenuItemKind::Submenu {
            if depth >= MAX_SUBMENU_DEPTH {
                return Err(format!(
                    "submenus are {MAX_SUBMENU_DEPTH} levels deep at most"
                ));
            }
            submenus.insert(item.id.as_str(), depth + 1);
        }
        check_icon(&item.icon, false)?;
        check_text(&item.detail)?;
        check_icon(&item.detail_icon, false)?;
        match item.kind {
            MenuItemKind::Separator | MenuItemKind::Header => {}
            _ => {
                if !limits::valid_key(&item.id) {
                    return Err("menu item ids must be valid keys".into());
                }
                if !ids.insert(item.id.as_str()) {
                    return Err(format!("duplicate menu item `{}`", item.id));
                }
            }
        }
    }
    Ok(())
}

fn check_contribution(c: &Contribution) -> Result<(), String> {
    match c {
        Contribution::Indicator {
            icon,
            label,
            tooltip,
            ..
        } => {
            check_icon(icon, true)?;
            check_text(label)?;
            check_text(tooltip)
        }
        Contribution::PanelMenu {
            icon,
            label,
            tooltip,
            items,
            ..
        } => {
            check_icon(icon, true)?;
            check_text(label)?;
            check_text(tooltip)?;
            check_items(items)
        }
        Contribution::Toggle {
            title,
            subtitle,
            icon,
            menu_title,
            items,
            ..
        } => {
            if title.is_empty() {
                return Err("a toggle needs a title".into());
            }
            check_icon(icon, true)?;
            check_text(title)?;
            check_text(subtitle)?;
            check_text(menu_title)?;
            check_items(items)
        }
        // Anchor, tone and badge are typed and checked on the way in.
        Contribution::Decoration { .. } => Ok(()),
    }
}

fn check_search_results(results: &[SearchResult]) -> Result<(), String> {
    if results.len() > MAX_SEARCH_RESULTS {
        return Err(format!("more than {MAX_SEARCH_RESULTS} search results"));
    }
    let mut ids = BTreeSet::new();
    for result in results {
        if !limits::valid_key(&result.id) {
            return Err("search result ids must be valid keys".into());
        }
        if !ids.insert(result.id.as_str()) {
            return Err(format!("duplicate search result `{}`", result.id));
        }
        if result.label.trim().is_empty() {
            return Err("a search result needs a label".into());
        }
        check_text(&result.label)?;
        check_text(&result.subtitle)?;
        check_icon(&result.icon, false)?;
    }
    Ok(())
}

fn check_notification(
    title: &str,
    body: &str,
    icon: &str,
    id: &str,
    actions: &[NotifyAction],
) -> Result<(), String> {
    if title.is_empty() {
        return Err("a notification needs a title".into());
    }
    check_text(title)?;
    if !limits::valid_text(body, MAX_BODY, true) {
        return Err(format!("body must be at most {MAX_BODY} bytes"));
    }
    check_icon(icon, false)?;
    if !id.is_empty() && !limits::valid_key(id) {
        return Err("a notification id must be a valid key".into());
    }
    if actions.len() > MAX_NOTIFY_ACTIONS {
        return Err(format!(
            "more than {MAX_NOTIFY_ACTIONS} notification actions"
        ));
    }
    if !actions.is_empty() && id.is_empty() {
        return Err("notification actions need a notification id".into());
    }
    let mut seen = BTreeSet::new();
    for action in actions {
        if !limits::valid_key(&action.id) {
            return Err("notification action ids must be valid keys".into());
        }
        if action.label.is_empty() {
            return Err("a notification action needs a label".into());
        }
        check_text(&action.label)?;
        if !seen.insert(action.id.as_str()) {
            return Err(format!("duplicate notification action `{}`", action.id));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod parity_tests {
    use super::*;

    fn menu(items: Vec<MenuItem>) -> Result<(), String> {
        check_items(&items)
    }

    #[test]
    fn submenu_rows_need_their_submenu_above_and_two_levels() {
        let sub = MenuItem::submenu("s", "Devices");
        assert!(menu(vec![sub.clone(), MenuItem::action("a", "A").inside("s")]).is_ok());
        assert!(menu(vec![MenuItem::action("a", "A").inside("s"), sub.clone()]).is_err());
        let inner = MenuItem::submenu("t", "T").inside("s");
        assert!(menu(vec![
            sub.clone(),
            inner.clone(),
            MenuItem::action("r", "R").inside("t")
        ])
        .is_ok());
        let third = MenuItem::submenu("u", "U").inside("t");
        assert!(menu(vec![sub, inner, third]).is_err());
    }

    #[test]
    fn only_sliders_report_a_value_and_submenus_and_gauges_report_nothing() {
        let kinds = [
            ("slider", MenuItemKind::Slider),
            ("row", MenuItemKind::Action),
            ("sub", MenuItemKind::Submenu),
            ("gauge", MenuItemKind::Gauge),
        ];
        let c = Contribution::Toggle {
            title: "t".into(),
            subtitle: String::new(),
            icon: "a".into(),
            active: false,
            menu_title: String::new(),
            items: kinds
                .into_iter()
                .map(|(id, kind)| MenuItem {
                    kind,
                    ..MenuItem::action(id, id)
                })
                .collect(),
            tone: Default::default(),
        };
        assert!(c.has_item("slider") && c.has_item("row"));
        assert!(!c.has_item("sub") && !c.has_item("gauge"));
    }

    #[test]
    fn values_past_100_are_refused() {
        let mut row = MenuItem::action("a", "A");
        row.value = 101;
        assert!(menu(vec![row]).is_err());
    }
}
