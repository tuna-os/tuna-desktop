//! Taildrop: files sent to this machine wait in tailscaled's inbox until
//! someone fetches them (`tailscale file get`). This saves each one to
//! the user's Downloads folder, as Tailscale's macOS, Windows and mobile
//! apps do (docs/extension-ports.md, "Tailscale").
//!
//! Per file: `GET /localapi/v0/files/<name>` streams to a hidden
//! `.part` file, which is linked to a free name (`name (1).ext`) without
//! overwriting anything, and only then `DELETE`d from the inbox. A file
//! that fails midway leaves nothing behind and stays in the inbox for the
//! next check. tailscaled itself accepts Taildrop only from the user's own
//! devices.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::http;

const FILES: &str = "/localapi/v0/files/";
const HOST: &str = "local-tailscaled.sock";
/// Longest file name Linux filesystems take.
const MAX_NAME: usize = 255;
/// Room for ` (999999)` and `.part`.
const NAME_BUDGET: usize = MAX_NAME - 16;

/// A name tailscaled lists that is safe to join onto Downloads: one
/// plain path component. Everything else is refused, never rewritten.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= NAME_BUDGET
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
}

/// `name` percent-encoded for a URL path segment.
fn encode(name: &str) -> String {
    let mut out = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `name`'s `n`th alternative: `name (n).ext`, `name (n)` without one.
pub fn numbered(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_owned();
    }
    match name.rfind('.') {
        Some(dot) if dot > 0 => format!("{} ({n}){}", &name[..dot], &name[dot..]),
        _ => format!("{name} ({n})"),
    }
}

/// Move `part` to a free name in `dir` without replacing anything: a
/// hard link fails when the target exists, so two files with one name
/// never clobber each other. Returns the name used.
pub fn place(dir: &Path, part: &Path, name: &str) -> io::Result<String> {
    for n in 0..10_000 {
        let candidate = numbered(name, n);
        match fs::hard_link(part, dir.join(&candidate)) {
            Ok(()) => {
                fs::remove_file(part)?;
                return Ok(candidate);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "no free name"))
}

/// Copy `body` to a fresh file at `part`. On any error the file is gone.
pub fn stream_to(body: &mut impl Read, part: &Path) -> io::Result<u64> {
    // A leftover from an earlier crash; remove_file does not follow links.
    let _ = fs::remove_file(part);
    let mut file = OpenOptions::new().write(true).create_new(true).open(part)?;
    let result = copy(body, &mut file).and_then(|n| file.sync_all().map(|()| n));
    if result.is_err() {
        drop(file);
        let _ = fs::remove_file(part);
    }
    result
}

fn copy(from: &mut impl Read, to: &mut File) -> io::Result<u64> {
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0;
    loop {
        let n = from.read(&mut buf)?;
        if n == 0 {
            return Ok(total);
        }
        to.write_all(&buf[..n])?;
        total += n as u64;
    }
}

fn request<'a>(method: &'a str, path: &'a str) -> http::Request<'a> {
    http::Request {
        method,
        path,
        host: HOST,
        ..Default::default()
    }
}

/// The names waiting in the inbox.
pub fn waiting(socket: &Path) -> io::Result<Vec<String>> {
    let r = http::unix(socket, &request("GET", FILES))?;
    if !r.ok() {
        return Err(io::Error::other(format!("HTTP {}", r.status)));
    }
    let list = r
        .json()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "not JSON"))?;
    Ok(list
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|f| f.get("Name").and_then(|n| n.as_str()))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default())
}

/// Fetch one waiting file into `dir`, then delete it from the inbox.
/// Returns the name it was saved as.
pub fn receive(socket: &Path, dir: &Path, name: &str) -> io::Result<String> {
    if !valid_name(name) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "unsafe name"));
    }
    let path = format!("{FILES}{}", encode(name));
    let (status, mut body) = http::unix_stream(socket, &request("GET", &path))?;
    if !(200..300).contains(&status) {
        return Err(io::Error::other(format!("HTTP {status}")));
    }
    let part = dir.join(format!(".{name}.part"));
    stream_to(&mut body, &part)?;
    let saved = place(dir, &part, name).inspect_err(|_| {
        let _ = fs::remove_file(&part);
    })?;
    // Saved: now the inbox may drop it. If this fails the next check saves
    // a second copy under a new name, which is better than losing one.
    let gone = http::unix(socket, &request("DELETE", &path))?;
    if !gone.ok() {
        return Err(io::Error::other(format!("delete: HTTP {}", gone.status)));
    }
    Ok(saved)
}

/// Save everything waiting; the names saved. Refused names and failed
/// transfers stay in the inbox.
pub fn receive_all(socket: &Path, dir: &Path) -> io::Result<Vec<String>> {
    let names = waiting(socket)?;
    if names.is_empty() {
        return Ok(Vec::new());
    }
    fs::create_dir_all(dir)?;
    Ok(names
        .iter()
        .filter_map(|name| receive(socket, dir, name).ok())
        .collect())
}

/// Where files go: `$TUNA_TAILSCALE_DOWNLOADS` (tests), else the user's
/// XDG download directory, else `~/Downloads`.
pub fn downloads_dir() -> Option<PathBuf> {
    std::env::var_os("TUNA_TAILSCALE_DOWNLOADS")
        .map(PathBuf::from)
        .or_else(|| glib::user_special_dir(glib::UserDirectory::Downloads))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Downloads")))
}

/// What wakes the inbox thread before its next safety check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    /// The daemon has news.
    Check,
    Stop,
}

/// How long a burst of news is gathered before the inbox is read.
const SETTLE: std::time::Duration = std::time::Duration::from_secs(1);

/// Check the inbox on each [`Wake::Check`], and every `every` without one,
/// until [`Wake::Stop`] or every sender is dropped,
/// saving what waits and calling `saved` with each non-empty batch: the
/// names saved and the folder they are in ([`notice`] words it). It runs
/// apart from the extension's loop, so a long transfer never delays the
/// shell's heartbeat.
pub fn watch(
    socket: PathBuf,
    every: std::time::Duration,
    wake: std::sync::mpsc::Receiver<Wake>,
    saved: impl Fn(&[String], &Path) + Send + 'static,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        use std::sync::mpsc::RecvTimeoutError;
        loop {
            match wake.recv_timeout(every) {
                Ok(Wake::Check) => {
                    std::thread::sleep(SETTLE);
                    if wake.try_iter().any(|w| w == Wake::Stop) {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Ok(Wake::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            }
            if !socket.exists() {
                continue;
            }
            let Some(dir) = downloads_dir() else { continue };
            let names = receive_all(&socket, &dir).unwrap_or_default();
            if !names.is_empty() {
                saved(&names, &dir);
            }
        }
    })
}

/// The notice for a batch: title and body.
pub fn notice(saved: &[String]) -> Option<(String, String)> {
    match saved {
        [] => None,
        [one] => Some((format!("Received {one}"), "Saved to Downloads".into())),
        many => Some((
            format!("Received {} files", many.len()),
            "Saved to Downloads".into(),
        )),
    }
}

#[cfg(test)]
mod tests;
