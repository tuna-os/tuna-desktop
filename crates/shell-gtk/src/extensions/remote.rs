//! The shell's side of the stand-alone extension broker (ADR 0014).
//!
//! When the session hands the shell [`RECONNECT_SOCKET_ENV`], the broker
//! owns every installed extension's process and session, and the shell only
//! draws what the broker reports. [`Remote`] is that view, free of GTK and I/O:
//! [`Remote::changes`] says what to draw, dim or take away. [`connect`]
//! does the socket's reading and writing on threads of its own, never on
//! the main loop.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender};
use std::time::{Duration, Instant};

use tuna_extension::broker::{search_terms, Contribution};
use tuna_extension::broker_process::RECONNECT_SOCKET_ENV;
use tuna_extension::limits::{HEARTBEAT_SECONDS, MAX_QUEUED_EVENTS};
use tuna_extension::link::{link_reader, FromShell, LinkState, ShellView, Shown, ToShell};
use tuna_extension::protocol::{write_frame, FrameError};
use tuna_extension::sandbox::Status;
use tuna_extension::supervisor::Decision;
use tuna_extension::Capability;

use super::host::SHELL;
use super::registry::{Registry, State};

/// How long one attempt waits for the broker's socket before it counts
/// as a lost link, so a broker that is just starting costs no budget.
const PATIENCE: Duration = Duration::from_secs(3);
const RETRY: Duration = Duration::from_millis(50);

/// Why every extension is off once the link's budget is spent.
pub const UNAVAILABLE: &str = "is unavailable: the extension broker stopped";

/// From the link's threads.
pub enum LinkEvent {
    /// Connected; frames queued here are written to the broker.
    Connected(SyncSender<Vec<u8>>),
    Frame(Vec<u8>),
    Lost(String),
}

/// What the host must do to a contribution's widgets.
#[derive(Debug, PartialEq)]
pub enum Change {
    Draw {
        id: String,
        key: String,
        contribution: Contribution,
        sensitive: bool,
    },
    Sensitive {
        id: String,
        key: String,
        sensitive: bool,
    },
    Undraw {
        id: String,
        key: String,
    },
}

pub struct Remote {
    pub socket: PathBuf,
    view: ShellView,
    /// The broker is part way through a snapshot.
    in_snapshot: bool,
    out: Option<SyncSender<Vec<u8>>>,
    /// The extensions the shell will show. The broker's first snapshot may
    /// still hold one that is now quarantined, whose data may be what
    /// crashed the last shell.
    allowed: BTreeSet<String>,
    /// What the widgets show, by extension and key.
    drawn: BTreeMap<(String, String), (Contribution, bool)>,
    /// When each running extension came up: the later owns a contested
    /// decoration.
    started: BTreeMap<String, u64>,
    /// Failures the broker asked to announce that the user has not been
    /// told of. The broker asks once, so they outlive a link lost before
    /// the snapshot that carried them was complete.
    unannounced: BTreeSet<String>,
    /// The newest search's serial. It outlives the link, so no answer to an
    /// older search can pass for one to this.
    search_serial: u64,
    /// The extensions the newest search was sent to, less those gone since.
    asked: BTreeSet<String>,
}

