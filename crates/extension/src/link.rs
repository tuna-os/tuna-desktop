//! The link between a stand-alone extension broker and the shell
//! (ADR 0014; `tuna-shell-gtk` uses it when it is given a broker's socket).
//!
//! By default the shell owns every extension's socket pair, so a shell
//! restart kills every extension. In the split design a small
//! `tuna-extension-broker` process owns the extension processes and
//! their [`Session`]s; the shell uses an initial inherited socket, or
//! reconnects over the session's Unix socket, and receives a full
//! snapshot of current contributions, then [`ToShell`] deltas and
//! notifications. Presses,
//! menu choices and notification actions flow back as [`FromShell`] and
//! are routed by [`Hub::route`] through the same session checks as before.
//!
//! Both halves here are pure state with no I/O beyond the framing in
//! [`crate::protocol`]: [`Hub`] is the broker's side, [`ShellView`] the
//! shell's, including the grace period (last-known contributions drawn
//! insensitive) and the finite budget for reconnecting to a broker that
//! keeps dying.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::broker::{Contribution, Session};
use crate::capability::Capability;
use crate::limits::MAX_FRAME;
use crate::protocol::{
    write_frame_within, Event, FrameReader, NotifyAction, SearchResult, SecretText,
};
use crate::sandbox::Status;
use crate::supervisor::{Decision, RestartBudget};

/// Largest broker-to-shell frame. A contribution arrives in a request of
/// at most [`MAX_FRAME`] and is sent on in a frame of its own, longer
/// only by its envelope and by the fields its rows left at their
/// defaults: under 128 bytes for each of up to 256 rows. So every
/// contribution a session accepts fits.
pub const MAX_LINK_FRAME: usize = 2 * MAX_FRAME;

/// Write one broker-to-shell frame.
pub fn write_link_frame(out: &mut impl Write, message: &ToShell) -> io::Result<()> {
    write_frame_within(out, message, MAX_LINK_FRAME)
}

/// The shell's reader for [`write_link_frame`]'s frames.
pub fn link_reader() -> FrameReader {
    FrameReader::with_limit(MAX_LINK_FRAME)
}

/// Broker to shell.
///
/// A snapshot is several frames, so its size is bounded by what each
/// extension may draw and no extension takes room from another:
/// [`ToShell::SnapshotBegin`], then for every extension an
/// [`ToShell::Available`] followed by its [`ToShell::Upsert`]s or an
/// [`ToShell::Unavailable`] or [`ToShell::Failed`], then [`ToShell::SnapshotEnd`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToShell {
    /// Always the first frame on a new connection.
    SnapshotBegin,
    /// The state since [`ToShell::SnapshotBegin`] is complete; it
    /// replaces whatever the shell remembered.
    SnapshotEnd,
    /// The extension completed its hello. `sandbox` is the containment it
    /// was launched with; a frame without it does not say.
    Available {
        extension: String,
        #[serde(default)]
        sandbox: Option<Status>,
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
    /// The extension's first answer to [`FromShell::Search`] `serial`.
    /// Transient: it is in no snapshot, and dropped rather than sent late.
    SearchResults {
        extension: String,
        serial: u64,
        results: Vec<SearchResult>,
    },
    /// A secret the user asked `extension` for, for the clipboard. As
    /// transient as an answer to a search.
    CopySecret {
        extension: String,
        text: SecretText,
    },
    /// The extension is not running (starting or restarting). Its
    /// contributions are gone.
    Unavailable {
        extension: String,
    },
    /// The extension's restart budget is spent: it is off for the session
    /// or until [`FromShell::Restart`]. `reason` is the last fault as the
    /// user reads it ([`crate::broker::Fault`]'s display). `announce` asks
    /// the shell to tell the user: no frame about this failure was queued
    /// to a shell before.
    Failed {
        extension: String,
        reason: String,
        #[serde(default)]
        announce: bool,
    },
    /// The extension is no longer enabled: the shell drops all it knows
    /// of it, as if a snapshot had left it out.
    Forgotten {
        extension: String,
    },
}

