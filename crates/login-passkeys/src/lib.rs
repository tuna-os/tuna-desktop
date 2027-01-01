//! Passkeys for logging in, added on this computer for its local users: the
//! keys `pam_u2f` checks on the PAM service [`SERVICE`]
//! (docs/login-passkeys.md).
//!
//! The greeter and the lock screen read the list only to decide whether to
//! offer "Passkey" ([`offered`]). PAM reads it again and alone decides who
//! signs in. `tuna-login-passkeys`, the one program that writes it, runs as
//! root through polkit.

use std::io::Read;
use std::path::{Path, PathBuf};

mod list;

pub use list::{Credential, Key, List, Refused, MAX_KEYS, MAX_NAME};

/// The PAM service. GDM runs any service whose name starts with `gdm-`.
pub const SERVICE: &str = "gdm-passkey";
/// The list, root's alone to write.
pub const LIST: &str = "/etc/security/tuna-passkeys";
/// Tests only: a list to read instead. The service counts as installed then.
/// The root helper ignores it.
pub const LIST_ENV: &str = "TUNA_PASSKEYS_LIST";
/// The relying party that the keys are made for (share/pam.d/gdm-passkey).
pub const ORIGIN: &str = "pam://tuna-desktop";
/// Where a PAM service file may be, in PAM's order.
const SERVICE_DIRS: [&str; 2] = ["/etc/pam.d", "/usr/lib/pam.d"];
/// More than any computer's list; a longer one is refused.
const MAX_LIST: u64 = 4 * 1024 * 1024;

/// Whether `user` can choose "Passkey": a key was added and the service that
/// checks it is installed.
pub fn offered(user: &str) -> bool {
    let (path, installed) = match std::env::var_os(LIST_ENV).filter(|path| !path.is_empty()) {
        Some(path) => (PathBuf::from(path), true),
        None => (
            PathBuf::from(LIST),
            SERVICE_DIRS
                .iter()
                .any(|dir| Path::new(dir).join(SERVICE).is_file()),
        ),
    };
    installed && read(&path).is_ok_and(|text| !List::parse(&text).keys(user).is_empty())
}

/// The list's text; one that is missing is empty.
pub fn read(path: &Path) -> std::io::Result<String> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(error),
    };
    let wrong = |what: &str| Err(std::io::Error::other(what.to_owned()));
    if !file.metadata()?.is_file() {
        return wrong("the list is not a file");
    }
    let mut text = String::new();
    file.take(MAX_LIST + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_LIST {
        return wrong("the list is too long");
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_list_is_empty_and_an_odd_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("list");
        assert_eq!(read(&path).unwrap(), "");
        assert!(read(dir.path()).is_err(), "a directory");
        std::fs::write(&path, "ada:a,b,es256,+presence+pin\n").unwrap();
        assert!(!read(&path).unwrap().is_empty());
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_len(MAX_LIST + 1).unwrap();
        assert!(read(&path).is_err(), "too long");
    }

    #[test]
    fn the_service_checks_this_list_for_this_origin() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let service = std::fs::read_to_string(root.join("share/pam.d").join(SERVICE)).unwrap();
        let rule = service
            .lines()
            .find(|line| line.contains("pam_u2f.so"))
            .expect("pam_u2f checks the key");
        let words: Vec<_> = rule.split_whitespace().collect();
        assert_eq!(words[..2], ["auth", "required"]);
        for option in [
            format!("authfile={LIST}"),
            format!("origin={ORIGIN}"),
            format!("appid={ORIGIN}"),
            "pinverification=1".into(),
            "userpresence=1".into(),
        ] {
            assert!(words.contains(&option.as_str()), "{option}");
        }
        for weaker in ["nouserok", "openasuser", "interactive", "sufficient"] {
            assert!(!rule.contains(weaker), "{weaker}");
        }
    }
}
