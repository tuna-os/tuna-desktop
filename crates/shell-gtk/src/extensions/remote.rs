//! The shell's side of the stand-alone extension broker (ADR 0014).
//!
//! When the session hands the shell [`RECONNECT_SOCKET_ENV`], the broker
//! owns every extension's process and session, and the shell only draws
//! what the broker reports. [`Remote`] is that view, free of GTK and I/O:
//! [`Remote::changes`] says what to draw, dim or take away. [`connect`]
//! does the socket's reading and writing on threads of its own, never on
//! the main loop.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender};
use std::time::{Duration, Instant};

use tuna_extension::broker::Contribution;
use tuna_extension::broker_process::RECONNECT_SOCKET_ENV;
use tuna_extension::limits::{HEARTBEAT_SECONDS, MAX_QUEUED_EVENTS};
use tuna_extension::link::{link_reader, FromShell, LinkState, ShellView, Shown, ToShell};
use tuna_extension::protocol::{write_frame, FrameError};
use tuna_extension::supervisor::Decision;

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
    next_start: u64,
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
            next_start: 0,
        }
    }

    /// Whether the budget for reconnecting is spent.
    pub fn unavailable(&self) -> bool {
        self.view.state() == LinkState::Unavailable
    }

    pub fn running(&self, id: &str) -> bool {
        self.view.available(id)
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
            eprintln!("tuna-shell-gtk: extension broker: message not sent: {error}");
            return false;
        }
        if out.try_send(frame).is_err() {
            // The writer closes the socket, which the reader reports.
            self.out = None;
            return false;
        }
        true
    }

    pub fn apply(&mut self, frame: ToShell) {
        match frame {
            ToShell::SnapshotBegin => self.in_snapshot = true,
            ToShell::SnapshotEnd => self.in_snapshot = false,
            _ => {}
        }
        self.view.apply(frame);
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
    pub fn note_running<'a>(&mut self, ids: impl Iterator<Item = &'a String>) {
        if self.view.state() != LinkState::Connected || self.in_snapshot {
            return;
        }
        for id in ids {
            if !self.view.available(id) {
                self.started.remove(id);
            } else if !self.started.contains_key(id) {
                self.next_start += 1;
                self.started.insert(id.clone(), self.next_start);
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
        eprintln!("tuna-shell-gtk: extension broker link: {error}");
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
    use super::super::registry::Settings;
    use super::*;
    use std::os::unix::net::UnixListener;
    use tuna_extension::discovery::{Found, Installed, Origin};
    use tuna_extension::protocol::{FrameReader, IndicatorArea};
    use tuna_extension::{Capability, Manifest};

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

    /// A and B installed and enabled, A's indicator revoked.
    fn registry(recovery: &Recovery) -> Registry {
        let extensions = [A, B]
            .map(|id| {
                let path = PathBuf::from(format!("/x/{id}.toml"));
                let text =
                    format!("id = \"{id}\"\nname = \"{id}\"\nexec = \"/bin/true\"\napi = 1\n");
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
        let sent = [(); 2].map(|()| loop {
            if let Some(frame) = frames.read_frame(&mut broker).unwrap() {
                break serde_json::from_slice::<FromShell>(&frame).unwrap();
            }
        });
        assert_eq!(sent, settings_messages(registry));
        assert!(matches!(&sent[0], FromShell::SetRevoked { revoked } if revoked.contains_key(A)));
    }
}
