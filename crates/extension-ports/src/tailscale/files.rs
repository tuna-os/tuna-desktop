//! Tailnet files: Taildrive in Nautilus (#1907; docs/extension-ports.md,
//! "Tailscale").
//!
//! - **Taildrive.** tailscaled serves every folder shared on the tailnet
//!   over WebDAV at `http://100.100.100.100:8080/<tailnet>/<machine>/<share>`,
//!   which Nautilus opens through gvfs as `dav://`. While Tailscale runs
//!   and the node may read shares (`drive:access`), the extension keeps a
//!   "Tailnet" line in Nautilus's bookmarks ([`Bookmarks`]) and removes
//!   it again when Tailscale stops, the daemon goes, or the extension is
//!   turned off. With `drive:share`, a menu row shares the user's Public
//!   folder (GNOME's File Sharing folder) as the share `public`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::LocalApi;

/// Taildrive's WebDAV server, on Tailscale's service address.
pub const DRIVE_ROOT: &str = "dav://100.100.100.100:8080/";
/// The bookmark's label in Nautilus's sidebar.
pub const BOOKMARK_LABEL: &str = "Tailnet";
/// The Public folder's share name.
pub const PUBLIC_SHARE: &str = "public";
pub const CAP_DRIVE_ACCESS: &str = "drive:access";
pub const CAP_DRIVE_SHARE: &str = "drive:share";

/// Whether the node's `Self.CapMap` grants `cap`.
pub fn has_cap(status: &Value, cap: &str) -> bool {
    status
        .get("Self")
        .and_then(|s| s.get("CapMap"))
        .and_then(Value::as_object)
        .is_some_and(|m| m.contains_key(cap))
}

