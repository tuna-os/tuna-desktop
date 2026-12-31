//! Read-only system status for extensions (`read-system-status`,
//! docs/extensions.md "System status").
//!
//! An extension subscribes to a [`Topic`] and the shell sends its value
//! once, and again when it changes ([`crate::protocol::Event::Status`]).
//! The host that owns the extensions detects and polls with one
//! [`Monitor`], so extensions need no file or process access for it.
//! What each session is owed is [`Subscriptions`]' business.
//!
//! Every topic is something a user may not expect an extension to know:
//! a new one needs an entry in docs/security-model.md, "System status
//! topics".

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::protocol::Event;

/// Overrides the root the host detects under, for proofs. Extensions
/// never see it.
pub const ROOT_ENV: &str = "TUNA_SYSTEM_STATUS_ROOT";

/// How often a host that watches no files reads the status, and how often
/// one that does looks for `bootc`'s answer ([`Monitor::next_read`]).
pub const POLL: Duration = Duration::from_secs(5);
/// How often `uptime` is sent.
pub const UPTIME_EVERY: Duration = Duration::from_secs(3600);
/// `bootc status` is slow, so it runs at most this often.
const BOOTC_EVERY: Duration = Duration::from_secs(300);
const BOOTC_TIMEOUT: Duration = Duration::from_secs(10);
const BOOTC_MAX_OUTPUT: u64 = 1024 * 1024;
const BOOTC: &str = "usr/bin/bootc";

/// Files whose presence means an update waits for a restart.
const MARKERS: [(&str, RestartSource); 4] = [
    ("run/ostree/staged-deployment", RestartSource::Ostree),
    ("run/composefs/staged-deployment", RestartSource::Composefs),
    ("run/reboot-required", RestartSource::RebootRequired),
    ("var/run/reboot-required", RestartSource::RebootRequired),
];

/// Something an extension can subscribe to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Topic {
    /// Whether an update waits for a restart ([`RestartPending`]).
    RestartPending,
    /// How long the system has been up ([`Uptime`]).
    Uptime,
}

impl Topic {
    pub const ALL: [Topic; 2] = [Topic::RestartPending, Topic::Uptime];

    /// The wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Topic::RestartPending => "restart-pending",
            Topic::Uptime => "uptime",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == name)
    }
}

/// What said that a restart is pending.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestartSource {
    /// `bootc status` reports a staged deployment.
    Bootc,
    /// `/run/ostree/staged-deployment`.
    Ostree,
    /// `/run/composefs/staged-deployment`.
    Composefs,
    /// `/run/reboot-required`.
    RebootRequired,
}

/// The value of [`Topic::RestartPending`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestartPending {
    pub pending: bool,
    /// When the update was staged, in Unix seconds, if that is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    /// Set whenever `pending` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<RestartSource>,
}

/// The value of [`Topic::Uptime`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Uptime {
    pub seconds: u64,
}

/// The first restart marker under `root`, dated by its mtime.
fn marker(root: &Path) -> Option<RestartPending> {
    MARKERS.into_iter().find_map(|(file, source)| {
        let metadata = std::fs::metadata(root.join(file)).ok()?;
        let since = metadata
            .modified()
            .ok()
            .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
            .map(|at| at.as_secs());
        Some(RestartPending {
            pending: true,
            since,
            source: Some(source),
        })
    })
}

/// Whether `bootc status --format=json` reports a staged deployment.
/// Its image timestamp is when the image was built, not when it was
/// staged, so it is no `since`.
fn bootc_staged(json: &[u8]) -> bool {
    serde_json::from_slice::<Value>(json)
        .ok()
        .and_then(|v| v.pointer("/status/staged").map(|s| !s.is_null()))
        .unwrap_or(false)
}

/// Run `program status`, bounded in time and output. Blocks.
fn run_bootc(program: &Path) -> bool {
    let Ok(mut child) = Command::new(program)
        .args(["status", "--format=json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let (tx, rx) = mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = stdout.take(BOOTC_MAX_OUTPUT).read_to_end(&mut out);
            let _ = tx.send(out);
        });
    }
    let deadline = Instant::now() + BOOTC_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    };
    let left = deadline.saturating_duration_since(Instant::now());
    status.success() && rx.recv_timeout(left).is_ok_and(|out| bootc_staged(&out))
}

