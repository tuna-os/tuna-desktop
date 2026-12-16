//! The link between the shell and the extension broker process
//! (`tuna-extension-broker`, #1902).
//!
//! The broker owns the extension processes, their sessions and the
//! restart budget, so a shell restart (a crash, or ADR 0003's recovery)
//! never touches an extension. The shell is a client: it connects to
//! the broker's socket, sends the user's settings and presses, and draws
//! what the broker reports. On every connect the broker first sends a
//! full snapshot of what is running ([`Update::Reset`] up to
//! [`Update::Synced`]) and then deltas, as the control socket does
//! (ADR 0002).
//!
//! Frames are the extension protocol's: a 4-byte big-endian length and
//! UTF-8 JSON ([`crate::protocol`]). The socket sits in the user's
//! runtime directory (mode 0700) and is itself mode 0600, so only the
//! user's own processes connect (ADR 0010). Extensions never see it:
//! they get a socket pair on standard input and nothing else.

use std::collections::BTreeMap;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::broker::Contribution;
use crate::tray::SupersedeRule;

/// File name of the broker socket in `$XDG_RUNTIME_DIR`.
pub const SOCKET_NAME: &str = "tuna-extension-broker.sock";
/// Overrides the socket path (tests and proofs).
pub const SOCKET_ENV: &str = "TUNA_EXTENSION_BROKER_SOCKET";
/// The broker's executable name.
pub const BROKER_BIN: &str = "tuna-extension-broker";

/// The broker socket's path: [`SOCKET_ENV`], else in the runtime dir.
pub fn socket_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(SOCKET_ENV).filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR").filter(|p| !p.is_empty())?;
    Some(PathBuf::from(dir).join(SOCKET_NAME))
}

/// Shell to broker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Command {
    /// The user's settings (`org.tuna.shell.extensions`). Sent on every
    /// connect and every change; the same settings change nothing, so a
    /// reconnecting shell restarts no extension.
    Configure {
        enabled: Vec<String>,
        disable_user_extensions: bool,
        /// Extension id to the capability names taken back.
        revoked: BTreeMap<String, Vec<String>>,
    },
    /// Rescan the manifests.
    Reload,
    /// "Restart" in the Extensions window: a fresh restart budget.
    Restart { id: String },
    /// A button, indicator or toggle was pressed.
    Press {
        id: String,
        key: String,
        active: bool,
    },
    /// A menu row was chosen.
    MenuItem {
        id: String,
        key: String,
        item: String,
    },
}

/// Broker to shell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Update {
    /// A snapshot starts: forget everything drawn.
    Reset,
    /// Draw or update one contribution.
    Upsert {
        id: String,
        key: String,
        contribution: Contribution,
    },
    Removed {
        id: String,
        key: String,
    },
    /// The extension's connection ended: remove everything it drew.
    Gone {
        id: String,
    },
    /// A notification from an extension (`name` is its manifest name).
    Notify {
        name: String,
        title: String,
        body: String,
        icon: String,
    },
    /// A notice from the broker itself (a crash that turned an
    /// extension off).
    Notice {
        title: String,
        body: String,
    },
    /// The tray items to hide now.
    TrayRules {
        rules: Vec<SupersedeRule>,
    },
    /// What the Extensions window lists (JSON, as `List` returns it).
    State {
        json: String,
    },
    /// The snapshot is complete.
    Synced,
}

/// Bind the broker socket. `Ok(None)` when a live broker already owns
/// it; a stale file from a dead broker is replaced.
pub fn bind(path: &std::path::Path) -> io::Result<Option<UnixListener>> {
    match UnixListener::bind(path) {
        Ok(listener) => {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            return Ok(Some(listener));
        }
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => {}
        Err(e) => return Err(e),
    }
    if UnixStream::connect(path).is_ok() {
        return Ok(None);
    }
    std::fs::remove_file(path)?;
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(Some(listener))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip() {
        let cmd = Command::Press {
            id: "a.b".into(),
            key: "k".into(),
            active: true,
        };
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(serde_json::from_str::<Command>(&json).unwrap(), cmd);
        let up = Update::Upsert {
            id: "a.b".into(),
            key: "k".into(),
            contribution: Contribution::Indicator {
                icon: "x-symbolic".into(),
                label: "l".into(),
                tooltip: String::new(),
                area: Default::default(),
            },
        };
        let json = serde_json::to_string(&up).unwrap();
        assert_eq!(serde_json::from_str::<Update>(&json).unwrap(), up);
    }

    #[test]
    fn a_stale_socket_file_is_replaced_and_a_live_one_is_respected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.sock");
        let first = bind(&path).unwrap().expect("first bind");
        assert!(bind(&path).unwrap().is_none(), "a live broker owns it");
        drop(first);
        assert!(bind(&path).unwrap().is_some(), "stale file replaced");
    }
}
