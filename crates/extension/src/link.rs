//! The link between a stand-alone extension broker and the shell
//! (ADR 0014; prototype, not yet wired into `tuna-shell-gtk`).
//!
//! Today the shell owns every extension's socket pair, so a shell
//! restart kills every extension. In the split design a small
//! `tuna-extension-broker` process owns the extension processes and
//! their [`Session`]s; the shell uses an initial inherited socket, or
//! reconnects over the session's Unix socket, and receives a full
//! [`ToShell::Snapshot`] of current contributions, then [`ToShell`]
//! deltas and notifications. Presses,
//! menu choices and notification actions flow back as [`FromShell`] and
//! are routed by [`Hub::route`] through the same session checks as before.
//!
//! Both halves here are pure state with no I/O beyond the framing in
//! [`crate::protocol`]: [`Hub`] is the broker's side, [`ShellView`] the
//! shell's, including the grace period (last-known contributions drawn
//! insensitive) and the finite budget for reconnecting to a broker that
//! keeps dying.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::broker::{Contribution, Fault, Outcome, Session};
use crate::limits::MAX_FRAME;
use crate::protocol::{decode_request, Event, NotifyAction};
use crate::supervisor::{Decision, RestartBudget};

/// Broker to shell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToShell {
    /// Everything currently contributed. Always the first frame on a
    /// new connection; it replaces whatever the shell remembered.
    Snapshot {
        extensions: Vec<ExtensionState>,
    },
    Upsert {
        extension: String,
        key: String,
        contribution: Contribution,
    },
    Removed {
        extension: String,
        key: String,
    },
    Notification {
        extension: String,
        title: String,
        body: String,
        icon: String,
        id: String,
        actions: Vec<NotifyAction>,
    },
    /// The extension is down (restarting or off for the session).
    Unavailable {
        extension: String,
    },
}

/// One extension in a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionState {
    pub id: String,
    pub available: bool,
    pub contributions: BTreeMap<String, Contribution>,
}

/// Shell to broker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromShell {
    /// Ask for the full state on a live link when the shell needs to
    /// resynchronize. A new connection receives a snapshot automatically.
    Reconnect,
    Press {
        extension: String,
        key: String,
        active: bool,
    },
    MenuItem {
        extension: String,
        key: String,
        item: String,
        value: Option<u8>,
    },
    NotificationAction {
        extension: String,
        id: String,
        action: String,
    },
}

/// The broker's side: the sessions it owns.
#[derive(Debug, Default)]
pub struct Hub {
    sessions: BTreeMap<String, Session>,
    down: BTreeSet<String>,
}

impl Hub {
    pub fn new() -> Self {
        Self::default()
    }

    /// Track `session` (a restarted extension replaces its old one).
    pub fn insert(&mut self, session: Session) {
        let id = session.id().to_owned();
        self.down.remove(&id);
        self.sessions.insert(id, session);
    }

    /// Handle an extension frame, refusing state changes that would make
    /// the complete resynchronization snapshot exceed the wire-frame limit.
    pub fn handle_frame(&mut self, id: &str, frame: &[u8], now: Instant) -> Result<Outcome, Fault> {
        let (outcome, previous) = {
            let session = self
                .sessions
                .get_mut(id)
                .ok_or_else(|| Fault::Exited("session missing".into()))?;
            let previous = session.contributions().clone();
            (session.handle_frame(frame, now)?, previous)
        };
        if matches!(outcome, Outcome::Upsert(_)) && !self.snapshot_fits() {
            self.sessions
                .get_mut(id)
                .ok_or_else(|| Fault::Exited("session missing".into()))?
                .restore_contributions(previous);
            return Ok(Outcome::Reply(Event::Denied {
                request: decode_request(frame)
                    .map_or("contribution", |request| request.kind())
                    .into(),
                reason: format!("snapshot would exceed {MAX_FRAME} bytes"),
            }));
        }
        Ok(outcome)
    }

    /// Whether the full snapshot can be sent in one wire frame, now and
    /// after any of the extensions goes down: `false` is a byte longer
    /// than `true`, so every extension is measured as unavailable.
    pub fn snapshot_fits(&self) -> bool {
        serde_json::to_vec(&self.snapshot_with(|_| false)).is_ok_and(|body| body.len() <= MAX_FRAME)
    }

