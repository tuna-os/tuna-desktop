//! `tuna-extension-broker`: keep extension processes outside shell lifetime
//! (ADR 0014). It owns extension sockets and sessions and uses only an
//! inherited descriptor for its shell link.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::process::{pidfd_open, Pid, PidfdFlags};
use tuna_extension::broker::{Fault, Outcome, Session};
use tuna_extension::broker_process::{follow_owner, RECONNECT_SOCKET_ENV};
use tuna_extension::bus_proxy::BusProxy;
use tuna_extension::image::Image;
use tuna_extension::limits::{HEARTBEAT_SECONDS, HELLO_TIMEOUT_SECONDS};
use tuna_extension::link::{write_link_frame, FromShell, Hub, ToShell};
use tuna_extension::manifest::{Manifest, MAX_MANIFEST_BYTES};
use tuna_extension::protocol::{write_frame, Event, FrameError, FrameReader};
use tuna_extension::scope::Placer;
use tuna_extension::supervisor::{launch, Decision, Launched, RestartBudget};
use tuna_extension::system_status::{Monitor, Topic, POLL};
use tuna_extension::Capability;

const HEARTBEAT: Duration = Duration::from_secs(HEARTBEAT_SECONDS);
/// Pause after a failed accept, which would otherwise be retried at once.
const ACCEPT_RETRY: Duration = Duration::from_secs(1);
const INITIAL_SNAPSHOT_QUIET: Duration = Duration::from_millis(100);
const INITIAL_SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(5);
/// Bytes one queue may hold, not counting a snapshot.
const MAX_QUEUED_BYTES: usize = 1024 * 1024;
/// With this much waiting for the shell behind any snapshot, state
/// updates are dropped and one snapshot is sent once the queue drains.
const RESYNC_QUEUED_BYTES: usize = 256 * 1024;
const HELLO_TIMEOUT: Duration = Duration::from_secs(HELLO_TIMEOUT_SECONDS);

const USAGE: &str = "tuna-extension-broker [manifest.toml...]";

struct Arguments {
    /// The extensions to start with; the shell may replace the set
    /// ([`FromShell::SetExtensions`]).
    manifests: Vec<PathBuf>,
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Arguments, String> {
    let mut manifests = Vec::new();
    for arg in args {
        if arg.to_string_lossy().starts_with('-') {
            return Err(format!(
                "unknown option `{}`; usage: {USAGE}",
                arg.to_string_lossy()
            ));
        }
        manifests.push(PathBuf::from(arg));
    }
    Ok(Arguments { manifests })
}

fn read_manifest(path: &Path) -> Result<Manifest, String> {
    let path = path
        .canonicalize()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut file = File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut text = String::new();
    Read::take(&mut file, MAX_MANIFEST_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if text.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(format!(
            "{}: manifest exceeds {MAX_MANIFEST_BYTES} bytes",
            path.display()
        ));
    }
    Manifest::parse(&text, &path, false).map_err(|e| format!("{}: {e}", path.display()))
}

/// Check that only this user can reach a socket in `directory`: a real
/// directory of theirs with no access for anyone else.
fn check_private_directory(directory: &Path) -> Result<(), String> {
    let shown = directory.display();
    let metadata = std::fs::symlink_metadata(directory)
        .map_err(|e| format!("cannot inspect shell reconnect socket directory {shown}: {e}"))?;
    let problem = if !metadata.is_dir() {
        "is not a real directory"
    } else if metadata.uid() != rustix::process::geteuid().as_raw() {
        "is not owned by this user"
    } else if metadata.mode() & 0o077 != 0 {
        "is open to other users; it needs mode 0700"
    } else {
        return Ok(());
    };
    Err(format!(
        "shell reconnect socket directory {shown} {problem}"
    ))
}

/// The usable manifests, each with the path it was asked for by. One
/// extension's bad or duplicate manifest is logged and skipped; it does
/// not keep the others from starting. A path in `known` that cannot be
/// read now still stands for its extension, with the manifest it has.
fn read_manifests(
    paths: Vec<PathBuf>,
    known: &[Extension],
    read: impl Fn(&Path) -> Result<Manifest, String>,
) -> Vec<(PathBuf, Manifest)> {
    let mut manifests: Vec<(PathBuf, Manifest)> = Vec::new();
    for path in paths {
        let manifest = read(&path).or_else(|error| {
            eprintln!("tuna-extension-broker: {error}");
            known_at(known, &path)
                .map(|extension| extension.manifest.clone())
                .ok_or(())
        });
        let Ok(manifest) = manifest else { continue };
        if manifests.iter().any(|(_, m)| m.id == manifest.id) {
            eprintln!(
                "tuna-extension-broker: {}: duplicate extension id `{}`",
                path.display(),
                manifest.id
            );
        } else {
            manifests.push((path, manifest));
        }
    }
    manifests
}

/// The extension `path` names: the one last read from there, or else the
/// one whose id is the file's name, as every manifest's must be.
fn known_at<'a>(known: &'a [Extension], path: &Path) -> Option<&'a Extension> {
    known
        .iter()
        .find(|extension| extension.path == path)
        .or_else(|| {
            let stem = path.file_stem()?.to_str()?;
            known.iter().find(|extension| extension.manifest.id == stem)
        })
}

struct RunningExtension {
    child: Child,
    /// The executable just before the launch, so that a replacement while
    /// it was launched counts as a new one.
    image: Option<Image>,
    /// Readable once `child` exits, even if a process it left behind
    /// still holds the socket.
    exit: OwnedFd,
    socket: UnixStream,
    reader: FrameReader,
    writer: FrameQueue,
    next_ping: Instant,
    hello_deadline: Instant,
    welcomed: bool,
    /// Its D-Bus filter, ended with it.
    _proxy: Option<BusProxy>,
}

#[derive(Default)]
struct FrameQueue {
    frames: VecDeque<Vec<u8>>,
    front_offset: usize,
    queued_bytes: usize,
    /// How much of `queued_bytes` is a snapshot, always at the front.
    snapshot_bytes: usize,
}

impl FrameQueue {
    /// Queue an event for an extension.
    fn queue(&mut self, event: &Event) -> io::Result<()> {
        let mut frame = Vec::new();
        write_frame(&mut frame, event)?;
        self.push(frame)
    }

    /// Queue a delta or notification for the shell.
    fn queue_for_shell(&mut self, message: &ToShell) -> io::Result<()> {
        let mut frame = Vec::new();
        write_link_frame(&mut frame, message)?;
        self.push(frame)
    }

    /// Queue a snapshot, whatever its size: it copies state the hub
    /// already holds within each extension's own limits. The queue must
    /// be empty, so there is never more than one.
    fn queue_snapshot(&mut self, snapshot: &[ToShell]) -> io::Result<()> {
        if !self.frames.is_empty() {
            return Err(io::Error::other("snapshot queued behind other frames"));
        }
        for message in snapshot {
            let mut frame = Vec::new();
            write_link_frame(&mut frame, message)?;
            self.queued_bytes += frame.len();
            self.frames.push_back(frame);
        }
        self.snapshot_bytes = self.queued_bytes;
        Ok(())
    }

    fn push(&mut self, frame: Vec<u8>) -> io::Result<()> {
        if self.backlog().saturating_add(frame.len()) > MAX_QUEUED_BYTES {
            return Err(io::Error::other("outgoing frame queue is full"));
        }
        self.queued_bytes += frame.len();
        self.frames.push_back(frame);
        Ok(())
    }

