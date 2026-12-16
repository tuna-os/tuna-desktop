//! The extension broker's service loop: the process-owning half that
//! used to live in `tuna-shell-gtk` (#1902).
//!
//! One thread owns the [`Registry`], every extension's [`Session`] and
//! child process. Reader and writer threads per extension and per shell
//! link feed it messages; it never blocks on a slow peer. A shell that
//! connects gets a snapshot ([`Update::Reset`] to [`Update::Synced`])
//! and then deltas. When the shell goes away the extensions keep
//! running; a new link only replays what is there.
//!
//! The broker ends itself when no shell has been connected for
//! [`Config::orphan_grace`], or sooner when the session is over
//! ([`Config::session_lock`] is free), so a finished session leaves
//! nothing behind. The shell restarts the broker if it dies, within a finite
//! budget (`tuna-shell-gtk`'s link, `supervisor::RestartBudget`).

use std::collections::{BTreeSet, HashMap};
use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::time::{Duration, Instant};

use crate::broker::{Fault, Outcome, Session};
use crate::capability::Capability;
use crate::discovery::{self, Origin};
use crate::limits::{HEARTBEAT_SECONDS, HELLO_TIMEOUT_SECONDS, MAX_QUEUED_EVENTS};
use crate::link::{Command, Update};
use crate::protocol::{write_frame, Event, FrameError, FrameReader};
use crate::registry::{Action, Registry, Settings, State};
use crate::supervisor;

/// How long the broker outlives its shell: longer than ADR 0003's
/// recovery, short enough that a finished session leaves nothing.
pub const ORPHAN_GRACE: Duration = Duration::from_secs(120);

pub struct Config {
    /// Where manifests are searched.
    pub dirs: Vec<(PathBuf, Origin)>,
    pub orphan_grace: Duration,
    /// The compositor's Wayland socket lock (`$XDG_RUNTIME_DIR/
    /// $WAYLAND_DISPLAY.lock`), which the compositor holds with flock for
    /// as long as it runs. While no shell is linked, the broker checks it
    /// on every heartbeat: when nobody holds it, the session is over, and
    /// the broker ends then instead of waiting out `orphan_grace`, which
    /// is only there to bridge a shell restart.
    pub session_lock: Option<PathBuf>,
}

impl Config {
    pub fn system() -> Self {
        Self {
            dirs: discovery::default_dirs(),
            orphan_grace: ORPHAN_GRACE,
            session_lock: session_lock_path(),
        }
    }
}

/// `$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY.lock`, or `$WAYLAND_DISPLAY.lock`
/// when the display is an absolute path; None outside a Wayland session.
fn session_lock_path() -> Option<PathBuf> {
    let display = std::env::var_os("WAYLAND_DISPLAY").filter(|d| !d.is_empty())?;
    let socket = Path::new(&display);
    let socket = if socket.is_absolute() {
        socket.to_path_buf()
    } else {
        PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join(socket)
    };
    let mut lock = socket.into_os_string();
    lock.push(".lock");
    Some(PathBuf::from(lock))
}

/// True when the compositor that held `lock` is gone: the lock file was
/// removed, or nobody holds its flock any more. Any other error counts as
/// alive, so a broken check falls back to `orphan_grace`.
pub fn session_ended(lock: &Path) -> bool {
    let file = match std::fs::File::open(lock) {
        Ok(file) => file,
        Err(e) => return e.kind() == std::io::ErrorKind::NotFound,
    };
    match file.try_lock_shared() {
        // Taken: no compositor holds it. Dropping `file` releases it.
        Ok(()) => true,
        Err(std::fs::TryLockError::WouldBlock) => false,
        Err(std::fs::TryLockError::Error(_)) => false,
    }
}

enum Msg {
    Frame(String, u64, Vec<u8>),
    Closed(String, u64, String),
    Link(UnixStream),
    Command(u64, Command),
    LinkClosed(u64),
}

enum Timer {
    Restart(String, u64),
    Hello(String, u64),
}

struct Conn {
    generation: u64,
    session: Session,
    child: Option<Child>,
    out: SyncSender<Vec<u8>>,
}

struct Link {
    id: u64,
    out: SyncSender<Vec<u8>>,
    stream: UnixStream,
}

struct Engine {
    config: Config,
    registry: Registry,
    settings: Settings,
    conns: HashMap<String, Conn>,
    link: Option<Link>,
    next_link: u64,
    timers: Vec<(Instant, Timer)>,
    last_state: String,
    no_link_since: Option<Instant>,
    tx: Sender<Msg>,
}