impl Remote {
    /// The session's broker, if it runs one.
    pub fn from_env() -> Option<Self> {
        std::env::var_os(RECONNECT_SOCKET_ENV)
            .filter(|path| !path.is_empty())
            .map(Self::new)
    }

    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
            view: ShellView::new(),
            in_snapshot: false,
            out: None,
            allowed: BTreeSet::new(),
            drawn: BTreeMap::new(),
            started: BTreeMap::new(),
            unannounced: BTreeSet::new(),
            search_serial: 0,
            asked: BTreeSet::new(),
        }
    }

    /// Whether the budget for reconnecting is spent.
    pub fn unavailable(&self) -> bool {
        self.view.state() == LinkState::Unavailable
    }

    pub fn running(&self, id: &str) -> bool {
        self.view.available(id)
    }

    /// The containment `id` runs with, if it runs and the broker said.
    pub fn sandbox(&self, id: &str) -> Option<Status> {
        self.view.sandbox(id)
    }

    /// What the broker says of `id`, or that the broker itself is gone.
    /// `None` while the extension is starting or restarting.
    pub fn reported(&self, id: &str) -> Option<State> {
        if self.unavailable() {
            Some(State::Failed(UNAVAILABLE.to_owned()))
        } else if let Some(reason) = self.view.failed(id) {
            Some(State::Failed(reason.to_owned()))
        } else {
            self.running(id).then_some(State::Running)
        }
    }

    pub fn allows(&self, id: &str) -> bool {
        self.allowed.contains(id)
    }

    fn shown(&self) -> impl Iterator<Item = (&str, &str, Shown<'_>)> {
        let shown = self.view.shown().into_iter();
        shown.filter(|(id, _, _)| self.allows(id))
    }

    pub fn contribution(&self, id: &str, key: &str) -> Option<&Contribution> {
        self.shown()
            .find(|(i, k, _)| *i == id && *k == key)
            .map(|(_, _, shown)| shown.contribution)
    }

    /// Every drawn contribution, with its extension and when that started.
    pub fn contributions(&self) -> Vec<(&str, u64, &Contribution)> {
        self.shown()
            .map(|(id, _, shown)| {
                let started = self.started.get(id).copied().unwrap_or(0);
                (id, started, shown.contribution)
            })
            .collect()
    }

    pub fn connected(&mut self, out: SyncSender<Vec<u8>>, registry: &Registry) {
        self.out = Some(out);
        self.send_settings(registry);
        // One may have been replaced while there was no link.
        for id in self.allowed.clone() {
            self.check_executable(&id);
        }
    }

    /// The executable of `id` may have been replaced: the broker, which
    /// knows the one it launched, relaunches `id` if so. One it does not
    /// run is not asked about.
    pub fn check_executable(&mut self, id: &str) {
        if self.allows(id) {
            self.send(&FromShell::CheckExecutable {
                extension: id.to_owned(),
            });
        }
    }

    /// Tell the broker what the user revoked and which extensions to run,
    /// in that order: it launches nothing before it knows the first.
    pub fn send_settings(&mut self, registry: &Registry) {
        self.allowed = registry
            .brokered_entries()
            .map(|(id, _)| id.clone())
            .collect();
        for message in settings_messages(registry) {
            if !self.send(&message) {
                return;
            }
        }
    }

    /// Queue `message`. A broker that stopped reading loses the link.
    pub fn send(&mut self, message: &FromShell) -> bool {
        let Some(out) = self.out.as_ref() else {
            return false;
        };
        let mut frame = Vec::new();
        if let Err(error) = write_frame(&mut frame, message) {
            eprintln!("{SHELL}: extension broker: message not sent: {error}");
            return false;
        }
        if out.try_send(frame).is_err() {
            // The writer closes the socket, which the reader reports.
            self.out = None;
            return false;
        }
        true
    }

    /// The search prefix of `id`, if it runs and may be asked.
    fn search_prefix<'a>(&self, registry: &'a Registry, id: &str) -> Option<&'a str> {
        if !self.allows(id) || !self.running(id) {
            return None;
        }
        let (_, entry) = registry.brokered_entries().find(|(i, _)| *i == id)?;
        let manifest = &entry.installed.manifest;
        let search = Capability::AddSearchProvider;
        let granted =
            manifest.capabilities.contains(&search) && !registry.revoked(id).contains(&search);
        manifest.search_prefix.as_deref().filter(|_| granted)
    }

    /// The overview's search text is now `query`. It is sent only to the
    /// extensions it addresses, which are returned; one asked before that
    /// it no longer addresses is told its search is over.
    pub fn search(&mut self, query: &str, registry: &Registry) -> Vec<String> {
        self.search_serial += 1;
        let addressed: BTreeSet<String> = registry
            .brokered_entries()
            .map(|(id, _)| id)
            .filter(|id| {
                self.search_prefix(registry, id)
                    .is_some_and(|prefix| search_terms(prefix, query).is_some())
            })
            .cloned()
            .collect();
        for id in std::mem::take(&mut self.asked) {
            if !addressed.contains(&id) {
                self.send_search(&id, "");
            }
        }
        for id in addressed {
            if self.send_search(&id, query) {
                self.asked.insert(id);
            }
        }
        self.asked.iter().cloned().collect()
    }

    fn send_search(&mut self, id: &str, query: &str) -> bool {
        self.send(&FromShell::Search {
            extension: id.to_owned(),
            serial: self.search_serial,
            query: query.to_owned(),
        })
    }

    /// Whether an answer of `id` to search `serial` is one to draw.
    pub fn awaits_answer(&self, id: &str, serial: u64) -> bool {
        serial == self.search_serial && self.asked.contains(id)
    }

    /// The user chose the row `result` of `id`'s answer to the newest search.
    pub fn activate_result(&mut self, id: &str, result: &str) {
        if self.asked.contains(id) {
            self.send(&FromShell::ActivateResult {
                extension: id.to_owned(),
                serial: self.search_serial,
                result: result.to_owned(),
            });
        }
    }

    /// The extensions asked that can no longer answer or be chosen from,
    /// each once: their rows must go. They are not asked again before the
    /// search text changes.
    pub fn take_gone(&mut self, registry: &Registry) -> Vec<String> {
        let gone: Vec<String> = self
            .asked
            .iter()
            .filter(|id| self.search_prefix(registry, id).is_none())
            .cloned()
            .collect();
        self.asked.retain(|id| !gone.contains(id));
        gone
    }

    pub fn apply(&mut self, frame: ToShell) {
        match &frame {
            ToShell::SnapshotBegin => self.in_snapshot = true,
            ToShell::SnapshotEnd => self.in_snapshot = false,
            ToShell::Failed {
                extension,
                announce: true,
                ..
            } => {
                self.unannounced.insert(extension.clone());
            }
            ToShell::Available { extension, .. }
            | ToShell::Unavailable { extension }
            | ToShell::Forgotten { extension } => {
                self.unannounced.remove(extension);
            }
            _ => {}
        }
        self.view.apply(frame);
    }

    /// The failures to tell the user of now, each once. A snapshot counts
    /// once complete.
    pub fn take_announced(&mut self) -> BTreeSet<String> {
        if self.in_snapshot || self.view.state() != LinkState::Connected {
            return BTreeSet::new();
        }
        std::mem::take(&mut self.unannounced)
    }

    pub fn lost(&mut self, now: Instant) -> Decision {
        self.out = None;
        self.in_snapshot = false;
        self.view.lost(now)
    }

    /// What changed since the last call. A snapshot counts once complete.
    pub fn changes(&mut self) -> Vec<Change> {
        if self.in_snapshot {
            return Vec::new();
        }
        let mut shown = self.view.shown();
        shown.retain(|(id, _, _)| self.allowed.contains(*id));
        let mut changes = Vec::new();
        self.drawn.retain(|(id, key), _| {
            let kept = shown.iter().any(|(i, k, _)| i == id && k == key);
            if !kept {
                changes.push(Change::Undraw {
                    id: id.clone(),
                    key: key.clone(),
                });
            }
            kept
        });
        for (id, key, now) in shown {
            let slot = (id.to_owned(), key.to_owned());
            match self.drawn.get_mut(&slot) {
                Some((old, sensitive)) if old == now.contribution => {
                    if *sensitive != now.sensitive {
                        *sensitive = now.sensitive;
                        changes.push(Change::Sensitive {
                            id: slot.0,
                            key: slot.1,
                            sensitive: now.sensitive,
                        });
                    }
                }
                _ => {
                    let contribution = now.contribution.clone();
                    self.drawn
                        .insert(slot.clone(), (contribution.clone(), now.sensitive));
                    changes.push(Change::Draw {
                        id: slot.0,
                        key: slot.1,
                        contribution,
                        sensitive: now.sensitive,
                    });
                }
            }
        }
        changes
    }

    /// Note which of `ids` run now, for [`Self::contributions`]' order.
    /// `last_start` also counts the starts of the shell's own extensions, so
    /// that the two compare.
    pub fn note_running<'a>(
        &mut self,
        ids: impl Iterator<Item = &'a String>,
        last_start: &Cell<u64>,
    ) {
        if self.view.state() != LinkState::Connected || self.in_snapshot {
            return;
        }
        for id in ids {
            if !self.view.available(id) {
                self.started.remove(id);
            } else if !self.started.contains_key(id) {
                last_start.set(last_start.get() + 1);
                self.started.insert(id.clone(), last_start.get());
            }
        }
    }
}

