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

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Instant;

use crate::capability::Capability;
use crate::limits::{self, *};
use crate::manifest::Manifest;
use crate::protocol::{
    decode_request, DecodeError, Event, IndicatorArea, MenuItem, MenuItemKind, NotificationAction,
    PanelPlacement, Request,
};
use crate::API_VERSION;

/// What the shell draws for one contribution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Contribution {
    Indicator {
        icon: String,
        label: String,
        tooltip: String,
        area: IndicatorArea,
    },
    PanelMenu {
        icon: String,
        label: String,
        tooltip: String,
        items: Vec<MenuItem>,
        /// Where it goes; `None` is with the other extension items.
        placement: Option<PanelPlacement>,
    },
    Toggle {
        title: String,
        subtitle: String,
        icon: String,
        active: bool,
        menu_title: String,
        items: Vec<MenuItem>,
    },
}

impl Contribution {
    pub fn capability(&self) -> Capability {
        match self {
            Contribution::Indicator { .. } => Capability::AddIndicator,
            Contribution::PanelMenu { .. } => Capability::AddPanelMenu,
            Contribution::Toggle { .. } => Capability::AddQuickSettingsToggle,
        }
    }

    /// Whether `item` names an activatable row of this contribution's
    /// menu: the shell reports only rows the extension drew.
    pub fn has_item(&self, item: &str) -> bool {
        let items = match self {
            Contribution::PanelMenu { items, .. } | Contribution::Toggle { items, .. } => items,
            Contribution::Indicator { .. } => return false,
        };
        items.iter().any(|i| {
            i.id == item
                && i.sensitive
                && !matches!(i.kind, MenuItemKind::Header | MenuItemKind::Separator)
        })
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
    /// Show a notification from this extension. With an `id`, it
    /// replaces the extension's notification with that id; `actions`
    /// become buttons whose presses go to [`Session::notification_action`].
    Notify {
        title: String,
        body: String,
        icon: String,
        id: String,
        actions: Vec<NotificationAction>,
    },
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
    ping_serial: u64,
    awaiting_pong: Option<u64>,
    /// Notification ids and the action ids each may still report,
    /// oldest first, at most [`MAX_LIVE_NOTIFICATIONS`].
    notifications: VecDeque<(String, Vec<String>)>,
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
            ping_serial: 0,
            awaiting_pong: None,
            notifications: VecDeque::new(),
        }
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
        match request {
            Request::Hello { .. } => Err(Fault::NotHello("hello")),
            Request::Pong { serial } => {
                if self.awaiting_pong == Some(serial) {
                    self.awaiting_pong = None;
                }
                Ok(Outcome::Nothing)
            }
            Request::Remove { key } => Ok(if self.contributions.remove(&key).is_some() {
                Outcome::Removed(key)
            } else {
                Outcome::Nothing
            }),
            Request::Notify { title, body, icon } => {
                self.notification(kind, title, body, icon, String::new(), Vec::new(), now)
            }
            Request::NotifyWithActions {
                title,
                body,
                icon,
                id,
                actions,
            } => self.notification(kind, title, body, icon, id, actions, now),
            Request::SetIndicator {
                key,
                icon,
                label,
                tooltip,
                area,
            } => self.upsert(
                kind,
                key,
                Contribution::Indicator {
                    icon,
                    label,
                    tooltip,
                    area,
                },
            ),
            Request::SetPanelMenu {
                key,
                icon,
                label,
                tooltip,
                items,
                placement,
            } => self.upsert(
                kind,
                key,
                Contribution::PanelMenu {
                    icon,
                    label,
                    tooltip,
                    items,
                    placement,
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
                },
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn notification(
        &mut self,
        kind: &str,
        title: String,
        body: String,
        icon: String,
        id: String,
        actions: Vec<NotificationAction>,
        now: Instant,
    ) -> Result<Outcome, Fault> {
        if let Err(why) = check_notification(&title, &body, &icon, &id, &actions) {
            return Ok(deny(kind, &why));
        }
        if !self.notify.take(now) {
            return Ok(deny(kind, "too many notifications"));
        }
        if !id.is_empty() {
            // A replaced notification's old buttons report nothing.
            self.notifications.retain(|(known, _)| *known != id);
            if !actions.is_empty() {
                if self.notifications.len() >= MAX_LIVE_NOTIFICATIONS {
                    self.notifications.pop_front();
                }
                let ids = actions.iter().map(|a| a.id.clone()).collect();
                self.notifications.push_back((id.clone(), ids));
            }
        }
        Ok(Outcome::Notify {
            title,
            body,
            icon,
            id,
            actions,
        })
    }

    fn upsert(&mut self, kind: &str, key: String, c: Contribution) -> Result<Outcome, Fault> {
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

    /// The next heartbeat. `Err` when the previous ping went
    /// unanswered: the extension is hung.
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

    /// The event for a menu row, only for rows the extension drew.
    pub fn menu_item(&self, key: &str, item: &str) -> Option<Event> {
        self.contributions
            .get(key)
            .filter(|c| c.has_item(item))
            .map(|_| Event::MenuItem {
                key: key.to_owned(),
                item: item.to_owned(),
            })
    }
}

impl Session {
    /// Whether the notification `id` still has buttons that report.
    pub fn has_notification(&self, id: &str) -> bool {
        self.notifications.iter().any(|(known, _)| known == id)
    }

    /// The event for a press on a notification's button, only for an
    /// action the extension sent with that notification, and once: the
    /// first press retires the notification's other buttons, as the
    /// shell's notification list does. A dismissal never calls this.
    pub fn notification_action(&mut self, id: &str, action: &str) -> Option<Event> {
        let at = self
            .notifications
            .iter()
            .position(|(known, actions)| known == id && actions.iter().any(|a| a == action))?;
        self.notifications.remove(at);
        Some(Event::NotificationAction {
            id: id.to_owned(),
            action: action.to_owned(),
        })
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

fn check_items(items: &[MenuItem]) -> Result<(), String> {
    if items.len() > MAX_MENU_ITEMS {
        return Err(format!("more than {MAX_MENU_ITEMS} menu items"));
    }
    let mut ids = BTreeSet::new();
    for item in items {
        check_text(&item.label)?;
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
    }
}

fn check_notification(
    title: &str,
    body: &str,
    icon: &str,
    id: &str,
    actions: &[NotificationAction],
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
        return Err("notification ids must be valid keys".into());
    }
    check_notification_actions(id, actions)
}

/// Buttons, bounded and plain like menu rows. `default` is the shell's
/// own key for a click on the notification itself, so an extension
/// cannot name it.
fn check_notification_actions(id: &str, actions: &[NotificationAction]) -> Result<(), String> {
    if actions.is_empty() {
        return Ok(());
    }
    if id.is_empty() {
        return Err("a notification with actions needs an id".into());
    }
    if actions.len() > MAX_NOTIFICATION_ACTIONS {
        return Err(format!(
            "more than {MAX_NOTIFICATION_ACTIONS} notification actions"
        ));
    }
    let mut ids = BTreeSet::new();
    for action in actions {
        if !limits::valid_key(&action.id) || action.id == "default" {
            return Err("notification action ids must be valid keys other than `default`".into());
        }
        if !ids.insert(action.id.as_str()) {
            return Err(format!("duplicate notification action `{}`", action.id));
        }
        if action.label.is_empty() {
            return Err("a notification action needs a label".into());
        }
        check_text(&action.label)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
