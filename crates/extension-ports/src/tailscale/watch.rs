//! tailscaled's IPN bus (`GET /localapi/v0/watch-ipn-bus`): a stream of
//! JSON lines, one per change. Nothing in them is used: a relevant one
//! only says to poll again, so the port sleeps until the daemon has news.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;
use std::time::{Duration, Instant};

use serde::de::IgnoredAny;

use super::HOST;
use crate::http;

/// `NotifyNoPrivateKeys` (without it a user who is not the operator is
/// refused) and `NotifyRateLimit`.
pub const PATH: &str = "/localapi/v0/watch-ipn-bus?mask=272";
/// The first wait before reconnecting; it doubles up to [`RETRY_MAX`].
const RETRY_FIRST: Duration = Duration::from_secs(1);
pub const RETRY_MAX: Duration = Duration::from_secs(60);
/// A stream that lasted this long was working: retry it quickly again.
const STEADY: Duration = Duration::from_secs(10);
/// Longest line parsed; a longer one (a big netmap) counts as news.
const MAX_LINE: u64 = 16 * 1024 * 1024;
/// Fields that change nothing the port shows. `SuggestedExitNode` comes
/// with the netmap change behind it, and alone could answer our own poll.
const IGNORED: [&str; 8] = [
    "Version",
    "SessionID",
    "Engine",
    "ClientVersion",
    "Health",
    "BackendLogID",
    "OutgoingFiles",
    "SuggestedExitNode",
];

/// Whether a bus line may have changed what the port shows. Unknown
/// fields count, so a newer tailscaled's are not missed.
pub fn relevant(line: &[u8]) -> bool {
    serde_json::from_slice::<HashMap<String, IgnoredAny>>(line)
        .is_ok_and(|notify| notify.keys().any(|k| !IGNORED.contains(&k.as_str())))
}

/// Read lines until the stream ends, calling `changed` for each relevant
/// one; `false` once `changed` says nobody listens.
fn follow(stream: impl Read, changed: &impl Fn() -> bool) -> io::Result<bool> {
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    let mut long = false;
    loop {
        line.clear();
        if (&mut reader).take(MAX_LINE).read_until(b'\n', &mut line)? == 0 {
            return Ok(true);
        }
        let ended = line.ends_with(b"\n");
        if !ended && line.len() as u64 == MAX_LINE {
            long = true;
            continue;
        }
        if (std::mem::take(&mut long) || relevant(&line)) && !changed() {
            return Ok(false);
        }
    }
}

/// Watch the bus at `socket` on the calling thread, reconnecting with
/// backoff while the daemon is absent or the stream fails. `changed` is
/// also called when a stream opens and when it is lost, as the daemon's
/// state may have changed unseen. Returns once `changed` returns `false`.
pub fn watch(socket: &Path, changed: impl Fn() -> bool) {
    let request = http::Request {
        method: "GET",
        path: PATH,
        host: HOST,
        ..Default::default()
    };
    let mut delay = RETRY_FIRST;
    loop {
        if let Ok((200, body)) = http::unix_watch(socket, &request) {
            let opened = Instant::now();
            if !changed() {
                return;
            }
            // A failed read ends the stream as a closed one does.
            if let Ok(false) = follow(body, &changed) {
                return;
            }
            if !changed() {
                return;
            }
            if opened.elapsed() >= STEADY {
                delay = RETRY_FIRST;
            }
        }
        std::thread::sleep(delay);
        delay = (delay * 2).min(RETRY_MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn only_news_the_port_shows_is_relevant() {
        for line in [
            r#"{"Prefs":{}}"#,
            r#"{"State":6}"#,
            r#"{"NetMap":{"Peers":[]}}"#,
            r#"{"FilesWaiting":{}}"#,
            r#"{"Version":"1.104","SomethingNew":1}"#,
        ] {
            assert!(relevant(line.as_bytes()), "{line}");
        }
        for line in [
            r#"{"Version":"1.104","SessionID":"x"}"#,
            r#"{"Engine":{}}"#,
            r#"{"Health":{}}"#,
            "{}",
            "not JSON",
        ] {
            assert!(!relevant(line.as_bytes()), "{line}");
        }
    }

    #[test]
    fn each_relevant_line_is_reported_and_a_huge_one_once() {
        let mut stream = b"{\"Engine\":{}}\n{\"State\":6}\n".to_vec();
        stream.extend(vec![b'x'; MAX_LINE as usize + 10]);
        stream.extend(b"\n{\"Health\":{}}\n");
        let count = Cell::new(0);
        let changed = || {
            count.set(count.get() + 1);
            true
        };
        assert!(follow(&stream[..], &changed).unwrap());
        assert_eq!(count.get(), 2);
    }
}
