//! mutter 51's session keymap members (`meta-remote-desktop-session.c`):
//! the options, the untrusted keymap descriptor, and what is reported back.
//! The seat itself changes on the loop
//! ([`crate::windows::WindowManager::change_remote_keymap`]).

use super::*;
use smithay::input::keyboard::xkb;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::time::{Duration, Instant};

/// Largest keymap read from a caller. A full XKB keymap is about 100 KiB.
pub(crate) const MAX_KEYMAP_BYTES: usize = 1024 * 1024;
/// How long reading a descriptor, or the loop's answer, may take.
const DEADLINE: Duration = Duration::from_secs(2);
/// mutter's `META_REMOTE_DESKTOP_KEYMAP_FORMAT_XKB_V1` and `_V2`.
const FORMAT_XKB_V1: u32 = 1;
const FORMAT_XKB_V2: u32 = 2;
/// The only `keymap-type`: XKB.
const TYPE_XKB: u32 = 0;

/// What a session asks of the seat's keymap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeymapChange {
    /// A compiled and re-serialized XKB keymap with no includes left.
    Set {
        keymap: String,
        layout: u32,
        lock: bool,
    },
    /// The user's configured keymap.
    Reset,
    /// Another layout of the keymap this session set.
    Layout(u32),
}

/// Why the seat was left as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeymapError {
    /// Another session holds `lock-keymap`.
    LockedByOther,
    /// The current keymap is not the one this session set last.
    NotCurrent,
    /// The keymap has no layout with that index.
    LayoutRange,
    /// The keymap does not compile.
    BadKeymap,
    /// The screen is locked, or the session is revoked.
    Denied,
}

impl From<KeymapError> for fdo::Error {
    fn from(error: KeymapError) -> Self {
        match error {
            // mutter's texts.
            KeymapError::LockedByOther => Self::Failed("Keymap locked by other owner".into()),
            KeymapError::NotCurrent => Self::Failed("Invalid current keymap".into()),
            KeymapError::LayoutRange => Self::InvalidArgs("Invalid layout index".into()),
            KeymapError::BadKeymap => bad_keymap(),
            KeymapError::Denied => crate::capture_security::denied("remote grant is inactive"),
        }
    }
}

fn bad_keymap() -> fdo::Error {
    fdo::Error::Failed(
        "Unable to load configured keymap: Failed to create XKB keymap from file descriptor".into(),
    )
}

/// The seat's keymap as the loop last published it, for `CurrentKeymap`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CurrentKeymap {
    /// The active layout's name.
    pub name: String,
    /// The session that set the keymap; `None` for the user's.
    pub session: Option<u64>,
}

/// `SetKeymap`'s options: `None` resets (no `keymap-type`).
pub(crate) struct Request {
    pub fd: OwnedFd,
    pub layout: u32,
    pub lock: bool,
}

fn unsigned(options: &HashMap<String, OwnedVariant>, name: &str) -> fdo::Result<Option<u32>> {
    options
        .get(name)
        .map(u32::try_from)
        .transpose()
        .map_err(|_| fdo::Error::InvalidArgs(format!("{name} must be unsigned")))
}

pub(crate) fn request(options: &HashMap<String, OwnedVariant>) -> fdo::Result<Option<Request>> {
    let Some(kind) = unsigned(options, "keymap-type")? else {
        return Ok(None);
    };
    if kind != TYPE_XKB {
        return Err(fdo::Error::InvalidArgs("Invalid keymap type".into()));
    }
    match unsigned(options, "xkb-keymap-format")? {
        Some(FORMAT_XKB_V1) => {}
        Some(FORMAT_XKB_V2) => {
            return Err(fdo::Error::NotSupported(
                "Non-supported keymap format".into(),
            ));
        }
        _ => return Err(fdo::Error::InvalidArgs("Invalid keymap format".into())),
    }
    let fd = match options.get("xkb-keymap").map(|value| &**value) {
        Some(Variant::Fd(fd)) => std::os::fd::AsFd::as_fd(fd)
            .try_clone_to_owned()
            .map_err(|e| fdo::Error::Failed(e.to_string()))?,
        _ => return Err(fdo::Error::Failed("No keymap handle".into())),
    };
    let layout = unsigned(options, "xkb-keymap-layout-index")?.unwrap_or(0);
    let lock = options
        .get("lock-keymap")
        .map(bool::try_from)
        .transpose()
        .map_err(|_| fdo::Error::InvalidArgs("lock-keymap must be a boolean".into()))?
        .unwrap_or(false);
    Ok(Some(Request { fd, layout, lock }))
}

/// Read and compile the caller's keymap. The descriptor is untrusted and
/// even a regular file may stall (FUSE), so this runs on a thread of its
/// own ([`off_executor`]).
pub(crate) fn load(fd: OwnedFd, layout: u32) -> fdo::Result<String> {
    let file = std::fs::File::from(fd);
    let regular = file.metadata().is_ok_and(|metadata| metadata.is_file());
    if !regular {
        return Err(fdo::Error::InvalidArgs(
            "keymap must be a regular file or memfd".into(),
        ));
    }
    // Positioned reads: the caller's file offset does not matter.
    let mut bytes = vec![0; MAX_KEYMAP_BYTES + 1];
    let mut length = 0;
    while length < bytes.len() {
        match file.read_at(&mut bytes[length..], length as u64) {
            Ok(0) => break,
            Ok(read) => length += read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(fdo::Error::Failed(e.to_string())),
        }
    }
    if length > MAX_KEYMAP_BYTES {
        return Err(fdo::Error::LimitsExceeded("keymap is too large".into()));
    }
    bytes.truncate(length);
    if let Some(end) = bytes.iter().position(|&byte| byte == 0) {
        bytes.truncate(end);
    }
    let text = String::from_utf8(bytes).map_err(|_| bad_keymap())?;
    // No include paths: a keymap is taken whole.
    let context = xkb::Context::new(xkb::CONTEXT_NO_DEFAULT_INCLUDES);
    let keymap = xkb::Keymap::new_from_string(
        &context,
        text,
        xkb::KEYMAP_FORMAT_TEXT_V1,
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    )
    .ok_or_else(bad_keymap)?;
    // Zero layouts would leave nothing to cycle through.
    if keymap.num_layouts() == 0 {
        return Err(bad_keymap());
    }
    if layout >= keymap.num_layouts() {
        return Err(KeymapError::LayoutRange.into());
    }
    Ok(keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1))
}

/// Wait for `answer` without holding the bus executor's thread.
pub(crate) async fn off_executor<T>(answer: std::sync::mpsc::Receiver<T>) -> fdo::Result<T> {
    let deadline = Instant::now() + DEADLINE;
    loop {
        match answer.try_recv() {
            Ok(value) => return Ok(value),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                return Err(fdo::Error::Failed("keyboard unavailable".into()));
            }
            Err(std::sync::mpsc::TryRecvError::Empty) if Instant::now() >= deadline => {
                return Err(fdo::Error::Failed("keymap request timed out".into()));
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                async_io::Timer::after(Duration::from_millis(2)).await;
            }
        }
    }
}