fn uptime(root: &Path) -> Option<Uptime> {
    let text = std::fs::read_to_string(root.join("proc/uptime")).ok()?;
    let seconds: f64 = text.split_whitespace().next()?.parse().ok()?;
    (seconds >= 0.0).then_some(Uptime {
        seconds: seconds as u64,
    })
}

/// What was read; a topic that is not known (yet) is `None`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Readings {
    pub restart: Option<RestartPending>,
    pub uptime: Option<Uptime>,
}

impl Readings {
    fn value(&self, topic: Topic) -> Option<Value> {
        match topic {
            Topic::RestartPending => serde_json::to_value(self.restart?).ok(),
            Topic::Uptime => serde_json::to_value(self.uptime?).ok(),
        }
    }
}

/// Detects the status for every extension of one host.
#[derive(Debug)]
pub struct Monitor {
    root: PathBuf,
    /// The last answer from `bootc status`.
    staged: Option<bool>,
    asked: Option<Instant>,
    asking: Option<Receiver<bool>>,
}

impl Monitor {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            staged: None,
            asked: None,
            asking: None,
        }
    }

    /// Of the running system, or of [`ROOT_ENV`].
    pub fn from_env() -> Self {
        Self::new(std::env::var_os(ROOT_ENV).unwrap_or_else(|| "/".into()))
    }

    /// The files that say a restart is pending. A host that hears of them
    /// need not poll: it reads when one changes and after [`Self::next_read`].
    pub fn markers(&self) -> impl Iterator<Item = PathBuf> + '_ {
        MARKERS.into_iter().map(|(file, _)| self.root.join(file))
    }

    /// When to read again after a read at `now`, if no marker changes before:
    /// for `bootc`'s answer, to ask it again, and for the hourly uptime.
    pub fn next_read(&self, now: Instant) -> Duration {
        if self.asking.is_some() {
            return POLL;
        }
        self.asked
            .map(|at| BOOTC_EVERY.saturating_sub(now.saturating_duration_since(at)))
            .filter(|left| !left.is_zero())
            .unwrap_or(BOOTC_EVERY)
    }

    /// Read `topics` now, without blocking. `bootc status` runs on its
    /// own thread, and only while no marker answers; `restart` is `None`
    /// until its first answer, never a guess.
    pub fn read(&mut self, topics: &[Topic], now: Instant) -> Readings {
        Readings {
            restart: topics
                .contains(&Topic::RestartPending)
                .then(|| marker(&self.root).or_else(|| self.bootc(now)))
                .flatten(),
            uptime: topics
                .contains(&Topic::Uptime)
                .then(|| uptime(&self.root))
                .flatten(),
        }
    }

    fn bootc(&mut self, now: Instant) -> Option<RestartPending> {
        let due = self
            .asked
            .is_none_or(|at| now.saturating_duration_since(at) >= BOOTC_EVERY);
        if self.asking.is_none() && due {
            self.asked = Some(now);
            let program = self.root.join(BOOTC);
            if program.exists() {
                let (tx, rx) = mpsc::channel();
                std::thread::spawn(move || {
                    let _ = tx.send(run_bootc(&program));
                });
                self.asking = Some(rx);
            } else {
                self.staged = Some(false);
            }
        }
        if let Some(answer) = &self.asking {
            match answer.try_recv() {
                Ok(staged) => {
                    self.staged = Some(staged);
                    self.asking = None;
                }
                Err(TryRecvError::Disconnected) => {
                    self.staged = Some(false);
                    self.asking = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        self.staged.map(|staged| RestartPending {
            pending: staged,
            since: None,
            source: staged.then_some(RestartSource::Bootc),
        })
    }
}

/// One session's topics, each with what it was last sent and when.
#[derive(Debug, Default)]
pub struct Subscriptions(BTreeMap<Topic, Option<(Value, Instant)>>);

impl Subscriptions {
    /// Subscribing again sends the value again.
    pub fn add(&mut self, topic: Topic) {
        self.0.insert(topic, None);
    }

    pub fn remove(&mut self, topic: Topic) {
        self.0.remove(&topic);
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn topics(&self) -> impl Iterator<Item = Topic> + '_ {
        self.0.keys().copied()
    }

    /// The events owed for `readings`: a first value, a changed one, or
    /// the hourly uptime.
    pub fn due(&mut self, readings: &Readings, now: Instant) -> Vec<Event> {
        let mut events = Vec::new();
        for (topic, sent) in &mut self.0 {
            let Some(value) = readings.value(*topic) else {
                continue;
            };
            let owed = match (&*sent, topic) {
                (None, _) => true,
                (Some((_, at)), Topic::Uptime) => {
                    now.saturating_duration_since(*at) >= UPTIME_EVERY
                }
                (Some((last, _)), Topic::RestartPending) => *last != value,
            };
            if owed {
                events.push(Event::Status {
                    topic: topic.as_str().to_owned(),
                    value: value.clone(),
                });
                *sent = Some((value, now));
            }
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::time::SystemTime;

    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/support/write_executable.rs"
    ));

    const STAGED_AT: u64 = 1_700_000_000;

    fn write(root: &Path, file: &str, text: &str) -> PathBuf {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    fn set_mtime(path: &Path, seconds: u64) {
        let at: SystemTime = UNIX_EPOCH + Duration::from_secs(seconds);
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    fn fake_bootc(root: &Path, script: &str) {
        // Only the child may open the file (#3276), so not `write` above.
        let path = root.join(BOOTC);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        write_executable(&path, &format!("#!/bin/sh\n{script}\n"));
    }

    /// Poll as a host does until the restart state is known.
    fn restart(monitor: &mut Monitor) -> RestartPending {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let readings = monitor.read(&[Topic::RestartPending], Instant::now());
            if let Some(restart) = readings.restart {
                return restart;
            }
            assert!(Instant::now() < deadline, "bootc never answered");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn each_restart_marker_is_detected_with_its_mtime() {
        for (file, source) in MARKERS {
            let root = tempfile::tempdir().unwrap();
            let mut monitor = Monitor::new(root.path());
            assert_eq!(restart(&mut monitor), RestartPending::default(), "{file}");
            let path = write(root.path(), file, "");
            set_mtime(&path, STAGED_AT);
            assert_eq!(
                restart(&mut monitor),
                RestartPending {
                    pending: true,
                    since: Some(STAGED_AT),
                    source: Some(source),
                },
                "{file}"
            );
            std::fs::remove_file(&path).unwrap();
            assert_eq!(restart(&mut monitor), RestartPending::default(), "{file}");
        }
    }

    #[test]
    fn a_host_that_watches_the_markers_reads_only_for_bootc() {
        let root = tempfile::tempdir().unwrap();
        fake_bootc(root.path(), "echo '{}'");
        let mut monitor = Monitor::new(root.path());
        let start = Instant::now();
        monitor.read(&[Topic::RestartPending], start);
        assert_eq!(monitor.next_read(start), POLL, "bootc has not answered");
        restart(&mut monitor);
        assert_eq!(monitor.next_read(start), BOOTC_EVERY);
        let later = start + Duration::from_secs(100);
        assert_eq!(monitor.next_read(later), BOOTC_EVERY - (later - start));
        // While a marker answers, bootc is not asked: no spin once it is due.
        assert_eq!(monitor.next_read(start + 2 * BOOTC_EVERY), BOOTC_EVERY);
        assert!(monitor
            .markers()
            .any(|path| path == root.path().join("run/ostree/staged-deployment")));
    }

    #[test]
    fn a_staged_bootc_deployment_is_detected_without_inventing_since() {
        let root = tempfile::tempdir().unwrap();
        fake_bootc(
            root.path(),
            r#"[ "$*" = "status --format=json" ] || exit 1
echo '{"status":{"staged":{"image":{"timestamp":"2023-01-01T00:00:00Z"}},"booted":{}}}'"#,
        );
        assert_eq!(
            restart(&mut Monitor::new(root.path())),
            RestartPending {
                pending: true,
                since: None,
                source: Some(RestartSource::Bootc),
            }
        );
        // A marker says when, so it wins.
        let path = write(root.path(), "run/ostree/staged-deployment", "");
        set_mtime(&path, STAGED_AT);
        let restart = restart(&mut Monitor::new(root.path()));
        assert_eq!(restart.source, Some(RestartSource::Ostree));
        assert_eq!(restart.since, Some(STAGED_AT));
    }

    #[test]
    fn nothing_staged_or_a_failing_bootc_is_not_pending() {
        for script in [
            r#"echo '{"status":{"staged":null,"booted":{}}}'"#,
            r#"echo '{"status":{}}'"#,
            "echo not json",
            r#"echo '{"status":{"staged":{}}}'; exit 1"#,
        ] {
            let root = tempfile::tempdir().unwrap();
            fake_bootc(root.path(), script);
            assert_eq!(
                restart(&mut Monitor::new(root.path())),
                RestartPending::default(),
                "{script}"
            );
        }
    }

    #[test]
    fn bootc_is_asked_rarely_and_only_for_its_topic() {
        let root = tempfile::tempdir().unwrap();
        let calls = root.path().join("calls");
        fake_bootc(root.path(), &format!("echo >>'{}'", calls.display()));
        let count = || std::fs::read_to_string(&calls).map_or(0, |t| t.lines().count());
        let mut monitor = Monitor::new(root.path());
        let start = Instant::now();
        assert_eq!(monitor.read(&[Topic::Uptime], start), Readings::default());
        assert!(monitor.asked.is_none(), "uptime needs no bootc");
        restart(&mut monitor);
        restart(&mut monitor);
        assert_eq!(count(), 1);
        monitor.read(
            &[Topic::RestartPending],
            Instant::now() + BOOTC_EVERY + BOOTC_TIMEOUT,
        );
        assert!(monitor.asking.is_some() || count() == 2, "asked again");
    }

    #[test]
    fn uptime_is_whole_seconds_from_proc() {
        let root = tempfile::tempdir().unwrap();
        let mut monitor = Monitor::new(root.path());
        let mut read = || monitor.read(&[Topic::Uptime], Instant::now()).uptime;
        assert_eq!(read(), None);
        write(root.path(), "proc/uptime", "2592000.12 1000.0\n");
        assert_eq!(read(), Some(Uptime { seconds: 2_592_000 }));
        write(root.path(), "proc/uptime", "garbage\n");
        assert_eq!(read(), None);
    }

    #[test]
    fn restart_is_sent_on_subscribe_and_on_change_and_uptime_hourly() {
        let now = Instant::now();
        let mut readings = Readings {
            restart: None,
            uptime: Some(Uptime { seconds: 10 }),
        };
        let mut subscriptions = Subscriptions::default();
        assert!(subscriptions.due(&readings, now).is_empty());
        subscriptions.add(Topic::RestartPending);
        subscriptions.add(Topic::Uptime);
        let uptime = |seconds: u64| Event::Status {
            topic: "uptime".into(),
            value: serde_json::json!({ "seconds": seconds }),
        };
        let restart = |value: Value| Event::Status {
            topic: "restart-pending".into(),
            value,
        };
        // Not known yet: nothing is claimed about it.
        assert_eq!(subscriptions.due(&readings, now), [uptime(10)]);
        readings.restart = Some(RestartPending::default());
        assert_eq!(
            subscriptions.due(&readings, now),
            [restart(serde_json::json!({"pending": false}))]
        );
        assert!(subscriptions.due(&readings, now).is_empty());
        readings.restart = Some(RestartPending {
            pending: true,
            since: Some(STAGED_AT),
            source: Some(RestartSource::RebootRequired),
        });
        readings.uptime = Some(Uptime { seconds: 3609 });
        let almost = now + UPTIME_EVERY - Duration::from_secs(1);
        assert_eq!(
            subscriptions.due(&readings, almost),
            [restart(serde_json::json!({
                "pending": true, "since": STAGED_AT, "source": "reboot-required"
            }))]
        );
        assert_eq!(
            subscriptions.due(&readings, now + UPTIME_EVERY),
            [uptime(3609)]
        );
        subscriptions.remove(Topic::Uptime);
        subscriptions.add(Topic::RestartPending);
        assert_eq!(
            subscriptions.due(&readings, now + 3 * UPTIME_EVERY).len(),
            1,
            "resubscribing sends the value again"
        );
    }
}