/// Percent-encode one URI path segment (RFC 3986 `pchar`).
pub fn encode_segment(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' => out.push(b as char),
            b'-' | b'.' | b'_' | b'~' | b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+'
            | b',' | b';' | b'=' | b':' | b'@' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The tailnet's Taildrive folder: `<root><tailnet>/`, or the root when
/// the daemon does not name its tailnet.
pub fn drive_uri(status: &Value) -> String {
    let name = status
        .get("CurrentTailnet")
        .and_then(|t| t.get("Name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if name.is_empty() || name == "." || name == ".." {
        DRIVE_ROOT.to_owned()
    } else {
        format!("{DRIVE_ROOT}{}/", encode_segment(name))
    }
}

/// Nautilus's bookmarks file (GTK's `gtk-3.0/bookmarks`, which Nautilus
/// 4x still reads): one `URI[ label]` per line. Only lines this extension
/// writes are ever touched: a Taildrive URI labelled [`BOOKMARK_LABEL`].
#[derive(Debug, Clone)]
pub struct Bookmarks {
    pub path: PathBuf,
}

impl Bookmarks {
    pub fn from_env() -> Self {
        Self {
            path: glib::user_config_dir().join("gtk-3.0").join("bookmarks"),
        }
    }

    fn ours(line: &str) -> bool {
        line.strip_suffix(BOOKMARK_LABEL)
            .and_then(|uri| uri.strip_suffix(' '))
            .is_some_and(|uri| uri.starts_with(DRIVE_ROOT) && !uri.contains(' '))
    }

    /// Make the file hold our line for `uri` (`Some`) or none (`None`),
    /// keeping every other line as it was. Writes only on a change, and
    /// atomically (a temporary file renamed over the old one).
    pub fn set(&self, uri: Option<&str>) -> io::Result<()> {
        let old = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        };
        let mut lines: Vec<&str> = old.lines().filter(|l| !Self::ours(l)).collect();
        let ours = uri.map(|u| format!("{u} {BOOKMARK_LABEL}"));
        if let Some(line) = &ours {
            lines.push(line);
        }
        let mut new = lines.join("\n");
        if !new.is_empty() {
            new.push('\n');
        }
        if new == old || (new.is_empty() && !self.path.exists()) {
            return Ok(());
        }
        let dir = self.path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(dir)?;
        let tmp = dir.join(".bookmarks.tuna-tailscale");
        fs::write(&tmp, new)?;
        fs::rename(&tmp, &self.path)
    }
}

/// The share named [`PUBLIC_SHARE`]: `Some(path)` when there is one.
pub fn public_share(shares: &Value) -> Option<String> {
    shares.as_array()?.iter().find_map(|s| {
        (s.get("name").and_then(Value::as_str) == Some(PUBLIC_SHARE)).then(|| {
            s.get("path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        })
    })
}

/// What the Public folder's row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublicRow {
    /// No `drive:share`, or no Public folder: no row.
    Hidden,
    /// The folder is shared (`true`) or not.
    Shared(bool),
    /// The share `public` exists and points elsewhere: the user's own,
    /// left alone (the row is shown greyed).
    Taken,
}

pub fn public_row(can_share: bool, public: Option<&Path>, shares: &Value) -> PublicRow {
    let Some(dir) = public.filter(|_| can_share) else {
        return PublicRow::Hidden;
    };
    match public_share(shares) {
        None => PublicRow::Shared(false),
        Some(p) if Path::new(&p) == dir => PublicRow::Shared(true),
        Some(_) => PublicRow::Taken,
    }
}

impl LocalApi {
    /// `GET /localapi/v0/drive/shares` (`null` when none).
    pub fn shares(&self) -> Value {
        self.get("/localapi/v0/drive/shares").unwrap_or(Value::Null)
    }

    /// Share `dir` as [`PUBLIC_SHARE`] (`PUT`), or stop sharing it
    /// (`DELETE`, whose body is the bare name).
    pub fn set_public_share(&self, dir: Option<&Path>) -> Result<(), String> {
        let (method, body) = match dir {
            Some(dir) => (
                "PUT",
                json!({"name": PUBLIC_SHARE, "path": dir.to_string_lossy()})
                    .to_string()
                    .into_bytes(),
            ),
            None => ("DELETE", PUBLIC_SHARE.as_bytes().to_vec()),
        };
        match self.call_raw(method, "/localapi/v0/drive/shares", Some(body)) {
            Ok(r) if r.ok() => Ok(()),
            Ok(r) => Err(format!(
                "Tailscale could not change the share (HTTP {}): {}",
                r.status,
                String::from_utf8_lossy(&r.body).trim()
            )),
            Err(e) => Err(format!("Tailscale is unavailable: {e}")),
        }
    }
}

/// Open `uri` in the file manager (`org.freedesktop.FileManager1`
/// `ShowFolders`): the extension has no display, so it asks over the
/// session bus, which starts Nautilus with the session's environment.
pub fn show_folder(uri: &str) -> Result<(), String> {
    file_manager("ShowFolders", &[uri.to_owned()])
}

/// Show these files selected in their folder (`ShowItems`), as a
/// browser's "Show in Folder" does.
pub fn show_items(paths: &[PathBuf]) -> Result<(), String> {
    use gio::prelude::*;
    let uris: Vec<String> = paths
        .iter()
        .map(|p| gio::File::for_path(p).uri().to_string())
        .collect();
    file_manager("ShowItems", &uris)
}

fn file_manager(method: &str, uris: &[String]) -> Result<(), String> {
    use gio::prelude::*;
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .map_err(|e| e.to_string())?;
    bus.call_sync(
        Some("org.freedesktop.FileManager1"),
        "/org/freedesktop/FileManager1",
        "org.freedesktop.FileManager1",
        method,
        Some(&(uris.to_vec(), String::new()).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        10_000,
        gio::Cancellable::NONE,
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// The user's Public folder, when there is one.
pub fn public_dir() -> Option<PathBuf> {
    glib::user_special_dir(glib::UserDirectory::PublicShare).filter(|p| p.is_dir())
}

#[cfg(test)]
mod tests;