/// Shell to broker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromShell {
    /// Ask for the full state on a live link when the shell needs to
    /// resynchronize. A new connection receives a snapshot automatically.
    Reconnect,
    /// The capabilities the user took back, by extension id. This is the
    /// whole setting, not a delta: an extension without an entry has
    /// nothing revoked. The shell sends it first on every connection and
    /// again whenever the setting changes. The broker launches no
    /// extension until the first one arrives, and relaunches a running
    /// extension whose set changed.
    SetRevoked {
        revoked: BTreeMap<String, BTreeSet<Capability>>,
    },
    /// The absolute manifest paths of every enabled extension. This is
    /// the whole set, not a delta: an extension left out is stopped and
    /// forgotten. One whose manifest is listed but cannot be read keeps
    /// running as it is. The shell sends it after [`FromShell::SetRevoked`] on
    /// every connection and again whenever the set or a manifest changes.
    /// Unchanged extensions keep running.
    SetExtensions { manifests: Vec<PathBuf> },
    /// The user asked to restart this one extension: end its process, if
    /// any, and launch it at once with a fresh restart budget.
    Restart { extension: String },
    /// The extension's executable may have been replaced. The broker
    /// compares it with the one it launched and relaunches a running
    /// extension if it differs, which costs no restart budget; asking
    /// without need does nothing. The shell sends it for every extension
    /// it lists after [`FromShell::SetExtensions`] on every connection, and
    /// for one whose file it saw change.
    CheckExecutable { extension: String },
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
    /// The overview's search text is now `query`, which addresses this
    /// extension ([`crate::broker::search_terms`]); `""` ends its search.
    /// The shell chooses `serial`, higher with every change of the text.
    Search {
        extension: String,
        serial: u64,
        query: String,
    },
    /// The user chose row `result` of the answer to search `serial`.
    ActivateResult {
        extension: String,
        serial: u64,
        result: String,
    },
}

/// Why an extension whose restart budget is spent is off.
#[derive(Debug)]
struct Failure {
    reason: String,
    /// A frame about it was queued to a shell ([`Hub::queued`]).
    announced: bool,
}

impl Failure {
    fn frame(&self, id: &str) -> ToShell {
        ToShell::Failed {
            extension: id.to_owned(),
            reason: self.reason.clone(),
            announce: !self.announced,
        }
    }
}

/// A session the broker owns, for as long as its process runs.
#[derive(Debug)]
struct Running {
    session: Session,
    /// The containment its process was launched with.
    sandbox: Status,
    /// The shell's serial of the search the extension was last sent, if
    /// that is not over. The session counts its own.
    search: Option<u64>,
}

/// The broker's side: the sessions it owns.
#[derive(Debug, Default)]
pub struct Hub {
    sessions: BTreeMap<String, Running>,
    /// Extensions whose process is gone, with the failure once the restart
    /// budget is spent. They have no session.
    down: BTreeMap<String, Option<Failure>>,
}

impl Hub {
    pub fn new() -> Self {
        Self::default()
    }

    /// Track `session`, whose process was launched with `sandbox` (a
    /// restarted extension replaces its old one).
    pub fn insert(&mut self, session: Session, sandbox: Status) {
        let id = session.id().to_owned();
        self.down.remove(&id);
        let running = Running {
            session,
            sandbox,
            search: None,
        };
        self.sessions.insert(id, running);
    }

    pub fn session_mut(&mut self, id: &str) -> Option<&mut Session> {
        self.sessions.get_mut(id).map(|r| &mut r.session)
    }

    fn session(&self, id: &str) -> Option<&Session> {
        self.sessions.get(id).map(|r| &r.session)
    }

    /// The delta for an extension that was just welcomed.
    pub fn available(&self, id: &str) -> Option<ToShell> {
        let running = self.sessions.get(id)?;
        Some(ToShell::Available {
            extension: id.to_owned(),
            sandbox: Some(running.sandbox),
        })
    }

    /// The extension's process is gone, and with it its session and
    /// contributions; the shell is told.
    pub fn mark_down(&mut self, id: &str) -> ToShell {
        self.sessions.remove(id);
        self.down.insert(id.to_owned(), None);
        ToShell::Unavailable {
            extension: id.to_owned(),
        }
    }

    /// The extension is gone and stays off: its restart budget is spent.
    pub fn mark_failed(&mut self, id: &str, reason: String) -> ToShell {
        self.sessions.remove(id);
        let failure = Failure {
            reason,
            announced: false,
        };
        let frame = failure.frame(id);
        self.down.insert(id.to_owned(), Some(failure));
        frame
    }

    /// `message` is queued to a shell. A failure it carries is announced,
    /// so later frames about it ask for no notice.
    pub fn queued(&mut self, message: &ToShell) {
        if let ToShell::Failed { extension, .. } = message {
            if let Some(Some(failure)) = self.down.get_mut(extension) {
                failure.announced = true;
            }
        }
    }