    pub fn session_mut(&mut self, id: &str) -> Option<&mut Session> {
        self.sessions.get_mut(id)
    }

    /// The extension's process is gone; the shell is told.
    pub fn mark_down(&mut self, id: &str) -> ToShell {
        self.down.insert(id.to_owned());
        ToShell::Unavailable {
            extension: id.to_owned(),
        }
    }

    /// The extension completed its hello and can receive shell events.
    pub fn mark_up(&mut self, id: &str) {
        self.down.remove(id);
    }

    /// The first frame for a newly connected shell.
    pub fn snapshot(&self) -> ToShell {
        self.snapshot_with(|id| !self.down.contains(id))
    }

    fn snapshot_with(&self, available: impl Fn(&str) -> bool) -> ToShell {
        ToShell::Snapshot {
            extensions: self
                .sessions
                .iter()
                .map(|(id, s)| ExtensionState {
                    id: id.clone(),
                    available: available(id),
                    contributions: s.contributions().clone(),
                })
                .collect(),
        }
    }

    /// The delta for `key` after its session changed, if it exists.
    pub fn upsert(&self, id: &str, key: &str) -> Option<ToShell> {
        let contribution = self.sessions.get(id)?.contribution(key)?.clone();
        Some(ToShell::Upsert {
            extension: id.to_owned(),
            key: key.to_owned(),
            contribution,
        })
    }

    /// The event to write to an extension for a shell request, only
    /// when the session would have produced it for a shell that owned
    /// the socket itself: unknown or down extensions, keys and rows the
    /// extension did not draw yield `None`.
    pub fn route(&self, request: &FromShell) -> Option<(String, Event)> {
        let (id, event) = match request {
            FromShell::Reconnect => return None,
            FromShell::Press {
                extension,
                key,
                active,
            } => (
                extension,
                self.sessions.get(extension)?.press(key, *active)?,
            ),
            FromShell::MenuItem {
                extension,
                key,
                item,
                value,
            } => (
                extension,
                self.sessions.get(extension)?.menu_item(key, item, *value)?,
            ),
            FromShell::NotificationAction {
                extension,
                id,
                action,
            } => (
                extension,
                self.sessions
                    .get(extension)?
                    .notification_action(id, action)?,
            ),
        };
        (!self.down.contains(id)).then(|| (id.clone(), event))
    }
}

/// How the shell sees the broker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Connected,
    /// Lost; last-known contributions stay drawn, insensitive, until
    /// the next snapshot.
    Grace,
    /// The reconnect budget is spent: extensions are unavailable.
    Unavailable,
}

/// What the shell draws for one contribution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown<'a> {
    pub contribution: &'a Contribution,
    /// False during the grace period or while the extension is down.
    pub sensitive: bool,
}

/// The shell's side: the last snapshot plus deltas.
#[derive(Debug)]
pub struct ShellView {
    extensions: BTreeMap<String, ExtensionState>,
    state: LinkState,
    budget: RestartBudget,
}

impl Default for ShellView {
    fn default() -> Self {
        Self {
            extensions: BTreeMap::new(),
            state: LinkState::Grace,
            budget: RestartBudget::new(),
        }
    }
}

impl ShellView {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn state(&self) -> LinkState {
        self.state
    }

    /// Apply one frame from the broker.
    pub fn apply(&mut self, frame: ToShell) {
        match frame {
            ToShell::Snapshot { extensions } => {
                self.extensions = extensions.into_iter().map(|e| (e.id.clone(), e)).collect();
                self.state = LinkState::Connected;
            }
            ToShell::Upsert {
                extension,
                key,
                contribution,
            } => {
                let e = self.entry(extension);
                e.available = true;
                e.contributions.insert(key, contribution);
            }
            ToShell::Removed { extension, key } => {
                self.entry(extension).contributions.remove(&key);
            }
            // Notifications are transient link events, not contribution state.
            ToShell::Notification { .. } => {}
            ToShell::Unavailable { extension } => self.entry(extension).available = false,
        }
    }

