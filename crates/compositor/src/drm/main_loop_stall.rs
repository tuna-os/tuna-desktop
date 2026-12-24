//! Proof-only stall of the main loop (#1931, ADR 0015).
//!
//! With `TUNA_PROOF_STALL_FILE=<path>` a DRM session looks for that file on
//! its main loop. A file holding a decimal millisecond count is removed and
//! the main thread then sleeps that long, as a page-in or a blocking read
//! would hold it. Meanwhile the input thread must go on moving the KMS cursor
//! plane ([`super::cursor_thread`]), which `D-CURSOR-STALL` in
//! `scripts/tuna-drm-smoke` reads back from the kernel. Unset or empty,
//! nothing is registered.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use calloop::timer::{TimeoutAction, Timer};
use calloop::LoopHandle;

const ENV: &str = "TUNA_PROOF_STALL_FILE";
/// How often the main loop looks for a request.
const POLL: Duration = Duration::from_millis(50);
/// The longest stall one request can ask for.
const MAX_STALL_MS: u64 = 5000;

/// The request file, when the environment names one.
pub fn file_from_env() -> Option<PathBuf> {
    file_from(std::env::var_os(ENV))
}

fn file_from(value: Option<OsString>) -> Option<PathBuf> {
    value.filter(|path| !path.is_empty()).map(PathBuf::from)
}

/// The stall a request asks for, clamped to [`MAX_STALL_MS`]; `None` unless
/// it is one decimal number.
fn parse(request: &[u8]) -> Option<Duration> {
    let digits = std::str::from_utf8(request).ok()?.trim();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // Only overflow is left to fail.
    let ms = digits.parse().unwrap_or(u64::MAX);
    Some(Duration::from_millis(ms.min(MAX_STALL_MS)))
}

/// Take the request at `path`, if there is one. It counts only once `remove`
/// has removed it, so one request can never stall the loop twice. `Err` when
/// the file cannot be read or cannot be removed.
fn take(path: &Path, remove: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<Option<Duration>> {
    let request = match std::fs::read(path) {
        Ok(request) => request,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    remove(path)?;
    let stall = parse(&request);
    if stall.is_none() {
        eprintln!("tuna-compositor: proof: ignored an invalid main loop stall request");
    }
    Ok(stall)
}

/// Watch for requests at `path` on the loop's own timer. The caller counts
/// that timer: the idle wait cannot see one fall due.
pub fn register<D: 'static>(handle: &LoopHandle<'static, D>, path: PathBuf) -> Result<(), String> {
    handle
        .insert_source(Timer::from_duration(POLL), move |_, _, _| {
            match take(&path, |path| std::fs::remove_file(path)) {
                Ok(Some(stall)) => {
                    let ms = stall.as_millis();
                    eprintln!("tuna-compositor: proof: main loop stall begin {ms}");
                    std::thread::sleep(stall);
                    eprintln!("tuna-compositor: proof: main loop stall end");
                }
                Ok(None) => {}
                Err(error) => {
                    eprintln!("tuna-compositor: proof: main loop stall off: {error}");
                    return TimeoutAction::Drop;
                }
            }
            TimeoutAction::ToDuration(POLL)
        })
        .map(|_| ())
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn request(content: &[u8]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stall");
        std::fs::write(&path, content).unwrap();
        (dir, path)
    }

    #[test]
    fn main_loop_stall_needs_a_named_file() {
        assert_eq!(file_from(None), None);
        assert_eq!(file_from(Some("".into())), None);
        assert_eq!(file_from(Some("/a/b".into())), Some("/a/b".into()));
    }

    #[test]
    fn main_loop_stall_takes_a_decimal_millisecond_count() {
        assert_eq!(parse(b"3000"), Some(Duration::from_millis(3000)));
        assert_eq!(parse(b" 500\n"), Some(Duration::from_millis(500)));
    }

    #[test]
    fn main_loop_stall_is_clamped_to_five_seconds() {
        assert_eq!(parse(b"5000"), Some(Duration::from_millis(5000)));
        assert_eq!(parse(b"5001"), Some(Duration::from_millis(5000)));
        // More than a u64 holds is still a number.
        assert_eq!(
            parse(b"99999999999999999999999"),
            Some(Duration::from_millis(5000))
        );
    }

    #[test]
    fn main_loop_stall_rejects_anything_else() {
        for bad in [
            &b""[..],
            b" \n",
            b"-1",
            b"+1",
            b"1.5",
            b"0x10",
            b"10 20",
            b"soon",
            b"\xff",
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn main_loop_stall_removes_the_request_before_it_counts() {
        let (_dir, path) = request(b"40");
        let remove = |path: &Path| std::fs::remove_file(path);
        assert_eq!(
            take(&path, remove).unwrap(),
            Some(Duration::from_millis(40))
        );
        assert!(!path.exists());
        assert_eq!(take(&path, remove).unwrap(), None);
        // An invalid request goes too, and asks for nothing.
        std::fs::write(&path, "soon").unwrap();
        assert_eq!(take(&path, remove).unwrap(), None);
        assert!(!path.exists());
    }

    #[test]
    fn main_loop_stall_never_starts_from_a_request_it_cannot_remove() {
        let (_dir, path) = request(b"40");
        let refused = take(&path, |_| Err(io::ErrorKind::PermissionDenied.into()));
        assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn main_loop_stall_blocks_the_loop_that_registered_it() {
        let (_dir, path) = request(b"120");
        let mut event_loop = calloop::EventLoop::<()>::try_new().unwrap();
        register(&event_loop.handle(), path.clone()).unwrap();
        let started = Instant::now();
        while path.exists() {
            assert!(started.elapsed() < Duration::from_secs(10));
            event_loop
                .dispatch(Some(Duration::from_secs(1)), &mut ())
                .unwrap();
        }
        // The dispatch that took the request returned only after the stall.
        assert!(started.elapsed() >= Duration::from_millis(120));
    }
}