/// The whole of what the user set, revocations first.
fn settings_messages(registry: &Registry) -> [FromShell; 2] {
    [
        FromShell::SetRevoked {
            revoked: registry.all_revoked().clone(),
        },
        FromShell::SetExtensions {
            manifests: registry
                .brokered_entries()
                .map(|(_, e)| e.installed.path.clone())
                .collect(),
        },
    ]
}

/// Connect to the broker and report on `report`, which returns false once
/// nobody listens. Ends with one [`LinkEvent::Lost`].
pub fn connect(socket: &Path, report: impl Fn(LinkEvent) -> bool + Send + 'static) {
    let socket = socket.to_owned();
    let spawned = std::thread::Builder::new()
        .name("tuna-ext-link".into())
        .spawn(move || {
            let why = match run_link(&socket, PATIENCE, &report) {
                Ok(()) => return,
                Err(why) => why,
            };
            report(LinkEvent::Lost(why));
        });
    if let Err(error) = spawned {
        eprintln!("{SHELL}: extension broker link: {error}");
    }
}

fn run_link(
    socket: &Path,
    patience: Duration,
    report: &impl Fn(LinkEvent) -> bool,
) -> Result<(), String> {
    let mut stream = open(socket, patience).map_err(|e| format!("cannot connect: {e}"))?;
    let writer = stream.try_clone().map_err(|e| e.to_string())?;
    let (out, queued) = std::sync::mpsc::sync_channel(MAX_QUEUED_EVENTS);
    std::thread::Builder::new()
        .name("tuna-ext-send".into())
        .spawn(move || write_frames(writer, &queued))
        .map_err(|e| e.to_string())?;
    if !report(LinkEvent::Connected(out)) {
        return Ok(());
    }
    let mut frames = link_reader();
    loop {
        match frames.read_frame(&mut stream) {
            Ok(Some(frame)) => {
                if !report(LinkEvent::Frame(frame)) {
                    return Ok(());
                }
            }
            Ok(None) => {}
            Err(FrameError::Closed) => return Err("the broker closed the link".into()),
            Err(FrameError::Io(error)) => return Err(error.to_string()),
            Err(error) => return Err(error.to_string()),
        }
    }
}

