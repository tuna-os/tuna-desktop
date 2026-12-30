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

/// `NotifyNoPrivateKeys` (1<<4: without it a user who is not the operator
/// is refused before 1.104) and `NotifyPeerChanges` (1<<12: without it
/// newer daemons say nothing about peers). `NotifyRateLimit` (1<<8) is
/// refused with 400 since 1.104.
pub const PATH: &str = "/localapi/v0/watch-ipn-bus?mask=4112";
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
/// Peer deltas: endpoints and last-seen times change all the time on a
/// busy tailnet.
const PEERS: [&str; 4] = [
    "PeersChanged",
    "PeersRemoved",
    "PeerChangedPatch",
    "UserProfiles",
];

/// How soon a change is worth reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum News {
    /// The daemon's own state: at once.
    Now,
    /// Only peers: these can wait a little.
    Peers,
}

/// What a bus line may have changed of what the port shows. Unknown
/// fields count, so a newer tailscaled's are not missed; `null` ones do
/// not, as tailscaled writes most unset fields that way.
pub fn news(line: &[u8]) -> Option<News> {
    let notify = serde_json::from_slice::<HashMap<String, Option<IgnoredAny>>>(line).ok()?;
    let mut found = None;
    for (key, value) in &notify {
        if value.is_none() || IGNORED.contains(&key.as_str()) {
            continue;
        }
        if !PEERS.contains(&key.as_str()) {
            return Some(News::Now);
        }
        found = Some(News::Peers);
    }
    found
}

/// Read lines until the stream ends, calling `changed` for each one with
/// news; `false` once `changed` says nobody listens.
fn follow(stream: impl Read, changed: &impl Fn(News) -> bool) -> io::Result<bool> {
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
        let found = if std::mem::take(&mut long) {
            Some(News::Now)
        } else {
            news(&line)
        };
        if found.is_some_and(|found| !changed(found)) {
            return Ok(false);
        }
    }
}

/// Watch the bus at `socket` on the calling thread, reconnecting with
/// backoff while the daemon is absent or the stream fails. `changed` is
/// also called when a stream opens and when it is lost, as the daemon's
/// state may have changed unseen. Returns once `changed` returns `false`.
pub fn watch(socket: &Path, changed: impl Fn(News) -> bool) {
    let request = http::Request {
        method: "GET",
        path: PATH,
        host: HOST,
        ..Default::default()
    };
    let mut delay = RETRY_FIRST;
    let mut refused = false;
    loop {
        let answer = http::unix_watch(socket, &request);
        if let Ok((status, _)) = &answer {
            // Once: a subscription the daemon refuses is never retried
            // into working, and only the safety poll is left.
            if *status != 200 && !std::mem::replace(&mut refused, true) {
                eprintln!("tuna-ext-tailscale: tailscaled answered {status} to {PATH}");
            }
        }
        if let Ok((200, body)) = answer {
            let opened = Instant::now();
            if !changed(News::Now) {
                return;
            }
            // A failed read ends the stream as a closed one does.
            if let Ok(false) = follow(body, &changed) {
                return;
            }
            if !changed(News::Now) {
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
        for (line, found) in [
            (r#"{"Prefs":{}}"#, Some(News::Now)),
            (r#"{"State":6}"#, Some(News::Now)),
            (r#"{"NetMap":{"Peers":[]}}"#, Some(News::Now)),
            (r#"{"FilesWaiting":{}}"#, Some(News::Now)),
            (r#"{"Version":"1.104","SomethingNew":1}"#, Some(News::Now)),
            (r#"{"PeersChanged":[{}],"State":null}"#, Some(News::Peers)),
            (r#"{"PeersRemoved":[1],"Prefs":null}"#, Some(News::Peers)),
            (r#"{"PeersChanged":[{}],"Prefs":{}}"#, Some(News::Now)),
            (r#"{"Version":"1.104","SessionID":"x"}"#, None),
            (r#"{"State":null,"Prefs":null,"Health":{}}"#, None),
            (r#"{"Engine":{}}"#, None),
            ("{}", None),
            ("not JSON", None),
        ] {
            assert_eq!(news(line.as_bytes()), found, "{line}");
        }
    }

    #[test]
    fn each_relevant_line_is_reported_and_a_huge_one_once() {
        let mut stream = b"{\"Engine\":{}}\n{\"State\":6}\n".to_vec();
        stream.extend(vec![b'x'; MAX_LINE as usize + 10]);
        stream.extend(b"\n{\"Health\":{}}\n");
        let count = Cell::new(0);
        let changed = |_| {
            count.set(count.get() + 1);
            true
        };
        assert!(follow(&stream[..], &changed).unwrap());
        assert_eq!(count.get(), 2);
    }
}