    /// The extension is no longer enabled: later snapshots do not
    /// mention it, and the shell is told to drop it.
    pub fn forget(&mut self, id: &str) -> ToShell {
        self.sessions.remove(id);
        self.down.remove(id);
        ToShell::Forgotten {
            extension: id.to_owned(),
        }
    }

    /// The full state, as the frames to send a newly connected shell.
    pub fn snapshot(&self) -> Vec<ToShell> {
        let mut frames = vec![ToShell::SnapshotBegin];
        for (id, running) in &self.sessions {
            let session = &running.session;
            let extension = id.clone();
            if !session.welcomed() {
                frames.push(ToShell::Unavailable { extension });
                continue;
            }
            frames.push(ToShell::Available {
                extension,
                sandbox: Some(running.sandbox),
            });
            frames.extend(session.contributions().iter().map(|(key, contribution)| {
                ToShell::Upsert {
                    extension: id.clone(),
                    key: key.clone(),
                    contribution: contribution.clone(),
                }
            }));
        }
        frames.extend(self.down.iter().map(|(id, failed)| match failed {
            Some(failure) => failure.frame(id),
            None => ToShell::Unavailable {
                extension: id.clone(),
            },
        }));
        frames.push(ToShell::SnapshotEnd);
        frames
    }

    /// The delta for `key` after its session changed, if it exists.
    pub fn upsert(&self, id: &str, key: &str) -> Option<ToShell> {
        let contribution = self.session(id)?.contribution(key)?.clone();
        Some(ToShell::Upsert {
            extension: id.to_owned(),
            key: key.to_owned(),
            contribution,
        })
    }

    /// The shell's search `serial` for extension `id` is now `query`: the
    /// event to write to it, if [`Session::search`] sends it anything.
    /// Either way its previous search is over.
    pub fn search(&mut self, id: &str, serial: u64, query: &str) -> Option<Event> {
        let running = self.sessions.get_mut(id)?;
        let event = running.session.search(query);
        running.search = event.is_some().then_some(serial);
        event
    }

    /// End every search: the shell that asked is gone.
    pub fn end_searches(&mut self) {
        for running in self.sessions.values_mut() {
            running.session.search("");
            running.search = None;
        }
    }

    /// The frame for an answer that `id`'s session accepted, under the
    /// shell's serial.
    pub fn search_results(&self, id: &str, results: Vec<SearchResult>) -> Option<ToShell> {
        Some(ToShell::SearchResults {
            extension: id.to_owned(),
            serial: self.sessions.get(id)?.search?,
            results,
        })
    }