/// Serve `listener` until the broker has been without a shell for
/// `config.orphan_grace`. Runs on the calling thread.
pub fn serve(listener: UnixListener, config: Config) {
    let (tx, rx) = mpsc::channel::<Msg>();
    let accept_tx = tx.clone();
    let spawned = std::thread::Builder::new()
        .name("tuna-broker-accept".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                if accept_tx.send(Msg::Link(stream)).is_err() {
                    return;
                }
            }
        });
    if let Err(e) = spawned {
        eprintln!("tuna-extension-broker: accept thread: {e}");
        return;
    }
    let mut engine = Engine {
        config,
        registry: Registry::default(),
        settings: Settings::default(),
        conns: HashMap::new(),
        link: None,
        next_link: 0,
        timers: Vec::new(),
        last_state: String::new(),
        no_link_since: Some(Instant::now()),
        tx,
    };
    engine.run(rx);
}

impl Engine {
    fn run(&mut self, rx: Receiver<Msg>) {
        let heartbeat = Duration::from_secs(HEARTBEAT_SECONDS);
        let mut next_heartbeat = Instant::now() + heartbeat;
        let mut next_session_check = Instant::now();
        loop {
            let now = Instant::now();
            let due: Vec<Timer> = {
                let (fire, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.timers)
                    .into_iter()
                    .partition(|(at, _)| *at <= now);
                self.timers = keep;
                fire.into_iter().map(|(_, t)| t).collect()
            };
            for timer in due {
                self.timer(timer);
            }
            if now >= next_heartbeat {
                next_heartbeat = now + heartbeat;
                self.heartbeat();
            }
            if let Some(since) = self.no_link_since {
                if now.saturating_duration_since(since) >= self.config.orphan_grace {
                    eprintln!(
                        "tuna-extension-broker: no shell for {:?}; stopping",
                        self.config.orphan_grace
                    );
                    break;
                }
            }
            if self.no_link_since.is_some() && now >= next_session_check {
                next_session_check = now + heartbeat;
                if let Some(lock) = self.config.session_lock.as_deref() {
                    if session_ended(lock) {
                        eprintln!(
                            "tuna-extension-broker: the session ended ({} is free); stopping",
                            lock.display()
                        );
                        break;
                    }
                }
            }
            let mut wake = next_heartbeat;
            if self.no_link_since.is_some() && self.config.session_lock.is_some() {
                wake = wake.min(next_session_check);
            }
            for (at, _) in &self.timers {
                wake = wake.min(*at);
            }
            match rx.recv_timeout(wake.saturating_duration_since(Instant::now())) {
                Ok(msg) => self.message(msg),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        let ids: Vec<(String, u64)> = self
            .conns
            .iter()
            .map(|(id, c)| (id.clone(), c.generation))
            .collect();
        for (id, generation) in ids {
            self.stop(&id, generation);
        }
    }

    fn message(&mut self, msg: Msg) {
        match msg {
            Msg::Frame(id, generation, frame) => self.frame(&id, generation, &frame),
            Msg::Closed(id, generation, why) => self.fault(&id, generation, Fault::Exited(why)),
            Msg::Link(stream) => self.attach(stream),
            Msg::Command(link, command) => {
                if self.link.as_ref().is_some_and(|l| l.id == link) {
                    self.command(command);
                }
            }
            Msg::LinkClosed(link) => {
                if self.link.as_ref().is_some_and(|l| l.id == link) {
                    self.link = None;
                    self.no_link_since = Some(Instant::now());
                }
            }
        }
    }

    fn timer(&mut self, timer: Timer) {
        match timer {
            Timer::Restart(id, generation) => {
                let actions = self.registry.restart_due(&id, generation);
                self.run_actions(actions);
                self.changed();
            }
            Timer::Hello(id, generation) => {
                let waiting = self
                    .conns
                    .get(&id)
                    .is_some_and(|c| c.generation == generation && !c.session.welcomed());
                if waiting {
                    self.fault(&id, generation, Fault::HelloTimeout);
                }
            }
        }
    }

    // --- the shell link ---------------------------------------------

    /// A shell connected: it replaces any earlier link (that shell is
    /// gone or stale) and gets the snapshot.
    fn attach(&mut self, stream: UnixStream) {
        if let Some(old) = self.link.take() {
            let _ = old.stream.shutdown(std::net::Shutdown::Both);
        }
        self.next_link += 1;
        let id = self.next_link;
        let (Ok(reader), Ok(keep)) = (stream.try_clone(), stream.try_clone()) else {
            return;
        };
        let (out, out_rx) = mpsc::sync_channel::<Vec<u8>>(MAX_QUEUED_EVENTS * 4);
        spawn_writer(stream, out_rx, "tuna-broker-link-w");
        let tx = self.tx.clone();
        let spawned = std::thread::Builder::new()
            .name("tuna-broker-link-r".into())
            .spawn(move || {
                let mut frames = FrameReader::new();
                let mut reader = reader;
                loop {
                    match frames.read_frame(&mut reader) {
                        Ok(Some(frame)) => {
                            // A frame that is not a command ends the link.
                            let Ok(command) = serde_json::from_slice::<Command>(&frame) else {
                                break;
                            };
                            if tx.send(Msg::Command(id, command)).is_err() {
                                return;
                            }
                        }
                        Ok(None) => {}
                        Err(_) => break,
                    }
                }
                let _ = tx.send(Msg::LinkClosed(id));
            });
        if spawned.is_err() {
            return;
        }
        self.link = Some(Link {
            id,
            out,
            stream: keep,
        });
        self.no_link_since = None;
        self.snapshot();
    }

    fn snapshot(&mut self) {
        self.tell(&Update::Reset);
        let mut updates = Vec::new();
        for (id, conn) in &self.conns {
            if !conn.session.welcomed() {
                continue;
            }
            for (key, contribution) in conn.session.contributions() {
                updates.push(Update::Upsert {
                    id: id.clone(),
                    key: key.clone(),
                    contribution: contribution.clone(),
                });
            }
        }
        for update in updates {
            self.tell(&update);
        }
        let rules = self.registry.active_tray_rules();
        self.tell(&Update::TrayRules { rules });
        let json = self.list_json();
        self.last_state.clone_from(&json);
        self.tell(&Update::State { json });
        self.tell(&Update::Synced);
    }

    /// Queue an update for the shell. A shell that stopped reading is
    /// dropped: it reconnects and gets a snapshot.
    fn tell(&mut self, update: &Update) {
        let Some(link) = self.link.as_ref() else {
            return;
        };
        let mut frame = Vec::new();
        if write_frame(&mut frame, update).is_err() {
            return;
        }
        if let Err(mpsc::TrySendError::Full(_)) = link.out.try_send(frame) {
            let _ = link.stream.shutdown(std::net::Shutdown::Both);
            self.link = None;
            self.no_link_since = Some(Instant::now());
        }
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Configure {
                enabled,
                disable_user_extensions,
                revoked,
            } => {
                self.settings = Settings {
                    enabled: enabled.into_iter().collect(),
                    disable_user_extensions,
                    revoked: revoked
                        .into_iter()
                        .map(|(id, caps)| {
                            let caps: BTreeSet<Capability> =
                                caps.iter().filter_map(|c| c.parse().ok()).collect();
                            (id, caps)
                        })
                        .collect(),
                };
                self.reload();
            }
            Command::Reload => self.reload(),
            Command::Restart { id } => {
                let actions = self.registry.manual_restart(&id);
                self.run_actions(actions);
                self.changed();
            }
            Command::Press { id, key, active } => {
                let event = self
                    .conns
                    .get(&id)
                    .and_then(|c| c.session.press(&key, active));
                if let Some(event) = event {
                    self.send(&id, &event);
                }
            }
            Command::MenuItem { id, key, item } => {
                let event = self
                    .conns
                    .get(&id)
                    .and_then(|c| c.session.menu_item(&key, &item));
                if let Some(event) = event {
                    self.send(&id, &event);
                }
            }
        }
    }

    /// Rescan manifests and re-apply the settings.
    fn reload(&mut self) {
        let found = discovery::discover(&self.config.dirs);
        for (path, why) in &found.problems {
            eprintln!("tuna-extension-broker: extension {}: {why}", path.display());
        }
        let actions = self.registry.reconcile(found, self.settings.clone());
        self.run_actions(actions);
        self.changed();
    }

    /// Tell the shell the Extensions window's list changed.
    fn changed(&mut self) {
        let json = self.list_json();
        if json != self.last_state {
            self.last_state.clone_from(&json);
            self.tell(&Update::State { json });
        }
    }

    // --- extensions ---------------------------------------------------

    fn run_actions(&mut self, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Launch { id, generation } => self.launch(&id, generation),
                Action::Stop { id, generation } => self.stop(&id, generation),
                Action::RestartAfter {
                    id,
                    generation,
                    delay,
                } => self
                    .timers
                    .push((Instant::now() + delay, Timer::Restart(id, generation))),
                Action::Notice { title, body } => self.tell(&Update::Notice { title, body }),
                Action::TrayRules(rules) => self.tell(&Update::TrayRules { rules }),
            }
        }
    }

    fn launch(&mut self, id: &str, generation: u64) {
        let Some(entry) = self.registry.entry(id).cloned() else {
            return;
        };
        let manifest = &entry.installed.manifest;
        let revoked = self.registry.revoked(id);
        let launched = match supervisor::launch(manifest) {
            Ok(launched) => launched,
            Err(e) => {
                // Reported on the next turn, as a crash would be.
                let _ = self.tx.send(Msg::Closed(
                    id.to_owned(),
                    generation,
                    format!("could not start: {e}"),
                ));
                return;
            }
        };
        let (out, out_rx) = mpsc::sync_channel::<Vec<u8>>(MAX_QUEUED_EVENTS);
        match launched.socket.try_clone() {
            Ok(writer) => spawn_writer(writer, out_rx, "tuna-ext-write"),
            Err(e) => eprintln!("tuna-extension-broker: extension {id}: {e}"),
        }
        spawn_reader(launched.socket, id.to_owned(), generation, self.tx.clone());
        self.conns.insert(
            id.to_owned(),
            Conn {
                generation,
                session: Session::new(manifest, &revoked, Instant::now()),
                child: Some(launched.child),
                out,
            },
        );
        self.timers.push((
            Instant::now() + Duration::from_secs(HELLO_TIMEOUT_SECONDS),
            Timer::Hello(id.to_owned(), generation),
        ));
    }

    /// Close a connection: tell the shell to remove what it drew, ask
    /// the extension to stop, and end the process off this thread.
    fn stop(&mut self, id: &str, generation: u64) {
        let conn = match self.conns.get(id) {
            Some(c) if c.generation == generation => self.conns.remove(id),
            _ => None,
        };
        let Some(mut conn) = conn else { return };
        self.tell(&Update::Gone { id: id.to_owned() });
        if let Ok(frame) = frame_of(&Event::Shutdown) {
            let _ = conn.out.try_send(frame);
        }
        drop(conn.out);
        if let Some(mut child) = conn.child.take() {
            std::thread::spawn(move || {
                // A grace period to exit on Shutdown, then SIGKILL.
                for _ in 0..20 {
                    if matches!(child.try_wait(), Ok(Some(_))) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                let _ = child.kill();
                let _ = child.wait();
            });
        }
    }

    fn fault(&mut self, id: &str, generation: u64, fault: Fault) {
        eprintln!("tuna-extension-broker: extension {id} {fault}");
        let actions = self.registry.failed(id, generation, &fault, Instant::now());
        self.run_actions(actions);
        self.changed();
    }

    fn send(&mut self, id: &str, event: &Event) {
        let Ok(frame) = frame_of(event) else { return };
        let result = {
            let Some(conn) = self.conns.get(id) else {
                return;
            };
            (conn.generation, conn.out.try_send(frame))
        };
        if let (generation, Err(mpsc::TrySendError::Full(_))) = result {
            self.fault(
                id,
                generation,
                Fault::Exited("stopped reading its events".into()),
            );
        }
    }

    fn heartbeat(&mut self) {
        let pings: Vec<(String, u64, Result<Event, Fault>)> = self
            .conns
            .iter_mut()
            .filter(|(_, c)| c.session.welcomed())
            .map(|(id, c)| (id.clone(), c.generation, c.session.ping()))
            .collect();
        for (id, generation, ping) in pings {
            match ping {
                Ok(event) => self.send(&id, &event),
                Err(fault) => self.fault(&id, generation, fault),
            }
        }
    }

    fn frame(&mut self, id: &str, generation: u64, frame: &[u8]) {
        let outcome = {
            let Some(conn) = self
                .conns
                .get_mut(id)
                .filter(|c| c.generation == generation)
            else {
                return;
            };
            conn.session.handle_frame(frame, Instant::now())
        };
        match outcome {
            Err(fault) => self.fault(id, generation, fault),
            Ok(Outcome::Nothing) => {}
            Ok(Outcome::Welcome(event)) => {
                self.send(id, &event);
                let actions = self.registry.welcomed(id, generation);
                self.run_actions(actions);
                self.changed();
            }
            Ok(Outcome::Reply(event)) => self.send(id, &event),
            Ok(Outcome::Notify { title, body, icon }) => {
                let name = self
                    .registry
                    .entry(id)
                    .map(|e| e.installed.manifest.name.clone())
                    .unwrap_or_else(|| id.to_owned());
                self.tell(&Update::Notify {
                    name,
                    title,
                    body,
                    icon,
                });
            }
            Ok(Outcome::Removed(key)) => self.tell(&Update::Removed {
                id: id.to_owned(),
                key,
            }),
            Ok(Outcome::Upsert(key)) => {
                let contribution = self
                    .conns
                    .get(id)
                    .and_then(|c| c.session.contribution(&key).cloned());
                if let Some(contribution) = contribution {
                    self.tell(&Update::Upsert {
                        id: id.to_owned(),
                        key,
                        contribution,
                    });
                }
            }
        }
    }

    /// The state the Extensions window lists.
    fn list_json(&self) -> String {
        let registry = &self.registry;
        let mut list: Vec<serde_json::Value> = registry
            .entries()
            .values()
            .map(|e| {
                let m = &e.installed.manifest;
                let conn = self.conns.get(&m.id);
                let granted: Vec<&str> = conn
                    .map(|c| c.session.granted().iter().map(|c| c.as_str()).collect())
                    .unwrap_or_default();
                let revoked = registry.revoked(&m.id);
                serde_json::json!({
                    "id": m.id,
                    "name": m.name,
                    "description": m.description,
                    "license": m.license,
                    "url": m.url,
                    "path": e.installed.path,
                    "origin": if e.installed.origin == Origin::System { "system" } else { "user" },
                    "enabled": e.enabled,
                    "state": e.state.name(),
                    "pid": conn.and_then(|c| c.child.as_ref()).map(|c| c.id()),
                    "error": match &e.state { State::Failed(why) => Some(why.clone()), _ => e.last_error.clone() },
                    "capabilities": m.capabilities.iter().map(|c| serde_json::json!({
                        "name": c.as_str(),
                        "description": c.describe(),
                        "revoked": revoked.contains(c),
                    })).collect::<Vec<_>>(),
                    "granted": granted,
                })
            })
            .collect();
        for (path, why) in registry.problems() {
            list.push(serde_json::json!({
                "path": path,
                "state": "invalid",
                "error": why,
            }));
        }
        serde_json::Value::Array(list).to_string()
    }
}