/// Connect, waiting up to `patience` for the socket to appear.
fn open(socket: &Path, patience: Duration) -> io::Result<UnixStream> {
    let deadline = Instant::now() + patience;
    loop {
        match UnixStream::connect(socket) {
            Err(_) if Instant::now() < deadline => std::thread::sleep(RETRY),
            result => return result,
        }
    }
}

/// Write queued frames until the queue closes or the broker stops reading.
fn write_frames(mut stream: UnixStream, queued: &Receiver<Vec<u8>>) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(HEARTBEAT_SECONDS)));
    while let Ok(frame) = queued.recv() {
        if stream.write_all(&frame).is_err() {
            break;
        }
    }
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

#[cfg(test)]
mod tests {
    use super::super::crash_guard::Recovery;
    use super::super::registry::{Action, Settings};
    use super::*;
    use std::os::unix::net::UnixListener;
    use tuna_extension::discovery::{Found, Installed, Origin};
    use tuna_extension::protocol::{FrameReader, IndicatorArea};
    use tuna_extension::Manifest;

    const A: &str = "org.example.A";
    const B: &str = "org.example.B";

    fn cell(label: &str) -> Contribution {
        Contribution::Indicator {
            icon: "x".into(),
            label: label.into(),
            tooltip: String::new(),
            area: IndicatorArea::Panel,
            tone: Default::default(),
        }
    }

    fn upsert(label: &str) -> ToShell {
        ToShell::Upsert {
            extension: A.into(),
            key: "k".into(),
            contribution: cell(label),
        }
    }

    fn draw(label: &str) -> Change {
        Change::Draw {
            id: A.into(),
            key: "k".into(),
            contribution: cell(label),
            sensitive: true,
        }
    }

    fn sensitive(sensitive: bool) -> Change {
        Change::Sensitive {
            id: A.into(),
            key: "k".into(),
            sensitive,
        }
    }

    /// A shell's view that has sent its settings for `registry`.
    fn remote(registry: &Registry) -> Remote {
        let mut remote = Remote::new("/x");
        remote.send_settings(registry);
        remote
    }

    fn snapshot(remote: &mut Remote, label: &str) {
        for frame in [ToShell::SnapshotBegin, upsert(label)] {
            remote.apply(frame);
            assert_eq!(remote.changes(), [], "not before the snapshot ends");
        }
        remote.apply(ToShell::SnapshotEnd);
    }