    /// Bytes waiting, not counting a snapshot.
    fn backlog(&self) -> usize {
        self.queued_bytes - self.snapshot_bytes
    }

    /// What to poll this queue's socket for: always input, and output
    /// only while frames wait for room.
    fn interest(&self) -> PollFlags {
        if self.frames.is_empty() {
            PollFlags::IN
        } else {
            PollFlags::IN | PollFlags::OUT
        }
    }

    fn flush(&mut self, stream: &mut impl Write) -> io::Result<()> {
        while let Some(frame) = self.frames.front() {
            match stream.write(&frame[self.front_offset..]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "socket closed while writing frame",
                    ))
                }
                Ok(written) => {
                    self.front_offset += written;
                    self.queued_bytes -= written;
                    self.snapshot_bytes = self.snapshot_bytes.saturating_sub(written);
                    if self.front_offset == frame.len() {
                        self.frames.pop_front();
                        self.front_offset = 0;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn append(&mut self, other: &mut Self) -> io::Result<()> {
        if self.backlog().saturating_add(other.queued_bytes) > MAX_QUEUED_BYTES {
            return Err(io::Error::other("outgoing frame queue is full"));
        }
        self.queued_bytes += other.queued_bytes;
        self.frames.append(&mut other.frames);
        other.queued_bytes = 0;
        Ok(())
    }
}

struct Extension {
    /// Where the manifest was asked for, before resolving symlinks.
    path: PathBuf,
    manifest: Manifest,
    running: Option<RunningExtension>,
    budget: RestartBudget,
    restart_at: Option<Instant>,
    disabled: bool,
}

impl Extension {
    fn new(path: PathBuf, manifest: Manifest) -> Self {
        Self {
            path,
            manifest,
            running: None,
            budget: RestartBudget::new(),
            restart_at: None,
            disabled: false,
        }
    }
}

struct Broker {
    link: UnixStream,
    reconnect_listener: ReconnectListener,
    link_reader: FrameReader,
    link_writer: FrameQueue,
    pending_notifications: FrameQueue,
    link_closed: bool,
    accept_after: Instant,
    extensions: Vec<Extension>,
    /// What the user revoked, by extension id, as the shell last said.
    /// Nothing is launched while this is `None`. It outlives the link.
    revoked: Option<BTreeMap<String, BTreeSet<Capability>>>,
    hub: Hub,
    /// Puts each launched extension in its resource-limited scope.
    placer: Placer,
    snapshot_sent: bool,
    /// State updates were dropped; the shell is owed a snapshot.
    resync: bool,
    startup_deadline: Instant,
    last_extension_frame: Instant,
    monitor: Monitor,
    /// When to read the system status next; `None` with no subscriber.
    next_status: Option<Instant>,
}

struct ReconnectListener {
    listener: UnixListener,
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl ReconnectListener {
    fn from_env() -> Result<Self, String> {
        let path = std::env::var_os(RECONNECT_SOCKET_ENV)
            .map(PathBuf::from)
            .ok_or_else(|| {
                format!("{RECONNECT_SOCKET_ENV} must name the shell reconnect socket")
            })?;
        if !path.is_absolute() {
            return Err(format!("{RECONNECT_SOCKET_ENV} must be an absolute path"));
        }
        let directory = path
            .parent()
            .ok_or_else(|| format!("{RECONNECT_SOCKET_ENV} must name a socket"))?;
        check_private_directory(directory)?;
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if !metadata.file_type().is_socket() {
                    return Err(format!(
                        "shell reconnect socket path {} is not a socket",
                        path.display()
                    ));
                }
                match UnixStream::connect(&path) {
                    Ok(_) => {
                        return Err(format!(
                            "shell reconnect socket {} is already in use",
                            path.display()
                        ))
                    }
                    Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                        let current = std::fs::symlink_metadata(&path).map_err(|error| {
                            format!(
                                "cannot recheck stale shell reconnect socket {}: {error}",
                                path.display()
                            )
                        })?;
                        if current.dev() != metadata.dev() || current.ino() != metadata.ino() {
                            return Err(format!(
                                "shell reconnect socket {} changed while checking it",
                                path.display()
                            ));
                        }
                        std::fs::remove_file(&path).map_err(|error| {
                            format!(
                                "cannot remove stale shell reconnect socket {}: {error}",
                                path.display()
                            )
                        })?;
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(format!(
                            "cannot check existing shell reconnect socket {}: {error}",
                            path.display()
                        ))
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "cannot inspect shell reconnect socket {}: {error}",
                    path.display()
                ))
            }
        }
        let listener = UnixListener::bind(&path)
            .map_err(|e| format!("cannot bind shell reconnect socket {}: {e}", path.display()))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("cannot configure shell reconnect socket: {e}"))?;
        let metadata = std::fs::symlink_metadata(&path)
            .map_err(|e| format!("cannot inspect shell reconnect socket: {e}"))?;
        Ok(Self {
            listener,
            path,
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }
}

impl Drop for ReconnectListener {
    fn drop(&mut self) {
        if let Ok(metadata) = std::fs::symlink_metadata(&self.path) {
            if metadata.dev() == self.device && metadata.ino() == self.inode {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

impl Broker {
    /// Registers the extensions, all unavailable. They are launched when
    /// the shell says what is revoked ([`Self::set_revoked`]).
    fn new(
        link: UnixStream,
        reconnect_listener: ReconnectListener,
        manifests: Vec<(PathBuf, Manifest)>,
    ) -> Self {
        let now = Instant::now();
        let mut broker = Self {
            link,
            reconnect_listener,
            link_reader: FrameReader::new(),
            link_writer: FrameQueue::default(),
            pending_notifications: FrameQueue::default(),
            link_closed: false,
            accept_after: now,
            extensions: Vec::new(),
            revoked: None,
            hub: Hub::new(),
            placer: Placer::from_cgroup(),
            snapshot_sent: false,
            resync: false,
            startup_deadline: now + INITIAL_SNAPSHOT_TIMEOUT,
            last_extension_frame: now,
            monitor: Monitor::from_env(),
            next_status: None,
        };
        for (path, manifest) in manifests {
            broker.hub.mark_down(&manifest.id);
            broker.extensions.push(Extension::new(path, manifest));
        }
        broker
    }

    fn close_link(&mut self, reason: impl std::fmt::Display) {
        eprintln!("tuna-extension-broker: {reason}");
        let _ = self.link.shutdown(std::net::Shutdown::Both);
        self.link_writer = FrameQueue::default();
        self.pending_notifications = FrameQueue::default();
        self.link_closed = true;
        self.resync = false;
    }

    /// Take the shell's whole revoked setting. The first one launches the
    /// extensions; a later one relaunches each running extension whose
    /// set changed, which is no failure and costs no restart budget.
    fn set_revoked(&mut self, revoked: BTreeMap<String, BTreeSet<Capability>>) {
        let old = self.revoked.replace(revoked);
        for index in 0..self.extensions.len() {
            let extension = &self.extensions[index];
            let due = match &old {
                None => !extension.disabled,
                Some(old) => {
                    let id = &extension.manifest.id;
                    extension.running.is_some()
                        && revoked_for(old, id)
                            != self.revoked.as_ref().and_then(|new| revoked_for(new, id))
                }
            };
            if due {
                self.stop_extension(index);
                self.launch_or_fail(index);
            }
        }
    }

    /// Take the shell's whole set of enabled extensions. An extension
    /// whose manifest is unchanged is left alone. One whose manifest
    /// changed is relaunched if it is running, which costs no restart
    /// budget; a pending restart or a disabled state stays. One that is
    /// listed but whose manifest cannot be read, perhaps because it is
    /// being replaced, is left alone too. The set outlives the link.
    fn set_extensions(&mut self, paths: Vec<PathBuf>) {
        let manifests = read_manifests(paths, &self.extensions, |path| {
            if path.is_absolute() {
                read_manifest(path)
            } else {
                Err(format!("{}: manifest path is not absolute", path.display()))
            }
        });

        for index in (0..self.extensions.len()).rev() {
            let id = &self.extensions[index].manifest.id;
            if !manifests.iter().any(|(_, manifest)| manifest.id == *id) {
                self.stop_extension(index);
                let gone = self.extensions.remove(index);
                let forgotten = self.hub.forget(&gone.manifest.id);
                self.publish(&forgotten);
            }
        }

        for (path, manifest) in manifests {
            let known = self
                .extensions
                .iter()
                .position(|extension| extension.manifest.id == manifest.id);
            if let Some(index) = known {
                self.extensions[index].path.clone_from(&path);
            }
            let (index, launch) = match known {
                Some(index) if self.extensions[index].manifest == manifest => continue,
                Some(index) => {
                    self.extensions[index].manifest = manifest;
                    (index, self.extensions[index].running.is_some())
                }
                None => {
                    self.extensions.push(Extension::new(path, manifest));
                    // Until the shell says what is revoked, only register it.
                    (self.extensions.len() - 1, self.revoked.is_some())
                }
            };
            if launch || known.is_none() {
                self.stop_extension(index);
            }
            if launch {
                self.launch_or_fail(index);
            }
        }
    }

    /// Restart one extension because the user asked: at once and with a
    /// fresh budget, whether it runs, waits to restart or was turned off.
    /// Before the first [`FromShell::SetRevoked`] it stays down, and is
    /// launched with the others.
    fn restart_extension(&mut self, id: &str) {
        let Some(index) = self.extensions.iter().position(|e| e.manifest.id == id) else {
            eprintln!("tuna-extension-broker: {id}: cannot restart an unknown extension");
            return;
        };
        let extension = &mut self.extensions[index];
        extension.budget.reset();
        extension.disabled = false;
        extension.restart_at = None;
        self.stop_extension(index);
        if self.revoked.is_some() {
            self.launch_or_fail(index);
        }
    }

    /// The executable of one extension may have been replaced: relaunch the
    /// extension if it runs another image than the file is now. This is no
    /// failure and no wish of the user's, so the restart budget stays as it
    /// is. One that waits to restart takes the new file then, and one that
    /// is off stays off. A file that is no image is still being replaced.
    fn check_executable(&mut self, id: &str) {
        let Some(index) = self.extensions.iter().position(|e| e.manifest.id == id) else {
            return;
        };
        let extension = &self.extensions[index];
        let Some(running) = extension.running.as_ref() else {
            return;
        };
        let image = Image::read(&extension.manifest.exec);
        if image.is_some() && image != running.image {
            eprintln!("tuna-extension-broker: {id}: its executable was replaced; restarting");
            self.stop_extension(index);
            self.launch_or_fail(index);
        }
    }

    /// Launch the extension on the shell's request. The first snapshot,
    /// if still due, waits for it to start.
    fn launch_or_fail(&mut self, index: usize) {
        match self.launch_extension(index) {
            Ok(()) if !self.snapshot_sent => {
                self.startup_deadline = Instant::now() + INITIAL_SNAPSHOT_TIMEOUT;
            }
            Ok(()) => {}
            Err(error) => self.fail_extension(index, could_not_start(&error), Instant::now()),
        }
    }

    fn launch_extension(&mut self, index: usize) -> io::Result<()> {
        let manifest = &self.extensions[index].manifest;
        let revoked = self
            .revoked
            .as_ref()
            .ok_or_else(|| io::Error::other("the revoked capabilities are not known yet"))?
            .get(&manifest.id)
            .cloned()
            .unwrap_or_default();
        let image = Image::read(&manifest.exec);
        let launched = launch(manifest)?;
        self.placer.place(&manifest.id, launched.child.id());
        self.hub.insert(
            Session::new(manifest, &revoked, Instant::now()),
            launched.sandbox,
        );
        self.extensions[index].running = Some(running(launched, image)?);
        self.extensions[index].restart_at = None;
        Ok(())
    }

    /// End the extension's process, if any, and tell the shell it is gone.
    fn stop_extension(&mut self, index: usize) {
        if let Some(mut running) = self.extensions[index].running.take() {
            let _ = running.child.kill();
            let _ = running.child.wait();
        }
        let unavailable = self.hub.mark_down(&self.extensions[index].manifest.id);
        self.publish(&unavailable);
    }

    /// Count a failure: restart after the backoff, or turn the extension
    /// off and tell the shell why.
    fn fail_extension(&mut self, index: usize, reason: Fault, now: Instant) {
        let id = self.extensions[index].manifest.id.clone();
        self.stop_extension(index);
        match self.extensions[index].budget.failed(now) {
            Decision::RestartAfter(delay) => {
                self.extensions[index].restart_at = Some(now + delay);
                eprintln!(
                    "tuna-extension-broker: {id}: {reason}; restarting in {}s",
                    delay.as_secs()
                );
            }
            Decision::Disable => {
                self.extensions[index].disabled = true;
                self.extensions[index].restart_at = None;
                eprintln!("tuna-extension-broker: {id}: unavailable for this session: {reason}");
                let failed = self.hub.mark_failed(&id, reason.to_string());
                self.publish(&failed);
            }
        }
    }

    fn publish(&mut self, message: &ToShell) {
        if self.link_closed {
            return;
        }
        if !self.snapshot_sent {
            if matches!(message, ToShell::Notification { .. }) {
                if let Err(error) = self.pending_notifications.queue_for_shell(message) {
                    self.close_link(format!("pending notification queue failed: {error}"));
                }
            }
            return;
        }
        // A search answer is worth nothing late and is in no snapshot: a
        // shell that is behind goes without.
        // Nor is a password the user stopped waiting for.
        if matches!(
            message,
            ToShell::SearchResults { .. } | ToShell::CopySecret { .. }
        ) && (self.resync || self.link_writer.backlog() >= RESYNC_QUEUED_BYTES)
        {
            return;
        }
        // Dropping state is safe: the hub keeps the full state, and the
        // snapshot sent once the queue drains replaces everything the
        // shell has. Notifications are in no snapshot, so they are always
        // queued.
        if !matches!(message, ToShell::Notification { .. }) {
            if self.link_writer.backlog() >= RESYNC_QUEUED_BYTES {
                self.resync = true;
            }
            if self.resync {
                return;
            }
        }
        match self.link_writer.queue_for_shell(message) {
            Ok(()) => self.hub.queued(message),
            Err(error) => self.close_link(format!("shell link write failed: {error}")),
        }
    }

    /// Send the full state; the link's queue must be empty.
    fn send_snapshot(&mut self) {
        if self.link_closed {
            return;
        }
        let snapshot = self.hub.snapshot();
        if let Err(error) = self.link_writer.queue_snapshot(&snapshot) {
            self.close_link(format!("shell link snapshot failed: {error}"));
        } else if let Err(error) = self.link_writer.append(&mut self.pending_notifications) {
            self.close_link(format!("pending notification delivery failed: {error}"));
        } else {
            snapshot.iter().for_each(|frame| self.hub.queued(frame));
            self.snapshot_sent = true;
            self.resync = false;
        }
    }

    fn flush_link(&mut self) {
        if self.link_closed {
            return;
        }
        if let Err(error) = self.link_writer.flush(&mut self.link) {
            self.close_link(format!("shell link write failed: {error}"));
        }
    }

    /// When the first snapshot on this link is due: once every extension
    /// has started and gone quiet, or at the startup deadline.
    fn initial_snapshot_at(&self) -> Instant {
        let all_ready = self.extensions.iter().all(|extension| {
            extension.disabled
                || extension
                    .running
                    .as_ref()
                    .is_some_and(|running| running.welcomed)
        });
        if all_ready {
            self.startup_deadline
                .min(self.last_extension_frame + INITIAL_SNAPSHOT_QUIET)
        } else {
            self.startup_deadline
        }
    }

    fn run(&mut self) -> io::Result<()> {
        loop {
            let now = Instant::now();
            self.restart_due(now);
            self.poll_extensions(now);
            self.poll_status(Instant::now());
            self.accept_reconnect(now);
            self.poll_link();
            if !self.snapshot_sent && Instant::now() >= self.initial_snapshot_at() {
                self.send_snapshot();
            }
            self.flush_link();
            if !self.link_closed && self.resync && self.link_writer.frames.is_empty() {
                self.send_snapshot();
                self.flush_link();
            }
            self.wait()?;
        }
    }

    /// The next moment something is due without any descriptor waking us.
    fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let extensions = self.extensions.iter().filter_map(|extension| {
            extension.restart_at.or_else(|| {
                extension.running.as_ref().map(|running| {
                    if running.welcomed {
                        running.next_ping
                    } else {
                        running.hello_deadline
                    }
                })
            })
        });
        let link = if self.link_closed {
            (now < self.accept_after).then_some(self.accept_after)
        } else {
            (!self.snapshot_sent).then(|| self.initial_snapshot_at())
        };
        extensions.chain(link).chain(self.next_status).min()
    }

    /// Block until a descriptor is ready or the next deadline passes.
    fn wait(&self) -> io::Result<()> {
        let now = Instant::now();
        let mut fds = Vec::with_capacity(1 + 2 * self.extensions.len());
        if !self.link_closed {
            fds.push(PollFd::new(&self.link, self.link_writer.interest()));
        } else if now >= self.accept_after {
            fds.push(PollFd::new(
                &self.reconnect_listener.listener,
                PollFlags::IN,
            ));
        }
        for running in self.extensions.iter().filter_map(|e| e.running.as_ref()) {
            fds.push(PollFd::new(&running.socket, running.writer.interest()));
            fds.push(PollFd::new(&running.exit, PollFlags::IN));
        }
        let timeout = self
            .next_deadline(now)
            .map(|at| Timespec::try_from(at.saturating_duration_since(now)))
            .transpose()
            .map_err(io::Error::other)?;
        match poll(&mut fds, timeout.as_ref()) {
            Ok(_) | Err(rustix::io::Errno::INTR) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn accept_reconnect(&mut self, now: Instant) {
        if !self.link_closed || now < self.accept_after {
            return;
        }
        match self.reconnect_listener.listener.accept() {
            Ok((link, _)) => {
                if let Err(error) = link.set_nonblocking(true) {
                    eprintln!("tuna-extension-broker: reconnect socket setup failed: {error}");
                    return;
                }
                self.link = link;
                self.link_reader = FrameReader::new();
                self.link_writer = FrameQueue::default();
                self.pending_notifications = FrameQueue::default();
                self.snapshot_sent = false;
                self.resync = false;
                self.link_closed = false;
                self.hub.end_searches();
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => {
                eprintln!("tuna-extension-broker: reconnect accept failed: {error}");
                self.accept_after = now + ACCEPT_RETRY;
            }
        }
    }

    fn restart_due(&mut self, now: Instant) {
        for index in 0..self.extensions.len() {
            if self.extensions[index]
                .restart_at
                .is_some_and(|at| now >= at)
            {
                if let Err(error) = self.launch_extension(index) {
                    self.fail_extension(index, could_not_start(&error), now);
                }
            }
        }
    }

    /// Read the subscribed topics when due and queue what each extension
    /// is owed; [`Self::wait`] wakes at once to write it.
    fn poll_status(&mut self, now: Instant) {
        if self.next_status.is_none_or(|at| now < at) {
            return;
        }
        let mut subscribers = Vec::new();
        let mut topics: Vec<Topic> = Vec::new();
        for (index, extension) in self.extensions.iter().enumerate() {
            if let Some(session) = self.hub.session_mut(&extension.manifest.id) {
                let before = topics.len();
                topics.extend(session.topics());
                if topics.len() > before {
                    subscribers.push(index);
                }
            }
        }
        self.next_status = (!subscribers.is_empty()).then(|| now + POLL);
        if subscribers.is_empty() {
            return;
        }
        let readings = self.monitor.read(&topics, now);
        for index in subscribers {
            let extension = &mut self.extensions[index];
            let (Some(running), Some(session)) = (
                extension.running.as_mut(),
                self.hub.session_mut(&extension.manifest.id),
            ) else {
                continue;
            };
            let queued = session
                .status_due(&readings, now)
                .iter()
                .try_for_each(|event| running.writer.queue(event));
            if let Err(error) = queued {
                let fault = Fault::Exited(format!("status write failed: {error}"));
                self.fail_extension(index, fault, now);
            }
        }
    }

    fn poll_extensions(&mut self, now: Instant) {
        for index in 0..self.extensions.len() {
            let mut failure = None;
            let mut outputs = Vec::new();
            let id = self.extensions[index].manifest.id.clone();

            if let Some(running) = self.extensions[index].running.as_mut() {
                if !running.welcomed && now >= running.hello_deadline {
                    failure = Some(Fault::HelloTimeout);
                }
                if failure.is_none() && now >= running.next_ping && running.welcomed {
                    match self
                        .hub
                        .session_mut(&id)
                        .and_then(|session| session.ping().ok())
                    {
                        Some(ping) => {
                            if let Err(error) = running.writer.queue(&ping) {
                                failure =
                                    Some(Fault::Exited(format!("heartbeat write failed: {error}")));
                            } else {
                                running.next_ping = now + HEARTBEAT;
                            }
                        }
                        None => failure = Some(Fault::MissedHeartbeat),
                    }
                }

                if failure.is_none() {
                    loop {
                        match running.reader.read_frame(&mut running.socket) {
                            Ok(Some(frame)) => {
                                let outcome = match self.hub.session_mut(&id) {
                                    Some(session) => session.handle_frame(&frame, Instant::now()),
                                    None => Err(Fault::Exited("session missing".into())),
                                };
                                match outcome {
                                    Ok(Outcome::Welcome(event)) => {
                                        running.welcomed = true;
                                        running.next_ping = Instant::now() + HEARTBEAT;
                                        outputs.push(ExtensionOutput::Send(event));
                                        outputs.extend(
                                            self.hub.available(&id).map(ExtensionOutput::Shell),
                                        );
                                    }
                                    Ok(Outcome::Reply(event)) => {
                                        outputs.push(ExtensionOutput::Send(event))
                                    }
                                    Ok(Outcome::Upsert(key)) => {
                                        if let Some(update) = self.hub.upsert(&id, &key) {
                                            outputs.push(ExtensionOutput::Shell(update));
                                        }
                                    }
                                    Ok(Outcome::Removed(key)) => {
                                        outputs.push(ExtensionOutput::Shell(ToShell::Removed {
                                            extension: id.clone(),
                                            key,
                                        }))
                                    }
                                    Ok(Outcome::Notify {
                                        title,
                                        body,
                                        icon,
                                        id: notification_id,
                                        actions,
                                    }) => outputs.push(ExtensionOutput::Shell(
                                        ToShell::Notification {
                                            extension: id.clone(),
                                            title,
                                            body,
                                            icon,
                                            id: notification_id,
                                            actions,
                                        },
                                    )),
                                    Ok(Outcome::Subscribed) => {
                                        self.next_status = Some(Instant::now())
                                    }
                                    Ok(Outcome::SearchResults(results)) => outputs.extend(
                                        self.hub
                                            .search_results(&id, results)
                                            .map(ExtensionOutput::Shell),
                                    ),
                                    Ok(Outcome::CopySecret(text)) => {
                                        outputs.push(ExtensionOutput::Shell(ToShell::CopySecret {
                                            extension: id.clone(),
                                            text,
                                        }))
                                    }
                                    Ok(Outcome::Nothing) => {}
                                    Err(error) => {
                                        failure = Some(error);
                                        break;
                                    }
                                }
                                self.last_extension_frame = Instant::now();
                            }
                            Ok(None) => break,
                            Err(FrameError::Closed) => {
                                failure = Some(Fault::Exited("connection closed".into()));
                                break;
                            }
                            Err(FrameError::TooLarge(size)) => {
                                failure = Some(Fault::FrameTooLarge);
                                eprintln!(
                                    "tuna-extension-broker: {} sent oversized frame ({size} bytes)",
                                    self.extensions[index].manifest.id
                                );
                                break;
                            }
                            Err(FrameError::Io(error)) => {
                                failure = Some(Fault::Exited(error.to_string()));
                                break;
                            }
                        }
                    }
                }
            }

            for output in outputs {
                match output {
                    ExtensionOutput::Send(event) => {
                        if let Some(running) = self.extensions[index].running.as_mut() {
                            if let Err(error) = running.writer.queue(&event) {
                                failure = Some(Fault::Exited(format!("write failed: {error}")));
                            }
                        }
                    }
                    ExtensionOutput::Shell(message) => self.publish(&message),
                }
            }

            if failure.is_none() {
                if let Some(running) = self.extensions[index].running.as_mut() {
                    if let Err(error) = running.writer.flush(&mut running.socket) {
                        failure = Some(Fault::Exited(format!("write failed: {error}")));
                    }
                }
            }

            if let Some(reason) = failure {
                self.fail_extension(index, reason, Instant::now());
            } else if self.extensions[index].running.is_some() {
                let wait_result = self.extensions[index]
                    .running
                    .as_mut()
                    .map(|running| running.child.try_wait());
                match wait_result {
                    Some(Ok(Some(status))) => self.fail_extension(
                        index,
                        Fault::Exited(status.to_string()),
                        Instant::now(),
                    ),
                    Some(Err(error)) => {
                        let fault = Fault::Exited(format!("wait failed: {error}"));
                        self.fail_extension(index, fault, Instant::now())
                    }
                    _ => {}
                }
            }
        }
    }

    /// The event a shell request puts to an extension, if any.
    fn route(&mut self, request: FromShell) -> Option<(String, Event)> {
        if let FromShell::Search {
            extension,
            serial,
            query,
        } = request
        {
            let event = self.hub.search(&extension, serial, &query)?;
            return Some((extension, event));
        }
        self.hub.route(&request)
    }

    fn poll_link(&mut self) {
        if self.link_closed {
            return;
        }
        loop {
            match self.link_reader.read_frame(&mut self.link) {
                Ok(Some(frame)) => {
                    let request = match serde_json::from_slice::<FromShell>(&frame) {
                        Ok(request) => request,
                        Err(error) => {
                            eprintln!("tuna-extension-broker: invalid shell frame: {error}");
                            continue;
                        }
                    };
                    if request == FromShell::Reconnect {
                        // Sent once the queue is empty, so repeated
                        // requests never stack snapshots. The first
                        // snapshot is on its way without asking.
                        self.resync = self.snapshot_sent;
                    } else if let FromShell::SetRevoked { revoked } = request {
                        self.set_revoked(revoked);
                    } else if let FromShell::SetExtensions { manifests } = request {
                        self.set_extensions(manifests);
                    } else if let FromShell::Restart { extension } = request {
                        self.restart_extension(&extension);
                    } else if let FromShell::CheckExecutable { extension } = request {
                        self.check_executable(&extension);
                    } else if let Some((id, event)) = self.route(request) {
                        if let Some(index) = self
                            .extensions
                            .iter()
                            .position(|extension| extension.manifest.id == id)
                        {
                            let result = self.extensions[index]
                                .running
                                .as_mut()
                                .map(|running| running.writer.queue(&event));
                            if let Some(Err(error)) = result {
                                self.fail_extension(
                                    index,
                                    Fault::Exited(format!("shell event write failed: {error}")),
                                    Instant::now(),
                                );
                            }
                        }
                    }
                }
                Ok(None) => break,
                Err(FrameError::Closed) => {
                    self.close_link("shell link closed");
                    break;
                }
                Err(FrameError::TooLarge(size)) => {
                    self.close_link(format!("shell frame too large ({size} bytes)"));
                    break;
                }
                Err(FrameError::Io(error)) => {
                    self.close_link(format!("shell link read failed: {error}"));
                    break;
                }
            }
        }
    }
}

fn could_not_start(error: &io::Error) -> Fault {
    Fault::Exited(format!("could not start: {error}"))
}

/// `id`'s revoked set; an empty one is the same as no entry.
fn revoked_for<'a>(
    revoked: &'a BTreeMap<String, BTreeSet<Capability>>,
    id: &str,
) -> Option<&'a BTreeSet<Capability>> {
    revoked.get(id).filter(|set| !set.is_empty())
}

enum ExtensionOutput {
    Send(Event),
    Shell(ToShell),
}

fn running(mut launched: Launched, image: Option<Image>) -> io::Result<RunningExtension> {
    let exit = launched.socket.set_nonblocking(true).and_then(|()| {
        Ok(pidfd_open(
            Pid::from_child(&launched.child),
            PidfdFlags::empty(),
        )?)
    });
    let exit = match exit {
        Ok(exit) => exit,
        Err(error) => {
            let _ = launched.child.kill();
            let _ = launched.child.wait();
            return Err(error);
        }
    };
    Ok(RunningExtension {
        child: launched.child,
        image,
        exit,
        socket: launched.socket,
        reader: FrameReader::new(),
        writer: FrameQueue::default(),
        next_ping: Instant::now() + HEARTBEAT,
        hello_deadline: Instant::now() + HELLO_TIMEOUT,
        welcomed: false,
        _proxy: launched.proxy,
    })
}

fn shell_link_from_stdin() -> Result<UnixStream, String> {
    let owned = io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .map_err(|e| format!("cannot clone shell-link stdin: {e}"))?;
    let link = UnixStream::from(owned);
    let socket_type = rustix::net::sockopt::socket_type(&link)
        .map_err(|e| format!("usage: shell-link stdin must be a Unix stream socket: {e}"))?;
    if socket_type != rustix::net::SocketType::STREAM {
        return Err("usage: shell-link stdin must be a Unix stream socket".into());
    }
    let socket_domain = rustix::net::sockopt::socket_domain(&link)
        .map_err(|e| format!("usage: shell-link stdin must be a Unix stream socket: {e}"))?;
    if socket_domain != rustix::net::AddressFamily::UNIX {
        return Err("usage: shell-link stdin must be a Unix stream socket".into());
    }
    Ok(link)
}

fn run() -> Result<(), String> {
    follow_owner()?;
    let args = parse_args(std::env::args_os().skip(1))?;

    let manifests = read_manifests(args.manifests, &[], read_manifest);

    let reconnect_listener = ReconnectListener::from_env()?;
    let link = shell_link_from_stdin()?;
    link.set_nonblocking(true)
        .map_err(|e| format!("cannot configure shell-link stdin: {e}"))?;

    let mut broker = Broker::new(link, reconnect_listener, manifests);
    broker
        .run()
        .map_err(|e| format!("cannot wait for events: {e}"))
}

fn main() {
    if let Err(error) = run() {
        eprintln!("tuna-extension-broker: {error}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::thread;
    use tuna_extension::broker::Contribution;
    use tuna_extension::limits::MAX_FRAME;
    use tuna_extension::link::link_reader;
    use tuna_extension::supervisor::MAX_RESTARTS;

    fn parse(args: &[&str]) -> Result<Arguments, String> {
        parse_args(args.iter().map(OsString::from))
    }

    #[test]
    fn arguments_are_optional_manifests_and_reject_unknown_flags() {
        assert!(parse(&[]).unwrap().manifests.is_empty());
        assert_eq!(
            parse(&["--link-fd", "3", "hello.toml"]).err().as_deref(),
            Some("unknown option `--link-fd`; usage: tuna-extension-broker [manifest.toml...]")
        );
        assert!(parse(&["hello.toml"]).is_ok());
    }

    #[test]
    fn reconnect_socket_recovers_after_broker_is_killed() {
        const MODE_ENV: &str = "TUNA_EXTENSION_BROKER_RECONNECT_TEST_MODE";
        const READY_ENV: &str = "TUNA_EXTENSION_BROKER_RECONNECT_TEST_READY";

        if let Ok(mode) = std::env::var(MODE_ENV) {
            let path = std::env::var_os(RECONNECT_SOCKET_ENV).unwrap();
            let path = PathBuf::from(path);
            let ready = PathBuf::from(std::env::var_os(READY_ENV).unwrap());
            match mode.as_str() {
                "hold" => {
                    let _listener = UnixListener::bind(&path).unwrap();
                    std::fs::write(&ready, b"ready").unwrap();
                    loop {
                        thread::sleep(Duration::from_secs(1));
                    }
                }
                "restart" => {
                    drop(ReconnectListener::from_env().unwrap());
                    return;
                }
                _ => panic!("unknown reconnect test mode"),
            }
        }

        let directory = tempfile::Builder::new()
            .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .tempdir()
            .unwrap();
        let path = directory.path().join("broker.sock");
        let ready = path.with_extension("ready");
        let executable = std::env::current_exe().unwrap();

        let mut broker = Command::new(&executable)
            .args([
                "--exact",
                "tests::reconnect_socket_recovers_after_broker_is_killed",
            ])
            .env(MODE_ENV, "hold")
            .env(READY_ENV, &ready)
            .env(RECONNECT_SOCKET_ENV, &path)
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut early_exit = None;
        while !ready.exists() && Instant::now() < deadline {
            if let Some(status) = broker.try_wait().unwrap() {
                early_exit = Some(status);
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        if !ready.exists() {
            if early_exit.is_none() {
                let _ = broker.kill();
                let _ = broker.wait();
            }
            panic!("broker helper did not bind in time: {early_exit:?}");
        }
        broker.kill().unwrap();
        let status = broker.wait().unwrap();
        assert!(!status.success(), "broker helper was not killed");
        std::fs::remove_file(&ready).unwrap();

        let restart = Command::new(executable)
            .args([
                "--exact",
                "tests::reconnect_socket_recovers_after_broker_is_killed",
            ])
            .env(MODE_ENV, "restart")
            .env(READY_ENV, &ready)
            .env(RECONNECT_SOCKET_ENV, &path)
            .status()
            .unwrap();
        assert!(
            restart.success(),
            "broker could not rebind its stale socket"
        );
        assert!(!path.exists(), "restarted broker left its socket behind");
    }

    /// A broker with no extensions whose first snapshot has been sent,
    /// and the shell's end of its link.
    fn connected_broker() -> (Broker, UnixStream) {
        // Tests run at once, and two can read the same time from the clock.
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let (link, peer) = UnixStream::pair().unwrap();
        let path = std::env::temp_dir().join(format!(
            "tuna-extension-broker-test-{}-{}-{}.sock",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let metadata = std::fs::symlink_metadata(&path).unwrap();
        let listener = ReconnectListener {
            listener,
            path,
            device: metadata.dev(),
            inode: metadata.ino(),
        };
        let mut broker = Broker::new(link, listener, Vec::new());
        broker.snapshot_sent = true;
        (broker, peer)
    }

    /// A connected broker with one extension, not launched yet, that
    /// places it with `helper`. `cat` runs until its socket closes.
    fn placing_broker(helper: &Path) -> (Broker, UnixStream) {
        let (mut broker, peer) = connected_broker();
        let path = PathBuf::from("/x/org.example.Scope-Test.toml");
        let manifest = Manifest::parse(
            "id = \"org.example.Scope-Test\"\nname = \"Scope\"\nexec = \"/bin/cat\"\napi = 1\n",
            &path,
            true,
        )
        .unwrap();
        broker.hub.mark_down(&manifest.id);
        broker.extensions.push(Extension::new(path, manifest));
        broker.placer = Placer {
            helper: helper.into(),
            enabled: true,
        };
        (broker, peer)
    }

    fn revoke(capabilities: &[Capability]) -> BTreeMap<String, BTreeSet<Capability>> {
        BTreeMap::from([(
            "org.example.Scope-Test".to_owned(),
            capabilities.iter().copied().collect(),
        )])
    }

    fn child_pid(broker: &Broker) -> u32 {
        broker.extensions[0].running.as_ref().unwrap().child.id()
    }

    #[test]
    fn broker_asks_for_a_scope_on_every_launch() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let helper = directory.path().join("helper");
        std::fs::write(
            &source,
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >>\"${0%/*}/calls\"\n",
        )
        .unwrap();
        // `install` writes the script, so no process another test forks
        // meanwhile holds it open for writing (ETXTBSY).
        assert!(Command::new("install")
            .args(["-m", "755"])
            .args([&source, &helper])
            .status()
            .unwrap()
            .success());
        let calls = directory.path().join("calls");
        let expect_call = |number: usize, pid: u32| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let text = std::fs::read_to_string(&calls).unwrap_or_default();
                let lines: Vec<_> = text.lines().collect();
                if text.ends_with('\n') && lines.len() >= number {
                    assert_eq!(lines.len(), number, "{text}");
                    let unit = format!("app-tuna-ext-org.example.Scope\\x2dTest-{pid}.scope");
                    assert_eq!(
                        lines[number - 1],
                        tuna_extension::scope::start_scope_args(&unit, pid).join(" ")
                    );
                    return;
                }
                assert!(Instant::now() < deadline, "no call {number}: {text}");
                thread::sleep(Duration::from_millis(10));
            }
        };
        let (mut broker, _peer) = placing_broker(&helper);

        broker.set_revoked(BTreeMap::new());
        let first = child_pid(&broker);
        expect_call(1, first);

        broker.set_revoked(revoke(&[Capability::SendNotification]));
        let second = child_pid(&broker);
        assert_ne!(first, second);
        expect_call(2, second);

        let now = Instant::now();
        broker.fail_extension(0, Fault::Exited("crashed".into()), now);
        broker.restart_due(now + Duration::from_secs(5));
        expect_call(3, child_pid(&broker));

        broker.stop_extension(0);
    }

    #[test]
    fn a_missing_scope_helper_leaves_the_extension_running() {
        let directory = tempfile::tempdir().unwrap();
        let (mut broker, _peer) = placing_broker(&directory.path().join("missing"));

        broker.set_revoked(BTreeMap::new());
        let pid = child_pid(&broker);
        thread::sleep(Duration::from_millis(100));
        broker.poll_extensions(Instant::now());

        assert_eq!(child_pid(&broker), pid);
        assert!(broker.extensions[0].restart_at.is_none());
        assert!(!broker.extensions[0].disabled);
        broker.stop_extension(0);
    }

    #[test]
    fn a_manual_restart_waits_for_the_revocations() {
        let (mut broker, _peer) = placing_broker(Path::new("/nonexistent"));
        let id = broker.extensions[0].manifest.id.clone();
        broker.restart_extension(&id);
        assert!(broker.extensions[0].running.is_none());
        assert!(broker.extensions[0].restart_at.is_none());

        broker.set_revoked(BTreeMap::new());
        let first = child_pid(&broker);
        // One already waiting out its backoff starts at once.
        let fault = Fault::Exited("crashed".into());
        broker.fail_extension(0, fault, Instant::now());
        assert!(broker.extensions[0].restart_at.is_some());
        broker.restart_extension(&id);
        assert_ne!(child_pid(&broker), first);
        assert!(broker.extensions[0].restart_at.is_none());
        broker.stop_extension(0);
    }

    #[test]
    fn a_replaced_executable_leaves_the_restart_budget_as_it_is() {
        let directory = tempfile::tempdir().unwrap();
        let exec = directory.path().join("extension");
        // `install` for the reason in `broker_asks_for_a_scope_on_every_launch`.
        let replace = || {
            let staging = directory.path().join("staging");
            assert!(Command::new("install")
                .args(["-m", "755", "/bin/cat"])
                .arg(&staging)
                .status()
                .unwrap()
                .success());
            std::fs::rename(&staging, &exec).unwrap();
        };
        replace();
        let (mut broker, _peer) = placing_broker(Path::new("/nonexistent"));
        broker.extensions[0].manifest.exec = exec.clone();
        let id = broker.extensions[0].manifest.id.clone();
        broker.set_revoked(BTreeMap::new());

        // More replacements than the budget has restarts spend none of it.
        let mut pid = child_pid(&broker);
        for _ in 0..=MAX_RESTARTS {
            broker.check_executable(&id);
            assert_eq!(child_pid(&broker), pid, "not replaced");
            replace();
            broker.check_executable(&id);
            assert_ne!(child_pid(&broker), pid);
            pid = child_pid(&broker);
        }

        // One between any two failures gives none of it back.
        let now = Instant::now();
        for _ in 0..MAX_RESTARTS {
            broker.fail_extension(0, Fault::Exited("crashed".into()), now);
            let restart_at = broker.extensions[0].restart_at;
            assert!(restart_at.is_some());
            // Nor does it cut the backoff short.
            replace();
            broker.check_executable(&id);
            assert!(broker.extensions[0].running.is_none());
            assert_eq!(broker.extensions[0].restart_at, restart_at);
            broker.restart_due(restart_at.unwrap());
            pid = child_pid(&broker);
            replace();
            broker.check_executable(&id);
            assert_ne!(child_pid(&broker), pid);
        }
        broker.fail_extension(0, Fault::Exited("crashed".into()), now);
        assert!(broker.extensions[0].disabled);

        // Turned off, it stays off.
        replace();
        broker.check_executable(&id);
        assert!(broker.extensions[0].disabled);
        assert!(broker.extensions[0].running.is_none());
        assert!(broker.extensions[0].restart_at.is_none());
    }

    #[test]
    fn a_new_set_keeps_restart_state_until_the_extension_is_removed() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("org.example.State.toml");
        let write = |name: &str| {
            std::fs::write(
                &path,
                format!(
                    "id = \"org.example.State\"\nname = \"{name}\"\nexec = \"/bin/cat\"\napi = 1\n"
                ),
            )
            .unwrap();
        };
        let (mut broker, _peer) = connected_broker();
        broker.set_revoked(BTreeMap::new());
        write("One");
        broker.set_extensions(vec![path.clone()]);
        assert!(broker.extensions[0].running.is_some());

        // A pending restart stays pending, and will use the new manifest.
        let now = Instant::now();
        broker.fail_extension(0, Fault::Exited("crashed".into()), now);
        let restart_at = broker.extensions[0].restart_at;
        assert!(restart_at.is_some());
        write("Two");
        broker.set_extensions(vec![path.clone()]);
        assert_eq!(broker.extensions[0].manifest.name, "Two");
        assert_eq!(broker.extensions[0].restart_at, restart_at);
        assert!(broker.extensions[0].running.is_none());

        while !broker.extensions[0].disabled {
            broker.fail_extension(0, Fault::Exited("crashed".into()), now);
        }
        write("Three");
        broker.set_extensions(vec![path.clone()]);
        assert!(broker.extensions[0].disabled);
        assert!(broker.extensions[0].running.is_none());

        // Nor does a manifest that cannot be read reset it.
        std::fs::write(&path, "id = ").unwrap();
        broker.set_extensions(vec![path.clone()]);
        assert!(broker.extensions[0].disabled);
        assert_eq!(broker.extensions[0].manifest.name, "Three");
        write("Three");

        broker.set_extensions(Vec::new());
        assert!(broker.extensions.is_empty());
        assert_eq!(
            broker.hub.snapshot(),
            [ToShell::SnapshotBegin, ToShell::SnapshotEnd]
        );

        // Enabled again, it starts afresh.
        broker.set_extensions(vec![path.clone()]);
        assert!(broker.extensions[0].running.is_some());
        broker.fail_extension(0, Fault::Exited("crashed".into()), now);
        assert!(!broker.extensions[0].disabled);
    }

    #[test]
    fn a_skipped_path_keeps_the_extension_it_names() {
        let id = "org.example.Kept";
        let directory = tempfile::tempdir().unwrap();
        let write = |path: &Path, name: &str| {
            std::fs::write(
                path,
                format!("id = \"{id}\"\nname = \"{name}\"\nexec = \"/bin/cat\"\napi = 1\n"),
            )
            .unwrap();
        };
        let file = directory.path().join(format!("{id}.toml"));
        write(&file, "Kept");
        // The link's own name says nothing about the id.
        let link = directory.path().join("link.toml");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let other_directory = directory.path().join("other");
        std::fs::create_dir(&other_directory).unwrap();
        let other = other_directory.join(format!("{id}.toml"));
        write(&other, "Other");

        let (mut broker, _peer) = connected_broker();
        broker.set_revoked(BTreeMap::new());
        broker.set_extensions(vec![link.clone()]);
        let pid = child_pid(&broker);

        std::fs::write(&file, "id = ").unwrap();
        for paths in [
            vec![link.clone()],
            // It still comes before a second manifest with its id.
            vec![link.clone(), other.clone()],
            // Known by its file name where the path itself is new.
            vec![file.clone()],
            vec![PathBuf::from(format!("{id}.toml"))],
        ] {
            broker.set_extensions(paths.clone());
            assert_eq!(broker.extensions.len(), 1, "{paths:?}");
            assert_eq!(broker.extensions[0].manifest.name, "Kept", "{paths:?}");
            assert_eq!(child_pid(&broker), pid, "{paths:?}");
        }

        broker.set_extensions(vec![directory.path().join("org.example.Unknown.toml")]);
        assert!(broker.extensions.is_empty());
    }

    #[test]
    fn state_updates_past_the_threshold_wait_for_a_snapshot() {
        let (mut broker, _peer) = connected_broker();
        for n in 0..40 {
            broker.publish(&ToShell::Upsert {
                extension: "org.example.Burst".into(),
                key: "menu".into(),
                contribution: Contribution::Indicator {
                    icon: "x".into(),
                    label: n.to_string(),
                    tooltip: "x".repeat(28 * 1024),
                    area: Default::default(),
                    tone: Default::default(),
                },
            });
        }

        assert!(!broker.link_closed);
        assert!(broker.resync);
        assert!(broker.link_writer.queued_bytes < MAX_QUEUED_BYTES);
    }

    /// Whether each queued report of a failure asks the shell for a notice.
    fn queued_announcements(broker: &mut Broker) -> Vec<bool> {
        std::mem::take(&mut broker.link_writer)
            .frames
            .iter()
            .filter_map(|frame| match serde_json::from_slice(&frame[4..]).unwrap() {
                ToShell::Failed { announce, .. } => Some(announce),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_dropped_failure_is_announced_by_the_next_snapshot() {
        fn before_the_first_snapshot(broker: &mut Broker) {
            broker.snapshot_sent = false;
        }
        fn without_a_link(broker: &mut Broker) {
            broker.link_closed = true;
        }
        fn while_the_shell_is_behind(broker: &mut Broker) {
            broker.link_writer.queued_bytes = RESYNC_QUEUED_BYTES;
        }
        let (mut broker, _peer) = placing_broker(Path::new("/nonexistent"));
        let spend_budget = |broker: &mut Broker| {
            // What a restart on request does, bar the launch.
            broker.extensions[0].budget.reset();
            broker.extensions[0].disabled = false;
            while !broker.extensions[0].disabled {
                broker.fail_extension(0, Fault::Exited("crashed".into()), Instant::now());
            }
        };
        for drop_deltas in [
            before_the_first_snapshot,
            without_a_link,
            while_the_shell_is_behind,
        ] {
            drop_deltas(&mut broker);
            spend_budget(&mut broker);
            assert!(queued_announcements(&mut broker).is_empty());
            broker.link_closed = false;
            broker.send_snapshot();
            assert_eq!(queued_announcements(&mut broker), [true]);
            broker.send_snapshot();
            assert_eq!(queued_announcements(&mut broker), [false]);
        }

        // A delta that is queued leaves nothing to the snapshot.
        spend_budget(&mut broker);
        assert_eq!(queued_announcements(&mut broker), [true]);
        broker.send_snapshot();
        assert_eq!(queued_announcements(&mut broker), [false]);
    }

    #[test]
    fn a_snapshot_over_the_queue_limit_leaves_room_for_notifications() {
        let (mut broker, mut peer) = connected_broker();
        let notification = ToShell::Notification {
            extension: "org.example.Test".into(),
            title: "Title".into(),
            body: String::new(),
            icon: String::new(),
            id: String::new(),
            actions: Vec::new(),
        };
        let snapshot: Vec<_> = (0..24)
            .map(|n| ToShell::Upsert {
                extension: "org.example.Test".into(),
                key: n.to_string(),
                contribution: Contribution::Indicator {
                    icon: "x".into(),
                    label: String::new(),
                    tooltip: "x".repeat(MAX_FRAME),
                    area: Default::default(),
                    tone: Default::default(),
                },
            })
            .collect();
        broker.link_writer.queue_snapshot(&snapshot).unwrap();
        assert!(broker.link_writer.queued_bytes > MAX_QUEUED_BYTES);

        // Neither closes the link nor counts as the shell falling behind.
        broker.publish(&ToShell::Available {
            extension: "org.example.Test".into(),
            sandbox: None,
        });
        broker.publish(&notification);
        assert!(!broker.link_closed);
        assert!(!broker.resync);

        let reader = thread::spawn(move || {
            let mut frames = link_reader();
            let mut count = 0;
            loop {
                let frame = frames.read_frame(&mut peer).unwrap().unwrap();
                count += 1;
                if serde_json::from_slice::<ToShell>(&frame).unwrap() == notification {
                    return count;
                }
            }
        });
        while !broker.link_writer.frames.is_empty() {
            broker.flush_link();
        }
        assert_eq!(reader.join().unwrap(), snapshot.len() + 2);
        assert_eq!(broker.link_writer.queued_bytes, 0);
        assert_eq!(broker.link_writer.backlog(), 0);
    }

    #[test]
    fn repeated_resync_requests_queue_no_snapshots_behind_other_frames() {
        let (mut broker, mut peer) = connected_broker();
        broker.link.set_nonblocking(true).unwrap();
        broker.publish(&ToShell::Available {
            extension: "org.example.Test".into(),
            sandbox: None,
        });
        for _ in 0..50 {
            write_frame(&mut peer, &FromShell::Reconnect).unwrap();
        }

        broker.poll_link();

        assert!(!broker.link_closed);
        assert!(broker.resync);
        assert_eq!(broker.link_writer.frames.len(), 1);
    }

    #[test]
    fn a_shell_that_is_behind_goes_without_search_answers() {
        fn before_the_first_snapshot(broker: &mut Broker) {
            broker.snapshot_sent = false;
        }
        fn resyncing(broker: &mut Broker) {
            broker.resync = true;
        }
        fn backlogged(broker: &mut Broker) {
            broker.link_writer.queued_bytes = RESYNC_QUEUED_BYTES;
        }
        fn full(broker: &mut Broker) {
            broker.link_writer.queued_bytes = MAX_QUEUED_BYTES;
        }
        let answer = ToShell::SearchResults {
            extension: "org.example.Test".into(),
            serial: 1,
            results: Vec::new(),
        };
        for behind in [before_the_first_snapshot, resyncing, backlogged, full] {
            let (mut broker, _peer) = connected_broker();
            behind(&mut broker);
            let resync = broker.resync;
            broker.publish(&answer);
            assert!(!broker.link_closed);
            assert_eq!(broker.resync, resync, "no snapshot makes up for it");
            assert!(broker.link_writer.frames.is_empty());
            assert!(broker.pending_notifications.frames.is_empty());
        }
        let (mut broker, _peer) = connected_broker();
        broker.publish(&answer);
        assert_eq!(broker.link_writer.frames.len(), 1);
    }

    #[test]
    fn publish_backpressure_closes_shell_link() {
        let (mut broker, mut peer) = connected_broker();
        broker.link_writer.queued_bytes = MAX_QUEUED_BYTES;

        broker.publish(&ToShell::Notification {
            extension: "org.example.Burst".into(),
            title: "Title".into(),
            body: String::new(),
            icon: String::new(),
            id: String::new(),
            actions: Vec::new(),
        });

        assert!(broker.link_closed);
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        assert!(matches!(peer.read(&mut [0u8; 16]), Ok(0)));
    }
}