fn frame_of<T: serde::Serialize>(message: &T) -> std::io::Result<Vec<u8>> {
    let mut frame = Vec::new();
    write_frame(&mut frame, message)?;
    Ok(frame)
}

/// Read extension frames and hand them to the engine. Back-pressure: a
/// full queue blocks this thread, never the engine.
fn spawn_reader(socket: UnixStream, id: String, generation: u64, tx: Sender<Msg>) {
    let spawned = std::thread::Builder::new()
        .name("tuna-ext-read".into())
        .spawn(move || {
            let mut frames = FrameReader::new();
            let mut socket = socket;
            loop {
                let why = match frames.read_frame(&mut socket) {
                    Ok(Some(frame)) => {
                        if tx.send(Msg::Frame(id.clone(), generation, frame)).is_err() {
                            return;
                        }
                        continue;
                    }
                    Ok(None) => continue,
                    Err(FrameError::Closed) => "exited".to_string(),
                    Err(e @ FrameError::TooLarge(_)) => e.to_string(),
                    Err(FrameError::Io(e)) => e.to_string(),
                };
                let _ = tx.send(Msg::Closed(id, generation, why));
                return;
            }
        });
    if let Err(e) = spawned {
        eprintln!("tuna-extension-broker: extension reader: {e}");
    }
}

/// Write queued frames. Ends when the queue closes or the peer stops
/// reading.
fn spawn_writer(mut socket: UnixStream, rx: Receiver<Vec<u8>>, name: &str) {
    let spawned = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let _ = socket.set_write_timeout(Some(Duration::from_secs(HEARTBEAT_SECONDS)));
            while let Ok(frame) = rx.recv() {
                if socket.write_all(&frame).is_err() {
                    break;
                }
            }
            let _ = socket.shutdown(std::net::Shutdown::Both);
        });
    if let Err(e) = spawned {
        eprintln!("tuna-extension-broker: writer: {e}");
    }
}