    /// A and B installed and enabled, A's indicator revoked. Both answer
    /// searches: A those after "aa ", B those after "bb ".
    fn registry(recovery: &Recovery) -> Registry {
        let extensions = [A, B]
            .map(|id| {
                let path = PathBuf::from(format!("/x/{id}.toml"));
                let prefix = if id == A { "aa " } else { "bb " };
                let text = format!(
                    "id = \"{id}\"\nname = \"{id}\"\nexec = \"/bin/true\"\napi = 1\n\
                     capabilities = [\"add-search-provider\"]\nsearch-prefix = \"{prefix}\"\n"
                );
                let manifest = Manifest::parse(&text, &path, true).unwrap();
                let origin = Origin::User;
                (
                    id.to_owned(),
                    Installed {
                        manifest,
                        path,
                        origin,
                    },
                )
            })
            .into();
        let mut registry = Registry::default();
        registry.recover(recovery);
        registry.reconcile(
            Found {
                extensions,
                problems: Vec::new(),
            },
            Settings {
                enabled: [A, B].map(str::to_owned).into(),
                revoked: [(A.to_owned(), BTreeSet::from([Capability::AddIndicator]))].into(),
                ..Settings::default()
            },
        );
        registry
    }

    /// Change the settings with the same extensions installed.
    fn apply_settings(registry: &mut Registry, settings: Settings) {
        let extensions = registry.entries().iter();
        let extensions = extensions.map(|(id, e)| (id.clone(), e.installed.clone()));
        let found = Found {
            extensions: extensions.collect(),
            problems: Vec::new(),
        };
        registry.reconcile(found, settings);
    }

    fn manifests(registry: &Registry) -> Vec<PathBuf> {
        match settings_messages(registry) {
            [FromShell::SetRevoked { .. }, FromShell::SetExtensions { manifests }] => manifests,
            other => panic!("revocations must come first: {other:?}"),
        }
    }

    #[test]
    fn remote_draws_only_what_changed() {
        let mut remote = remote(&registry(&Recovery::default()));
        snapshot(&mut remote, "one");
        assert_eq!(remote.changes(), [draw("one")]);
        assert_eq!(remote.changes(), []);
        remote.apply(upsert("two"));
        assert_eq!(remote.changes(), [draw("two")]);
        remote.apply(ToShell::Unavailable {
            extension: A.into(),
        });
        let undraw = Change::Undraw {
            id: A.into(),
            key: "k".into(),
        };
        assert_eq!(remote.changes(), [undraw]);
    }

    #[test]
    fn remote_grace_makes_contributions_insensitive_until_the_snapshot() {
        let mut remote = remote(&registry(&Recovery::default()));
        snapshot(&mut remote, "one");
        remote.changes();
        assert!(remote.running(A));
        assert!(matches!(
            remote.lost(Instant::now()),
            Decision::RestartAfter(_)
        ));
        assert_eq!(remote.changes(), [sensitive(false)]);
        assert!(!remote.running(A));
        snapshot(&mut remote, "one");
        assert_eq!(remote.changes(), [sensitive(true)]);
    }

    #[test]
    fn remote_draws_nothing_once_the_budget_is_spent() {
        let mut remote = remote(&registry(&Recovery::default()));
        snapshot(&mut remote, "one");
        remote.changes();
        let now = Instant::now();
        while remote.lost(now) != Decision::Disable {}
        assert!(remote.unavailable());
        let undraw = Change::Undraw {
            id: A.into(),
            key: "k".into(),
        };
        assert_eq!(remote.changes(), [undraw]);
        assert!(remote.contribution(A, "k").is_none());
    }

    #[test]
    fn remote_leaves_out_quarantined_extensions() {
        let all = registry(&Recovery::default());
        assert_eq!(
            manifests(&all),
            [
                PathBuf::from("/x/org.example.A.toml"),
                "/x/org.example.B.toml".into()
            ]
        );
        let held = registry(&Recovery {
            quarantined: [A.to_owned()].into(),
            ..Recovery::default()
        });
        assert_eq!(manifests(&held), [PathBuf::from("/x/org.example.B.toml")]);
        let safe = registry(&Recovery {
            safe_mode: true,
            ..Recovery::default()
        });
        assert!(manifests(&safe).is_empty());
    }

    /// The broker answers a new shell with what it still runs, perhaps
    /// before it has read that the extension is now held back.
    #[test]
    fn remote_never_draws_a_quarantined_extensions_last_data() {
        let mut held = remote(&registry(&Recovery {
            quarantined: [A.to_owned()].into(),
            ..Recovery::default()
        }));
        snapshot(&mut held, "poison");
        assert_eq!(held.changes(), []);
        assert!(held.contributions().is_empty());
        assert!(held.contribution(A, "k").is_none());
        assert!(!held.allows(A) && held.allows(B));
    }

