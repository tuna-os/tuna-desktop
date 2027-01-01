//! `tuna-login-passkeys`: the one program that writes the list of passkeys for
//! logging in (docs/login-passkeys.md). Tuna Settings runs it through polkit,
//! which asks for the user's own password first.
//!
//! ```text
//! list            the caller's keys: a handle, a day and a name on each line
//! add NAME        as root through pkexec; the key from `pamu2fcfg -n -N` on stdin
//! remove HANDLE   as root through pkexec
//! forget USER     as root, when USER is deleted
//! ```
//!
//! `add` and `remove` act on the account of the one who called `pkexec`, never
//! on one that is named. The PIN and the security key stay with the caller:
//! what comes here is the public half.

use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::process::ExitCode;

use tuna_login_passkeys::{read, Credential, List, LIST};

/// Linux's first ordinary user, as share/pam.d/gdm-passkey has it.
const FIRST_UID: u32 = 1000;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tuna-login-passkeys: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[&str]) -> Result<(), String> {
    match args {
        ["list"] => {
            let uid = own_uid()?;
            let list = List::parse(&read(Path::new(LIST)).map_err(|e| e.to_string())?);
            let mut out = std::io::stdout().lock();
            for key in list.keys(&local_user(uid)?) {
                writeln!(out, "{}\t{}\t{}", key.handle(), key.added, key.name)
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        }
        ["add", name] => {
            let user = caller()?;
            let mut text = String::new();
            std::io::stdin()
                .lock()
                .take(64 * 1024)
                .read_to_string(&mut text)
                .map_err(|e| e.to_string())?;
            let key = Credential::parse(&text).map_err(|e| e.to_string())?;
            change(|list| {
                list.add(&user, name, &today(), &key)
                    .map_err(|e| e.to_string())
            })
        }
        ["remove", handle] => {
            let user = caller()?;
            change(|list| list.remove(&user, handle).map_err(|e| e.to_string()))
        }
        ["forget", user] => {
            // Not through pkexec, whose callers have only their own account.
            if std::env::var_os("PKEXEC_UID").is_some() {
                return Err("only root forgets another user's passkeys".into());
            }
            change(|list| {
                list.forget(user);
                Ok(())
            })
        }
        _ => Err("usage: list | add NAME | remove HANDLE | forget USER".into()),
    }
}

/// The process's real user.
fn own_uid() -> Result<u32, String> {
    std::fs::metadata("/proc/self")
        .map(|own| own.uid())
        .map_err(|e| e.to_string())
}

/// The local account of whoever called pkexec.
fn caller() -> Result<String, String> {
    let uid = std::env::var("PKEXEC_UID")
        .ok()
        .and_then(|uid| uid.parse().ok())
        .ok_or("this needs pkexec")?;
    local_user(uid)
}

/// As pam_localuser and pam_succeed_if have it: in /etc/passwd, and no system
/// account.
fn local_user(uid: u32) -> Result<String, String> {
    let passwd = std::fs::read_to_string("/etc/passwd").map_err(|e| e.to_string())?;
    find_user(&passwd, uid).ok_or_else(|| "only a local user can have a passkey".into())
}

fn find_user(passwd: &str, uid: u32) -> Option<String> {
    if uid < FIRST_UID {
        return None;
    }
    passwd.lines().find_map(|line| {
        let mut fields = line.split(':');
        let (name, id) = (fields.next()?, fields.nth(1)?);
        (id.parse() == Ok(uid)).then(|| name.to_owned())
    })
}

/// Changes the list, one at a time, so that a reader has the old or the new
/// one whole.
fn change(edit: impl FnOnce(&mut List) -> Result<(), String>) -> Result<(), String> {
    change_at(Path::new(LIST), edit)
}

fn change_at(
    path: &Path,
    edit: impl FnOnce(&mut List) -> Result<(), String>,
) -> Result<(), String> {
    let text = |error: std::io::Error| format!("{}: {error}", path.display());
    let dir = path.parent().ok_or("the list has no directory")?;
    // Only root can write in this directory, so its names are not a trap.
    let lock = std::fs::File::open(dir).map_err(text)?;
    lock.lock().map_err(text)?;
    let before = read(path).map_err(text)?;
    let mut list = List::parse(&before);
    edit(&mut list)?;
    let after = list.to_string();
    if after == before {
        return Ok(());
    }
    let new = path.with_extension("new");
    let _ = std::fs::remove_file(&new);
    let mut file = std::fs::File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new)
        .map_err(text)?;
    file.write_all(after.as_bytes()).map_err(text)?;
    // The login screen's own user and the lock screen read it. It has no
    // secret.
    file.set_permissions(std::fs::Permissions::from_mode(0o644))
        .map_err(text)?;
    file.sync_all().map_err(text)?;
    std::fs::rename(&new, path).map_err(text)?;
    lock.sync_all().map_err(text)?;
    Ok(())
}

/// Today's date in UTC, `2027-01-01`.
fn today() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    date(now / 86_400)
}

/// Days since 1970 as a date (Howard Hinnant's `civil_from_days`).
fn date(days: u64) -> String {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_right_around_leap_days() {
        for (days, day) in [
            (0, "1970-01-01"),
            (11_016, "2000-02-29"),
            (11_017, "2000-03-01"),
            (20_819, "2027-01-01"),
            (20_818, "2026-12-31"),
        ] {
            assert_eq!(date(days), day);
        }
    }

    #[test]
    fn only_an_ordinary_local_account_is_found() {
        let passwd = "root:x:0:0::/root:/bin/sh\ngdm:x:120:120::/:/x\nada:x:1000:1000:Ada:/home/ada:/bin/sh\n";
        assert_eq!(find_user(passwd, 1000).as_deref(), Some("ada"));
        for uid in [0, 120, 1001] {
            assert_eq!(find_user(passwd, uid), None, "{uid}");
        }
    }

    #[test]
    fn a_change_replaces_the_list_whole_and_a_refusal_leaves_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("list");
        let key = Credential::parse("aGFuZGxl,a2V5,es256,+presence+pin").unwrap();
        let add = |list: &mut List| {
            list.add("ada", "Key", "2027-01-01", &key)
                .map_err(|e| e.to_string())
        };
        // What an interrupted change left behind is no obstacle.
        std::fs::write(path.with_extension("new"), "half").unwrap();
        change_at(&path, add).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(List::parse(&text).keys("ada").len(), 1);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o644);
        assert!(change_at(&path, add).is_err(), "a second time");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        assert!(!path.with_extension("new").exists());
    }

    #[test]
    fn nothing_is_added_removed_or_forgotten_without_pkexec_or_root() {
        // These refuse before they read or write anything.
        std::env::remove_var("PKEXEC_UID");
        assert!(run(&["add", "Key"]).unwrap_err().contains("pkexec"));
        assert!(run(&["remove", "x"]).unwrap_err().contains("pkexec"));
        std::env::set_var("PKEXEC_UID", "0");
        assert!(run(&["add", "Key"]).unwrap_err().contains("local user"));
        assert!(run(&["forget", "ada"]).unwrap_err().contains("only root"));
        std::env::remove_var("PKEXEC_UID");
        assert!(run(&["add"]).unwrap_err().contains("usage"));
    }
}