    /// The event to write to an extension for a shell request, only
    /// when the session would have produced it for a shell that owned
    /// the socket itself: unknown or down extensions, keys and rows the
    /// extension did not draw yield `None`, as does a result chosen in any
    /// but its newest search. Searches go through [`Self::search`].
    pub fn route(&self, request: &FromShell) -> Option<(String, Event)> {
        let (id, event) = match request {
            FromShell::Reconnect
            | FromShell::SetRevoked { .. }
            | FromShell::SetExtensions { .. }
            | FromShell::Restart { .. }
            | FromShell::CheckExecutable { .. }
            | FromShell::Search { .. } => return None,
            FromShell::Press {
                extension,
                key,
                active,
            } => (extension, self.session(extension)?.press(key, *active)?),
            FromShell::MenuItem {
                extension,
                key,
                item,
                value,
            } => (
                extension,
                self.session(extension)?.menu_item(key, item, *value)?,
            ),
            FromShell::NotificationAction {
                extension,
                id,
                action,
            } => (
                extension,
                self.session(extension)?.notification_action(id, action)?,
            ),
            FromShell::ActivateResult {
                extension,
                serial,
                result,
            } => {
                let running = self.sessions.get(extension)?;
                if running.search != Some(*serial) {
                    return None;
                }
                (extension, running.session.activate_result(result)?)
            }
        };
        Some((id.clone(), event))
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
#[derive(Debug, Clone, PartialEq)]
pub struct Shown<'a> {
    pub contribution: &'a Contribution,
    /// False during the grace period.
    pub sensitive: bool,
}

/// What the shell knows of one extension.
#[derive(Debug, Default)]
struct ExtensionState {
    available: bool,
    /// The containment it runs with, if the broker said.
    sandbox: Option<Status>,
    /// Why it is off for the session, if it is.
    failed: Option<String>,
    contributions: BTreeMap<String, Contribution>,
}

/// The shell's side: the last snapshot plus deltas.
#[derive(Debug)]
pub struct ShellView {
    extensions: BTreeMap<String, ExtensionState>,
    /// A snapshot still arriving; the old state is drawn until it ends.
    incoming: Option<BTreeMap<String, ExtensionState>>,
    state: LinkState,
    budget: RestartBudget,
}

impl Default for ShellView {
    fn default() -> Self {
        Self {
            extensions: BTreeMap::new(),
            incoming: None,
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
            ToShell::SnapshotBegin => self.incoming = Some(BTreeMap::new()),
            ToShell::SnapshotEnd => {
                if let Some(extensions) = self.incoming.take() {
                    self.extensions = extensions;
                    self.state = LinkState::Connected;
                }
            }
            ToShell::Available { extension, sandbox } => {
                let e = self.entry(extension);
                e.available = true;
                e.sandbox = sandbox;
                e.failed = None;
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
            // Transient link events, not contribution state.
            ToShell::Notification { .. }
            | ToShell::SearchResults { .. }
            | ToShell::CopySecret { .. } => {}
            ToShell::Unavailable { extension } => {
                *self.entry(extension) = ExtensionState::default();
            }
            // `announce` is an event for the shell, not state to keep.
            ToShell::Failed {
                extension, reason, ..
            } => {
                *self.entry(extension) = ExtensionState {
                    failed: Some(reason),
                    ..ExtensionState::default()
                };
            }
            ToShell::Forgotten { extension } => {
                self.incoming
                    .as_mut()
                    .unwrap_or(&mut self.extensions)
                    .remove(&extension);
            }
        }
    }

    fn entry(&mut self, id: String) -> &mut ExtensionState {
        self.incoming
            .as_mut()
            .unwrap_or(&mut self.extensions)
            .entry(id)
            .or_default()
    }

    /// Whether the extension is running, as far as the shell knows.
    pub fn available(&self, id: &str) -> bool {
        self.state == LinkState::Connected && self.extensions.get(id).is_some_and(|e| e.available)
    }

    /// The containment the extension runs with, if it runs and the broker
    /// said.
    pub fn sandbox(&self, id: &str) -> Option<Status> {
        if !self.available(id) {
            return None;
        }
        self.extensions.get(id)?.sandbox
    }

    /// Why the extension is off for the session, if its restart budget is
    /// spent as far as the shell knows.
    pub fn failed(&self, id: &str) -> Option<&str> {
        self.extensions.get(id)?.failed.as_deref()
    }

    /// Whether the extension is enabled, running or not, as far as the
    /// shell knows.
    pub fn knows(&self, id: &str) -> bool {
        self.extensions.contains_key(id)
    }

    /// The connection to the broker dropped. Returns what to do about
    /// reconnecting; once the budget is spent the extensions are shown
    /// unavailable instead of the shell waiting forever.
    pub fn lost(&mut self, now: Instant) -> Decision {
        self.incoming = None;
        let decision = self.budget.failed(now);
        self.state = match decision {
            Decision::RestartAfter(_) => LinkState::Grace,
            Decision::Disable => LinkState::Unavailable,
        };
        decision
    }

    /// What to draw: nothing once the broker is unavailable, otherwise
    /// last-known contributions, insensitive unless connected.
    pub fn shown(&self) -> Vec<(&str, &str, Shown<'_>)> {
        if self.state == LinkState::Unavailable {
            return Vec::new();
        }
        let live = self.state == LinkState::Connected;
        self.extensions
            .iter()
            .flat_map(|(id, e)| {
                e.contributions.iter().map(move |(key, contribution)| {
                    (
                        id.as_str(),
                        key.as_str(),
                        Shown {
                            contribution,
                            sensitive: live,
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
    use crate::limits::{MAX_CONTRIBUTIONS, MAX_MENU_ITEMS};
    use crate::manifest::Manifest;
    use crate::protocol::{write_frame, Request};
    use std::path::Path;
    use std::time::Duration;

    const CONFINED: Status = Status {
        filesystem: true,
        network: true,
        dbus: crate::sandbox::Dbus::Filtered,
    };

    fn frame(value: &impl serde::Serialize) -> Vec<u8> {
        let mut wire = Vec::new();
        write_frame(&mut wire, value).unwrap();
        wire[4..].to_vec()
    }

    fn upsert(key: &str) -> ToShell {
        ToShell::Upsert {
            extension: "a".into(),
            key: key.into(),
            contribution: Contribution::Indicator {
                icon: "x".into(),
                label: "one".into(),
                tooltip: String::new(),
                area: crate::protocol::IndicatorArea::default(),
                tone: Default::default(),
            },
        }
    }

    fn keys(view: &ShellView) -> Vec<&str> {
        view.shown().iter().map(|(_, key, _)| *key).collect()
    }

    /// A view connected with one contribution, `k`, from `a`.
    fn connected() -> ShellView {
        let mut v = ShellView::new();
        for frame in [ToShell::SnapshotBegin, upsert("k"), ToShell::SnapshotEnd] {
            v.apply(frame);
        }
        v
    }

    /// A welcomed session for `id` in `hub`, with the search prefix "hi ".
    fn welcome(hub: &mut Hub, id: &str, now: Instant) {
        let manifest = Manifest::parse(
            &format!(
                "id = \"{id}\"\nname = \"Test\"\nexec = \"/bin/true\"\napi = 1\n\
                 capabilities = [\"add-panel-menu\", \"add-search-provider\"]\n\
                 search-prefix = \"hi \"\n"
            ),
            Path::new(&format!("/x/{id}.toml")),
            true,
        )
        .unwrap();
        hub.insert(
            Session::new(&manifest, &BTreeSet::<Capability>::new(), now),
            CONFINED,
        );
        let hello = frame(&Request::Hello {
            api: crate::API_VERSION,
            id: id.into(),
        });
        assert!(matches!(
            hub.session_mut(id).unwrap().handle_frame(&hello, now),
            Ok(Outcome::Welcome(_))
        ));
    }

    /// The menu that grows most on its way to the shell: a request of
    /// exactly [`MAX_FRAME`] with every row, each leaving out all it may.
    fn largest_menu(key: &str) -> Vec<u8> {
        let build = |text: usize| {
            let items: Vec<_> = (0..MAX_MENU_ITEMS)
                .map(|n| {
                    let length = text / MAX_MENU_ITEMS + usize::from(n < text % MAX_MENU_ITEMS);
                    serde_json::json!({"kind": "header", "label": "x".repeat(length)})
                })
                .collect();
            serde_json::to_vec(&serde_json::json!({
                "type": "set-panel-menu", "key": key, "icon": "x", "items": items,
            }))
            .unwrap()
        };
        let request = build(MAX_FRAME - build(0).len());
        assert_eq!(request.len(), MAX_FRAME);
        request
    }

    #[test]
    fn snapshot_replaces_and_deltas_apply() {
        let mut v = ShellView::new();
        v.apply(upsert("stale"));
        v.apply(ToShell::SnapshotBegin);
        v.apply(upsert("k"));
        assert_eq!(keys(&v), ["stale"], "drawn until the snapshot is complete");
        assert_eq!(v.state(), LinkState::Grace);
        v.apply(ToShell::SnapshotEnd);
        assert_eq!(keys(&v), ["k"]);
        assert_eq!(v.state(), LinkState::Connected);
        v.apply(ToShell::Removed {
            extension: "a".into(),
            key: "k".into(),
        });
        assert!(v.shown().is_empty());
    }

    #[test]
    fn a_snapshot_cut_short_keeps_the_last_known_state() {
        let mut v = connected();
        v.apply(ToShell::SnapshotBegin);
        v.apply(upsert("partial"));
        v.lost(Instant::now());
        assert_eq!(keys(&v), ["k"]);
        // Its end never came; a stray one must not count as a snapshot.
        v.apply(ToShell::SnapshotEnd);
        assert_eq!(v.state(), LinkState::Grace);
        assert_eq!(keys(&v), ["k"]);
    }

    #[test]
    fn grace_draws_last_known_insensitive_then_budget_spends() {
        let mut v = connected();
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
    fn set_revoked_round_trips_and_rejects_unknown_capabilities() {
        let message = FromShell::SetRevoked {
            revoked: BTreeMap::from([(
                "org.example.Test".into(),
                BTreeSet::from([Capability::AddQuickSettingsToggle]),
            )]),
        };
        let json = serde_json::json!({
            "type": "set_revoked",
            "revoked": {"org.example.Test": ["add-quick-settings-toggle"]},
        });
        assert_eq!(serde_json::to_value(&message).unwrap(), json);
        assert_eq!(
            serde_json::from_slice::<FromShell>(&frame(&message)).unwrap(),
            message
        );
        assert!(Hub::new().route(&message).is_none());

        let unknown = serde_json::json!({
            "type": "set_revoked",
            "revoked": {"org.example.Test": ["no-such-capability"]},
        });
        assert!(serde_json::from_value::<FromShell>(unknown).is_err());
    }

    #[test]
    fn set_extensions_round_trips_and_is_not_routed() {
        let message = FromShell::SetExtensions {
            manifests: vec![
                "/x/org.example.A.toml".into(),
                "/y/org.example.B.toml".into(),
            ],
        };
        let json = serde_json::json!({
            "type": "set_extensions",
            "manifests": ["/x/org.example.A.toml", "/y/org.example.B.toml"],
        });
        assert_eq!(serde_json::to_value(&message).unwrap(), json);
        assert_eq!(
            serde_json::from_slice::<FromShell>(&frame(&message)).unwrap(),
            message
        );
        assert!(Hub::new().route(&message).is_none());
    }

    #[test]
    fn check_executable_round_trips_and_is_not_routed() {
        let id = "org.example.Test";
        let message = FromShell::CheckExecutable {
            extension: id.into(),
        };
        let json = serde_json::json!({"type": "check_executable", "extension": id});
        assert_eq!(serde_json::to_value(&message).unwrap(), json);
        assert_eq!(
            serde_json::from_slice::<FromShell>(&frame(&message)).unwrap(),
            message
        );
        let mut hub = Hub::new();
        welcome(&mut hub, id, Instant::now());
        assert!(hub.route(&message).is_none());
    }

    #[test]
    fn a_forgotten_extension_is_in_no_snapshot() {
        let (running, down) = ("org.example.Running", "org.example.Down");
        let mut hub = Hub::new();
        welcome(&mut hub, running, Instant::now());
        hub.mark_down(down);
        let mut v = ShellView::new();
        hub.snapshot().into_iter().for_each(|f| v.apply(f));
        assert!(v.knows(running) && v.knows(down));

        // The deltas and a later snapshot agree.
        v.apply(hub.forget(running));
        assert!(!v.knows(running) && v.knows(down));
        v.apply(hub.forget(down));
        assert!(!v.knows(down));
        assert_eq!(
            hub.snapshot(),
            [ToShell::SnapshotBegin, ToShell::SnapshotEnd]
        );
    }

    #[test]
    fn a_down_extension_takes_its_contributions_with_it() {
        let id = "org.example.Test";
        let now = Instant::now();
        let mut hub = Hub::new();
        welcome(&mut hub, id, now);
        let menu = largest_menu("menu");
        let session = hub.session_mut(id).unwrap();
        assert!(matches!(
            session.handle_frame(&menu, now),
            Ok(Outcome::Upsert(_))
        ));
        let press = FromShell::Press {
            extension: id.into(),
            key: "menu".into(),
            active: false,
        };
        assert!(hub.route(&press).is_some());
        let mut v = ShellView::new();
        hub.snapshot().into_iter().for_each(|f| v.apply(f));
        assert!(v.available(id));
        assert_eq!(keys(&v), ["menu"]);

        // The delta and a later snapshot agree.
        v.apply(hub.mark_down(id));
        assert!(!v.available(id));
        assert!(v.shown().is_empty());
        assert!(hub.route(&press).is_none());
        assert_eq!(
            hub.snapshot(),
            [
                ToShell::SnapshotBegin,
                ToShell::Unavailable {
                    extension: id.into()
                },
                ToShell::SnapshotEnd,
            ]
        );
    }

    #[test]
    fn a_failed_extension_keeps_its_reason_until_it_starts_again() {
        let id = "org.example.Test";
        let mut hub = Hub::new();
        welcome(&mut hub, id, Instant::now());
        let mut live = ShellView::new();
        hub.snapshot().into_iter().for_each(|f| live.apply(f));
        assert_eq!(live.failed(id), None);

        // The delta and a later snapshot agree.
        live.apply(hub.mark_failed(id, "stopped responding".into()));
        let mut later = ShellView::new();
        hub.snapshot().into_iter().for_each(|f| later.apply(f));
        for view in [&live, &later] {
            assert_eq!(view.failed(id), Some("stopped responding"));
            assert!(view.knows(id) && !view.available(id));
        }

        live.apply(hub.mark_down(id));
        assert_eq!(live.failed(id), None);
        assert!(!hub
            .snapshot()
            .iter()
            .any(|f| matches!(f, ToShell::Failed { .. })));
    }

    #[test]
    fn a_failure_is_announced_until_a_frame_about_it_is_queued() {
        let id = "org.example.Test";
        let announces = |hub: &Hub| {
            hub.snapshot().iter().find_map(|f| match f {
                ToShell::Failed { announce, .. } => Some(*announce),
                _ => None,
            })
        };
        let mut hub = Hub::new();
        for _ in 0..2 {
            let delta = hub.mark_failed(id, "stopped responding".into());
            assert!(matches!(delta, ToShell::Failed { announce: true, .. }));
            // Neither the dropped delta nor an unsent snapshot counts.
            assert_eq!(announces(&hub), Some(true));
            assert_eq!(announces(&hub), Some(true));
            hub.queued(&delta);
            assert_eq!(announces(&hub), Some(false));
            // Restarted, a second failure is a new one.
            hub.mark_down(id);
            assert_eq!(announces(&hub), None);
        }
    }

    #[test]
    fn the_sandbox_status_lasts_as_long_as_the_process() {
        let id = "org.example.Test";
        let mut hub = Hub::new();
        welcome(&mut hub, id, Instant::now());
        let mut v = ShellView::new();
        hub.snapshot().into_iter().for_each(|f| v.apply(f));
        assert_eq!(v.sandbox(id), Some(CONFINED));
        let delta = hub.available(id).unwrap();
        for down in [
            hub.mark_down(id),
            hub.mark_failed(id, "crashed".into()),
            hub.forget(id),
        ] {
            v.apply(delta.clone());
            assert_eq!(v.sandbox(id), Some(CONFINED));
            v.apply(down);
            assert_eq!(v.sandbox(id), None);
        }
        assert_eq!(hub.available(id), None);

        // Nothing runs, as far as the shell knows, without the link.
        v.apply(delta);
        v.lost(Instant::now());
        assert_eq!(v.sandbox(id), None);
    }

    #[test]
    fn frames_without_the_sandbox_or_announce_fields_still_parse() {
        let parse = |json| serde_json::from_value::<ToShell>(json).unwrap();
        assert_eq!(
            parse(serde_json::json!({"type": "available", "extension": "a"})),
            ToShell::Available {
                extension: "a".into(),
                sandbox: None,
            }
        );
        assert_eq!(
            parse(serde_json::json!({"type": "failed", "extension": "a", "reason": "crashed"})),
            ToShell::Failed {
                extension: "a".into(),
                reason: "crashed".into(),
                announce: false,
            }
        );
    }

    /// `id` answers its search `serial` with one row, `row`: what the shell
    /// is sent for it.
    fn answer(hub: &mut Hub, id: &str, serial: u64, row: &str) -> Option<ToShell> {
        let request = frame(&Request::SearchResults {
            serial,
            results: vec![result(row)],
        });
        let session = hub.session_mut(id).unwrap();
        match session.handle_frame(&request, Instant::now()).unwrap() {
            Outcome::SearchResults(results) => hub.search_results(id, results),
            Outcome::Nothing => None,
            other => panic!("{other:?}"),
        }
    }

    fn result(id: &str) -> SearchResult {
        SearchResult {
            id: id.into(),
            label: "Row".into(),
            subtitle: String::new(),
            icon: String::new(),
        }
    }

    fn choose(hub: &Hub, id: &str, serial: u64, result: &str) -> Option<(String, Event)> {
        hub.route(&FromShell::ActivateResult {
            extension: id.into(),
            serial,
            result: result.into(),
        })
    }

    #[test]
    fn a_search_answer_carries_the_shells_serial() {
        let id = "org.example.Test";
        let mut hub = Hub::new();
        assert_eq!(hub.search(id, 6, "hi lap"), None, "not running");
        welcome(&mut hub, id, Instant::now());
        assert_eq!(hub.search(id, 7, "lap"), None, "not addressed");
        let asked = |serial, term: &str| {
            Some(Event::Search {
                serial,
                terms: vec![term.into()],
            })
        };
        // The extension sees its session's count, not the shell's.
        assert_eq!(hub.search(id, 70, "hi lap"), asked(1, "lap"));
        assert_eq!(hub.search(id, 71, "hi top"), asked(2, "top"));
        assert_eq!(answer(&mut hub, id, 1, "stale"), None);
        assert_eq!(choose(&hub, id, 71, "stale"), None);
        let results = ToShell::SearchResults {
            extension: id.into(),
            serial: 71,
            results: vec![result("a")],
        };
        assert_eq!(answer(&mut hub, id, 2, "a"), Some(results));
        assert_eq!(answer(&mut hub, id, 2, "b"), None, "one answer each");

        let chosen = Event::ActivateResult { id: "a".into() };
        assert_eq!(choose(&hub, id, 71, "a"), Some((id.to_owned(), chosen)));
        assert_eq!(choose(&hub, id, 70, "a"), None, "an old serial");
        assert_eq!(choose(&hub, id, 71, "b"), None, "never sent");
    }

    #[test]
    fn a_search_ends_with_its_text_its_session_and_its_shell() {
        type End = fn(&mut Hub, &str);
        let cleared: End = |hub, id| assert_eq!(hub.search(id, 2, ""), None);
        let shell_gone: End = |hub, _| hub.end_searches();
        let relaunched: End = |hub, id| {
            hub.mark_down(id);
            welcome(hub, id, Instant::now());
        };
        let down: End = |hub, id| {
            hub.mark_down(id);
        };
        let failed: End = |hub, id| {
            hub.mark_failed(id, "crashed".into());
        };
        let forgotten: End = |hub, id| {
            hub.forget(id);
        };
        let id = "org.example.Test";
        for (name, end) in [
            ("cleared", cleared),
            ("shell gone", shell_gone),
            ("relaunched", relaunched),
            ("down", down),
            ("failed", failed),
            ("forgotten", forgotten),
        ] {
            for answered in [false, true] {
                let mut hub = Hub::new();
                welcome(&mut hub, id, Instant::now());
                hub.search(id, 1, "hi lap").unwrap();
                if answered {
                    assert!(answer(&mut hub, id, 1, "a").is_some());
                }
                end(&mut hub, id);
                if hub.session_mut(id).is_some() {
                    assert_eq!(answer(&mut hub, id, 1, "a"), None, "{name}");
                }
                assert_eq!(hub.search_results(id, vec![result("a")]), None, "{name}");
                assert_eq!(choose(&hub, id, 1, "a"), None, "{name}");
            }
        }
    }

    #[test]
    fn search_messages_round_trip() {
        let search = FromShell::Search {
            extension: "a".into(),
            serial: 3,
            query: "hi lap".into(),
        };
        assert_eq!(
            serde_json::to_value(&search).unwrap(),
            serde_json::json!({
                "type": "search", "extension": "a", "serial": 3, "query": "hi lap",
            })
        );
        assert!(Hub::new().route(&search).is_none());
        let chosen = FromShell::ActivateResult {
            extension: "a".into(),
            serial: 3,
            result: "r".into(),
        };
        for message in [search, chosen] {
            assert_eq!(
                serde_json::from_slice::<FromShell>(&frame(&message)).unwrap(),
                message
            );
        }
        let results = ToShell::SearchResults {
            extension: "a".into(),
            serial: 3,
            results: vec![result("r")],
        };
        assert_eq!(
            serde_json::from_slice::<ToShell>(&frame(&results)).unwrap(),
            results
        );
    }

    #[test]
    fn a_full_extension_leaves_the_others_their_own_allowance() {
        let (full, other) = ("org.example.Full", "org.example.Other");
        let now = Instant::now();
        let mut hub = Hub::new();
        welcome(&mut hub, full, now);
        welcome(&mut hub, other, now);
        for id in [full, other] {
            for n in 0..MAX_CONTRIBUTIONS {
                let menu = largest_menu(&format!("menu-{n}"));
                let outcome = hub.session_mut(id).unwrap().handle_frame(&menu, now);
                assert!(matches!(outcome, Ok(Outcome::Upsert(_))), "{outcome:?}");
            }
        }

        // Every frame fits the link and reads back.
        let mut wire = Vec::new();
        for message in hub.snapshot() {
            write_link_frame(&mut wire, &message).unwrap();
        }
        let mut reader = link_reader();
        let mut wire = wire.as_slice();
        let mut v = ShellView::new();
        while let Ok(Some(frame)) = reader.read_frame(&mut wire) {
            v.apply(serde_json::from_slice(&frame).unwrap());
        }
        assert_eq!(v.state(), LinkState::Connected);
        assert_eq!(v.shown().len(), 2 * MAX_CONTRIBUTIONS);
    }
}