    /// The shell's own extensions, under development, share the count: the
    /// later start wins a contested decoration.
    #[test]
    fn remote_starts_are_counted_with_the_shells_own() {
        let registry = registry(&Recovery::default());
        let mut remote = remote(&registry);
        let last_start = Cell::new(7);
        snapshot(&mut remote, "one");
        for _ in 0..2 {
            remote.note_running(registry.entries().keys(), &last_start);
            assert_eq!(remote.contributions(), [(A, 8, &cell("one"))]);
            assert_eq!(last_start.get(), 8);
        }
    }

    fn failed(announce: bool) -> ToShell {
        ToShell::Failed {
            extension: A.into(),
            reason: "stopped responding".into(),
            announce,
        }
    }

    /// The notices the shell posts for what `remote` has been told.
    fn notices(remote: &mut Remote, registry: &mut Registry) -> Vec<Action> {
        let announced = remote.take_announced();
        let mut actions = registry.follow_broker(|id| remote.reported(id), &announced);
        actions.retain(|action| matches!(action, Action::Notice { .. }));
        actions
    }

    /// The notice for A, worded as when the shell runs the extension.
    fn turned_off() -> Action {
        Action::Notice {
            id: A.into(),
            title: format!("“{A}” was turned off"),
            body: "The extension stopped responding and kept failing. It stays off until \
                   you restart it or log in again."
                .into(),
        }
    }

    #[test]
    fn remote_posts_one_notice_for_each_announced_failure() {
        let mut registry = registry(&Recovery::default());
        let mut remote = remote(&registry);
        snapshot(&mut remote, "one");
        assert_eq!(notices(&mut remote, &mut registry), []);
        for _ in 0..2 {
            remote.apply(ToShell::Unavailable {
                extension: A.into(),
            });
            assert_eq!(notices(&mut remote, &mut registry), []);
            remote.apply(failed(true));
            assert_eq!(notices(&mut remote, &mut registry), [turned_off()]);
            assert_eq!(notices(&mut remote, &mut registry), []);
            // Nor again with a later snapshot.
            for frame in [ToShell::SnapshotBegin, failed(false), ToShell::SnapshotEnd] {
                remote.apply(frame);
                assert_eq!(notices(&mut remote, &mut registry), []);
            }
        }
    }

    #[test]
    fn remote_posts_a_snapshots_notice_once_it_is_complete() {
        let mut registry = registry(&Recovery::default());
        let mut remote = remote(&registry);
        for frame in [ToShell::SnapshotBegin, failed(true)] {
            remote.apply(frame);
            assert_eq!(notices(&mut remote, &mut registry), []);
        }
        // The link drops first, and the broker does not ask again.
        remote.lost(Instant::now());
        assert_eq!(notices(&mut remote, &mut registry), []);
        for frame in [ToShell::SnapshotBegin, failed(false)] {
            remote.apply(frame);
            assert_eq!(notices(&mut remote, &mut registry), []);
        }
        remote.apply(ToShell::SnapshotEnd);
        assert_eq!(notices(&mut remote, &mut registry), [turned_off()]);
    }

    #[test]
    fn remote_posts_no_notice_for_a_quarantined_or_disabled_extension() {
        let quarantined = registry(&Recovery {
            quarantined: [A.to_owned()].into(),
            ..Recovery::default()
        });
        let mut disabled = registry(&Recovery::default());
        apply_settings(&mut disabled, Settings::default());
        for mut registry in [quarantined, disabled] {
            let mut remote = remote(&registry);
            for frame in [ToShell::SnapshotBegin, failed(true), ToShell::SnapshotEnd] {
                remote.apply(frame);
                assert_eq!(notices(&mut remote, &mut registry), []);
            }
        }
    }

    #[test]
    fn remote_posts_no_notice_when_the_broker_is_unavailable() {
        let mut registry = registry(&Recovery::default());
        let mut remote = remote(&registry);
        snapshot(&mut remote, "one");
        // Not even for a failure whose snapshot was cut short.
        remote.apply(ToShell::SnapshotBegin);
        remote.apply(failed(true));
        let now = Instant::now();
        while remote.lost(now) != Decision::Disable {
            assert_eq!(notices(&mut remote, &mut registry), []);
        }
        assert_eq!(notices(&mut remote, &mut registry), []);
        let state = &registry.entry(A).unwrap().state;
        assert_eq!(state.held(), Some(UNAVAILABLE));
    }

