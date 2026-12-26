//! The IBus daemon a shell talks to: that it is the one on `PATH`, whom its
//! panel takes calls from, and which engine it was asked for last. No toolkit
//! is used here: the GTK shell's `ibus_property_menu` and Runa both include
//! this file.

use std::fs::File;
use std::os::unix::fs::MetadataExt;

use gio::glib;
use gio::prelude::*;
use tuna_ibus::engines::EngineDesc;

use crate::input_source_policy::Engines;

/// Who the daemon's own calls and signals come from.
pub const DIRECT_SENDER: &str = "org.freedesktop.DBus";
/// ibusManager.js `_MAX_INPUT_SOURCE_ACTIVATION_TIME`, ms.
pub const ACTIVATION_TIMEOUT: i32 = 4000;

/// Held expected executable, matched to SO_PEERCRED on the actual bus socket.
/// PATH is user environment: this is provenance, not a same-user sandbox.
pub struct Peer {
    expected: File,
    pid: i32,
    start: u64,
}
pub fn process_start(pid: i32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}
fn same_file(a: &File, b: &File) -> bool {
    let (Ok(a), Ok(b)) = (a.metadata(), b.metadata()) else {
        return false;
    };
    a.dev() == b.dev() && a.ino() == b.ino()
}
fn expected_daemon() -> Option<File> {
    // GLib resolves the first executable on PATH with its normal permission
    // checks. Resolve symlinks, then hold the exact file; no basename fallback.
    File::open(std::fs::canonicalize(glib::find_program_in_path("ibus-daemon")?).ok()?).ok()
}
impl Peer {
    pub fn bind(conn: &gio::DBusConnection) -> Option<Self> {
        let socket = conn
            .stream()
            .downcast::<gio::SocketConnection>()
            .ok()?
            .socket();
        let credentials = socket.credentials().ok()?;
        // GCredentials of this process carry geteuid() (gcredentials.c).
        if credentials.unix_user().ok()? != gio::Credentials::new().unix_user().ok()? {
            return None;
        }
        let pid = credentials.unix_pid().ok()?;
        if pid <= 0 {
            return None;
        }
        let expected = expected_daemon()?;
        let start = process_start(pid)?;
        let peer = Self {
            expected,
            pid,
            start,
        };
        peer.live().then_some(peer)
    }
    pub fn live(&self) -> bool {
        process_start(self.pid) == Some(self.start)
            && File::open(format!("/proc/{}/exe", self.pid))
                .is_ok_and(|actual| same_file(&self.expected, &actual))
    }
}

/// The latest `SetGlobalEngine`: a newer one supersedes it.
#[derive(Default)]
pub struct Activations {
    wanted: Option<String>,
    pub sent: u64,
    settled: bool,
}
/// What to do about the reply to one `SetGlobalEngine`.
#[derive(Debug, PartialEq, Eq)]
pub enum Settled {
    Done,
    /// The engine did not start: use the pass-through one (`_setEngine`).
    FallBack,
    /// An older engine took effect after the wanted one: ask again.
    Again(String),
}
impl Activations {
    pub fn begin(&mut self, engine: &str) -> u64 {
        self.wanted = Some(engine.to_owned());
        self.sent += 1;
        self.settled = false;
        self.sent
    }
    /// Nobody will answer.
    pub fn give_up(&mut self) {
        self.settled = true;
    }
    /// Whether none is on its way.
    pub fn settled(&self) -> bool {
        self.sent == 0 || self.settled
    }
    pub fn reply(&mut self, id: u64, ok: bool) -> Settled {
        if id != self.sent {
            // IBus cancels the older call when both are for one input
            // context; the focus can move between them.
            return match &self.wanted {
                Some(wanted) if ok && self.settled => Settled::Again(wanted.clone()),
                _ => Settled::Done,
            };
        }
        self.settled = true;
        if ok || self.wanted.as_deref() == Some(crate::input_source_policy::XKB_ENGINE) {
            Settled::Done
        } else {
            Settled::FallBack
        }
    }
}

/// The description of each of `ids` among the engines `found`.
pub fn answers(ids: &[String], found: Vec<EngineDesc>) -> Engines {
    let mut answers: Engines = ids.iter().map(|id| (id.clone(), None)).collect();
    for engine in found {
        if let Some(answer) = answers.get_mut(&engine.name) {
            *answer = Some(engine);
        }
    }
    answers
}

pub fn trusted_sender(peer: Option<&Peer>, sender: Option<&str>) -> bool {
    sender == Some(DIRECT_SENDER) && peer.is_some_and(Peer::live)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IBUS: &str = "org.freedesktop.IBus";

    #[test]
    fn own_credentials_carry_the_effective_uid_peer_bind_compares() {
        // SAFETY: geteuid(2) has no preconditions.
        let euid = unsafe { libc::geteuid() };
        assert_eq!(gio::Credentials::new().unix_user().ok(), Some(euid));
    }

    #[test]
    fn held_executable_and_process_start_are_required_not_basename() {
        let pid = std::process::id() as i32;
        let expected = File::open(format!("/proc/{pid}/exe")).unwrap();
        let mut peer = Peer {
            expected,
            pid,
            start: process_start(pid).unwrap(),
        };
        assert!(peer.live());
        assert!(trusted_sender(Some(&peer), Some(DIRECT_SENDER)));
        assert!(!trusted_sender(Some(&peer), Some(":1.99")));
        assert!(!trusted_sender(Some(&peer), Some(IBUS)));
        assert!(!trusted_sender(Some(&peer), None));
        assert!(!trusted_sender(None, Some(DIRECT_SENDER)));
        peer.start += 1;
        assert!(!peer.live());
        peer.start -= 1;
        peer.expected = tempfile::tempfile().unwrap();
        assert!(!peer.live());
        assert!(!trusted_sender(Some(&peer), Some(DIRECT_SENDER)));
    }

    #[test]
    fn dead_peer_and_missing_process_never_admit_callbacks() {
        let expected = File::open("/proc/self/exe").unwrap();
        let peer = Peer {
            expected,
            pid: -1,
            start: 1,
        };
        assert!(!peer.live());
        assert!(!trusted_sender(Some(&peer), Some(DIRECT_SENDER)));
    }

    #[test]
    fn a_newer_engine_supersedes_an_older_reply_and_failure_falls_back() {
        let xkb = crate::input_source_policy::XKB_ENGINE;
        let mut a = Activations::default();
        let (first, second) = (a.begin("x"), a.begin("y"));
        // The older call was cancelled, or finished before the newer one.
        assert_eq!(a.reply(first, false), Settled::Done);
        assert_eq!(a.reply(second, true), Settled::Done);
        // The older one took effect last.
        assert_eq!(a.reply(first, true), Settled::Again("y".into()));
        let third = a.begin("x");
        assert_eq!(a.reply(third, false), Settled::FallBack);
        // Nothing to fall back to: no endless retry.
        let fallback = a.begin(xkb);
        assert_eq!(a.reply(fallback, false), Settled::Done);
    }
}