    fn entry(&mut self, id: String) -> &mut ExtensionState {
        self.extensions
            .entry(id.clone())
            .or_insert_with(|| ExtensionState {
                id,
                available: true,
                contributions: BTreeMap::new(),
            })
    }

    /// The connection to the broker dropped. Returns what to do about
    /// reconnecting; once the budget is spent the extensions are shown
    /// unavailable instead of the shell waiting forever.
    pub fn lost(&mut self, now: Instant) -> Decision {
        let decision = self.budget.failed(now);
        self.state = match decision {
            Decision::RestartAfter(_) => LinkState::Grace,
            Decision::Disable => LinkState::Unavailable,
        };
        decision
    }

    /// What to draw: nothing once the broker is unavailable, otherwise
    /// last-known contributions, insensitive unless connected and the
    /// extension is up.
    pub fn shown(&self) -> Vec<(&str, &str, Shown<'_>)> {
        if self.state == LinkState::Unavailable {
            return Vec::new();
        }
        let live = self.state == LinkState::Connected;
        self.extensions
            .values()
            .flat_map(|e| {
                e.contributions.iter().map(move |(key, contribution)| {
                    (
                        e.id.as_str(),
                        key.as_str(),
                        Shown {
                            contribution,
                            sensitive: live && e.available,
                        },
                    )
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broker::{Outcome, Session};
    use crate::capability::Capability;
    use crate::manifest::Manifest;
    use crate::protocol::{write_frame, MenuItem, Request};
    use std::collections::BTreeSet;
    use std::path::Path;
    use std::time::Duration;

    fn frame(value: &impl serde::Serialize) -> Vec<u8> {
        let mut wire = Vec::new();
        write_frame(&mut wire, value).unwrap();
        wire[4..].to_vec()
    }

    fn indicator(label: &str) -> Contribution {
        Contribution::Indicator {
            icon: "x".into(),
            label: label.into(),
            tooltip: String::new(),
            area: crate::protocol::IndicatorArea::default(),
        }
    }

    #[test]
    fn snapshot_replaces_and_deltas_apply() {
        let mut v = ShellView::new();
        v.apply(ToShell::Upsert {
            extension: "a".into(),
            key: "stale".into(),
            contribution: indicator("old"),
        });
        v.apply(ToShell::Snapshot {
            extensions: vec![ExtensionState {
                id: "a".into(),
                available: true,
                contributions: [("k".to_owned(), indicator("one"))].into(),
            }],
        });
        assert_eq!(v.shown().len(), 1);
        v.apply(ToShell::Removed {
            extension: "a".into(),
            key: "k".into(),
        });
        assert!(v.shown().is_empty());
    }

    #[test]
    fn grace_draws_last_known_insensitive_then_budget_spends() {
        let mut v = ShellView::new();
        v.apply(ToShell::Snapshot {
            extensions: vec![ExtensionState {
                id: "a".into(),
                available: true,
                contributions: [("k".to_owned(), indicator("one"))].into(),
            }],
        });
        assert!(v.shown()[0].2.sensitive);
        let t = Instant::now();
        assert!(matches!(v.lost(t), Decision::RestartAfter(_)));
        assert_eq!(v.state(), LinkState::Grace);
        assert!(!v.shown()[0].2.sensitive);
        v.lost(t);
        v.lost(t);
        assert_eq!(v.lost(t + Duration::from_secs(1)), Decision::Disable);
        assert_eq!(v.state(), LinkState::Unavailable);
        assert!(v.shown().is_empty());
    }

    #[test]
    fn down_extension_is_insensitive_and_unroutable() {
        let mut v = ShellView::new();
        v.apply(ToShell::Upsert {
            extension: "a".into(),
            key: "k".into(),
            contribution: indicator("one"),
        });
        v.apply(ToShell::Snapshot {
            extensions: vec![ExtensionState {
                id: "a".into(),
                available: true,
                contributions: [("k".to_owned(), indicator("one"))].into(),
            }],
        });
        v.apply(ToShell::Unavailable {
            extension: "a".into(),
        });
        assert!(!v.shown()[0].2.sensitive);
    }

    #[test]
    fn broker_rejects_contributions_that_make_snapshot_too_large() {
        let id = "org.example.Test";
        let manifest = Manifest::parse(
            r#"
id = "org.example.Test"
name = "Test"
exec = "/bin/true"
api = 1
capabilities = ["add-panel-menu"]
"#,
            Path::new("/x/org.example.Test.toml"),
            true,
        )
        .unwrap();
        let now = Instant::now();
        let mut hub = Hub::new();
        hub.insert(Session::new(&manifest, &BTreeSet::<Capability>::new(), now));
        let hello = frame(&Request::Hello {
            api: crate::API_VERSION,
            id: id.into(),
        });
        assert!(matches!(
            hub.handle_frame(id, &hello, now),
            Ok(Outcome::Welcome(_))
        ));

        let items: Vec<_> = (0..140)
            .map(|index| MenuItem::action(&format!("item-{index}"), &"x".repeat(200)))
            .collect();
        for key in ["menu-one", "menu-two"] {
            let request = Request::SetPanelMenu {
                key: key.into(),
                icon: "menu-symbolic".into(),
                label: String::new(),
                tooltip: String::new(),
                items: items.clone(),
                placement: None,
            };
            let request = frame(&request);
            assert!(request.len() < crate::limits::MAX_FRAME);
            let result = hub.handle_frame(id, &request, now).unwrap();
            if key == "menu-one" {
                assert!(matches!(result, Outcome::Upsert(_)));
            } else {
                assert!(matches!(
                    result,
                    Outcome::Reply(crate::protocol::Event::Denied { ref request, .. })
                        if request == "set-panel-menu"
                ));
            }
        }

        let snapshot = serde_json::to_vec(&hub.snapshot()).unwrap();
        assert!(snapshot.len() <= crate::limits::MAX_FRAME);
        assert!(hub
            .session_mut(id)
            .unwrap()
            .contributions()
            .contains_key("menu-one"));
        assert!(!hub
            .session_mut(id)
            .unwrap()
            .contributions()
            .contains_key("menu-two"));
    }

    #[test]
    fn a_full_snapshot_still_fits_after_its_extension_goes_down() {
        const ITEMS: usize = 140;
        let id = "org.example.Test";
        let manifest = Manifest::parse(
            r#"
id = "org.example.Test"
name = "Test"
exec = "/bin/true"
api = 1
capabilities = ["add-panel-menu"]
"#,
            Path::new("/x/org.example.Test.toml"),
            true,
        )
        .unwrap();
        let mut now = Instant::now();
        let mut hub = Hub::new();
        hub.insert(Session::new(&manifest, &BTreeSet::<Capability>::new(), now));
        let hello = frame(&Request::Hello {
            api: crate::API_VERSION,
            id: id.into(),
        });
        hub.handle_frame(id, &hello, now).unwrap();

        // A menu whose labels hold `text` bytes in total.
        let mut set_menu = |hub: &mut Hub, key: &str, text: usize| {
            now += Duration::from_secs(1);
            let items = (0..ITEMS)
                .map(|n| {
                    let length = text / ITEMS + usize::from(n < text % ITEMS);
                    MenuItem::action(&format!("item-{n}"), &"x".repeat(length))
                })
                .collect();
            let request = Request::SetPanelMenu {
                key: key.into(),
                icon: "menu-symbolic".into(),
                label: String::new(),
                tooltip: String::new(),
                items,
                placement: None,
            };
            hub.handle_frame(id, &frame(&request), now).unwrap()
        };
        let size = |hub: &Hub| serde_json::to_vec(&hub.snapshot()).unwrap().len();

        // Fill the snapshot, then grow it a byte at a time until refused.
        let accepted = |outcome: Outcome| matches!(outcome, Outcome::Upsert(_));
        assert!(accepted(set_menu(&mut hub, "one", ITEMS * 100)));
        assert!(accepted(set_menu(&mut hub, "two", ITEMS)));
        let mut text = ITEMS + MAX_FRAME - size(&hub) - 8;
        assert!(accepted(set_menu(&mut hub, "two", text)));
        while accepted(set_menu(&mut hub, "two", text + 1)) {
            text += 1;
        }

        hub.mark_down(id);
        assert_eq!(size(&hub), MAX_FRAME, "the whole frame is usable");
        assert!(write_frame(&mut Vec::new(), &hub.snapshot()).is_ok());
    }
}