    /// `remote` linked to a broker that runs A and B, and what it is sent.
    fn searching(registry: &Registry) -> (Remote, Receiver<Vec<u8>>) {
        let mut remote = Remote::new("/x");
        let (out, sent) = std::sync::mpsc::sync_channel(32);
        remote.connected(out, registry);
        for frame in [
            ToShell::SnapshotBegin,
            available(A),
            available(B),
            ToShell::SnapshotEnd,
        ] {
            remote.apply(frame);
        }
        searches(&sent);
        (remote, sent)
    }

    fn available(id: &str) -> ToShell {
        ToShell::Available {
            extension: id.into(),
            sandbox: None,
        }
    }

    /// The searches sent since the last call: (extension, serial, query).
    fn searches(sent: &Receiver<Vec<u8>>) -> Vec<(String, u64, String)> {
        sent.try_iter()
            .filter_map(|frame| match serde_json::from_slice(&frame[4..]).unwrap() {
                FromShell::Search {
                    extension,
                    serial,
                    query,
                } => Some((extension, serial, query)),
                _ => None,
            })
            .collect()
    }

    fn query(id: &str, serial: u64, query: &str) -> (String, u64, String) {
        (id.into(), serial, query.into())
    }

    #[test]
    fn remote_sends_a_search_only_to_the_extensions_it_addresses() {
        let registry = registry(&Recovery::default());
        let (mut remote, sent) = searching(&registry);
        for typed in ["", "a", "aa", "aa ", "password", "my aa x"] {
            assert!(remote.search(typed, &registry).is_empty());
            assert_eq!(searches(&sent), [], "{typed:?} crossed the link");
        }
        assert_eq!(remote.search("AA x", &registry), [A]);
        assert_eq!(searches(&sent), [query(A, 7, "AA x")]);
        assert!(remote.awaits_answer(A, 7));
        assert!(!remote.awaits_answer(A, 6), "an older search");
        assert!(!remote.awaits_answer(B, 7), "not asked");
        // Turning to B ends A's search, and tells A nothing of B's.
        assert_eq!(remote.search("bb y", &registry), [B]);
        assert_eq!(searches(&sent), [query(A, 8, ""), query(B, 8, "bb y")]);
        assert!(!remote.awaits_answer(A, 8));
        remote.activate_result(A, "row");
        assert!(sent.try_recv().is_err(), "not asked, nothing to choose");
        assert!(remote.search("", &registry).is_empty());
        assert_eq!(searches(&sent), [query(B, 9, "")]);
    }

    #[test]
    fn remote_drops_a_search_with_its_extension_or_its_link() {
        let down = [
            ToShell::Unavailable {
                extension: A.into(),
            },
            failed(false),
            ToShell::Forgotten {
                extension: A.into(),
            },
        ];
        for frame in down {
            let registry = registry(&Recovery::default());
            let (mut remote, sent) = searching(&registry);
            remote.search("aa x", &registry);
            assert!(remote.take_gone(&registry).is_empty());
            remote.apply(frame);
            assert_eq!(remote.take_gone(&registry), [A]);
            assert!(remote.take_gone(&registry).is_empty(), "once");
            // Back, it is not asked until the text changes.
            remote.apply(available(A));
            assert!(!remote.awaits_answer(A, 1));
            assert_eq!(searches(&sent), [query(A, 1, "aa x")]);
            assert_eq!(remote.search("aa xy", &registry), [A]);
        }

        let registry = registry(&Recovery::default());
        let (mut remote, sent) = searching(&registry);
        remote.search("aa x", &registry);
        remote.lost(Instant::now());
        assert_eq!(remote.take_gone(&registry), [A]);
        searches(&sent);
        assert!(remote.search("aa xy", &registry).is_empty(), "no link");
        // The serial goes on with the next link.
        let (out, sent) = std::sync::mpsc::sync_channel(32);
        remote.connected(out, &registry);
        for frame in [ToShell::SnapshotBegin, available(A), ToShell::SnapshotEnd] {
            assert!(remote.search("aa x", &registry).is_empty(), "no snapshot");
            remote.apply(frame);
        }
        searches(&sent);
        assert_eq!(remote.search("aa x", &registry), [A]);
        assert_eq!(searches(&sent), [query(A, 6, "aa x")]);
    }

    #[test]
    fn remote_asks_no_disabled_revoked_or_quarantined_extension() {
        let enabled = Settings {
            enabled: [A, B].map(str::to_owned).into(),
            ..Settings::default()
        };
        let revoked = Settings {
            revoked: [(
                A.to_owned(),
                BTreeSet::from([Capability::AddSearchProvider]),
            )]
            .into(),
            ..enabled
        };
        let disabled = Settings {
            enabled: [B.to_owned()].into(),
            ..Settings::default()
        };
        for settings in [revoked, disabled] {
            let mut registry = registry(&Recovery::default());
            let (mut remote, sent) = searching(&registry);
            assert_eq!(remote.search("aa x", &registry), [A]);
            // At once, not when the broker reports it.
            apply_settings(&mut registry, settings);
            remote.send_settings(&registry);
            assert_eq!(remote.take_gone(&registry), [A]);
            searches(&sent);
            assert!(remote.search("aa x", &registry).is_empty());
            assert_eq!(searches(&sent), []);
        }
        let held = registry(&Recovery {
            quarantined: [A.to_owned()].into(),
            ..Recovery::default()
        });
        let (mut remote, sent) = searching(&held);
        assert!(remote.search("aa x", &held).is_empty());
        assert_eq!(searches(&sent), []);
    }

    fn check(id: &str) -> FromShell {
        FromShell::CheckExecutable {
            extension: id.into(),
        }
    }

    #[test]
    fn remote_checks_only_brokered_executables_and_only_on_connecting() {
        let quarantined = registry(&Recovery {
            quarantined: [A.to_owned()].into(),
            ..Recovery::default()
        });
        let mut disabled = registry(&Recovery::default());
        let only_b = Settings {
            enabled: [B.to_owned()].into(),
            ..Settings::default()
        };
        apply_settings(&mut disabled, only_b);
        for registry in [quarantined, disabled] {
            let mut remote = Remote::new("/x");
            let (out, sent) = std::sync::mpsc::sync_channel(32);
            let sent = || -> Vec<FromShell> {
                sent.try_iter()
                    .map(|frame: Vec<u8>| serde_json::from_slice(&frame[4..]).unwrap())
                    .collect()
            };
            remote.connected(out, &registry);
            let on_connecting = sent();
            assert_eq!(on_connecting[..2], settings_messages(&registry));
            assert_eq!(on_connecting[2..], [check(B)]);
            // A change of the settings alone asks nothing more.
            remote.send_settings(&registry);
            assert_eq!(sent(), settings_messages(&registry));
            remote.check_executable(A);
            assert_eq!(sent(), []);
            remote.check_executable(B);
            assert_eq!(sent(), [check(B)]);
        }
    }

    /// Over a real socket, which appears late as a restarting broker's does.
    #[test]
    fn remote_sends_revocations_before_extensions_on_each_connection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shell.sock");
        let registry = registry(&Recovery::default());
        let mut remote = Remote::new(&path);
        let mut listener = None;
        for _ in 0..2 {
            let (tx, events) = std::sync::mpsc::channel();
            connect(&path, move |event| tx.send(event).is_ok());
            let listener = listener.get_or_insert_with(|| {
                std::thread::sleep(RETRY);
                UnixListener::bind(&path).unwrap()
            });
            let LinkEvent::Connected(out) = events.recv().unwrap() else {
                panic!("not connected")
            };
            check_settings(listener, &mut remote, out, &registry);
            assert!(matches!(events.recv().unwrap(), LinkEvent::Lost(_)));
        }
    }

    fn check_settings(
        listener: &UnixListener,
        remote: &mut Remote,
        out: SyncSender<Vec<u8>>,
        registry: &Registry,
    ) {
        let (mut broker, _) = listener.accept().unwrap();
        remote.connected(out, registry);
        let mut frames = FrameReader::new();
        let sent = [(); 4].map(|()| loop {
            if let Some(frame) = frames.read_frame(&mut broker).unwrap() {
                break serde_json::from_slice::<FromShell>(&frame).unwrap();
            }
        });
        assert_eq!(sent[..2], settings_messages(registry));
        assert!(matches!(&sent[0], FromShell::SetRevoked { revoked } if revoked.contains_key(A)));
        assert_eq!(sent[2..], [A, B].map(check));
    }
}
