//! `ListRecent`: the files modified last on the drives that are open. It
//! transfers and changes nothing, and logs nothing: a path and an error text
//! may be private.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use super::search::{is_safe, is_served};
use super::{lock, Shared};

/// Whether the person lets the desktop remember recent files.
pub(super) type Remember = Arc<dyn Fn() -> bool + Send + Sync>;

/// For the answers of all drives.
const DEADLINE: Duration = Duration::from_secs(3);
const PER_DRIVE: usize = 20;
/// For reading the setting.
const SETTING_DEADLINE: Duration = Duration::from_secs(2);

/// `org.gnome.desktop.privacy remember-recent-files`, read with `gsettings`.
pub(super) fn remember_setting() -> bool {
    let mut command = Command::new("gsettings");
    command.args(["get", "org.gnome.desktop.privacy", "remember-recent-files"]);
    says_true(command, SETTING_DEADLINE)
}

/// Whether `command` succeeds in time and prints `true`. Anything else counts
/// as no: without knowing that it may, the service lists nothing.
fn says_true(mut command: Command, limit: Duration) -> bool {
    command.stdin(Stdio::null()).stderr(Stdio::null());
    let Ok(mut child) = command.stdout(Stdio::piped()).spawn() else {
        return false;
    };
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            _ => break None,
        }
    };
    if !status.is_some_and(|status| status.success()) {
        // Ends one that is still running.
        let _ = child.kill();
        let _ = child.wait();
        return false;
    }
    let mut answer = String::new();
    let read = child.stdout.take().map(|mut out| {
        let out = Read::by_ref(&mut out);
        out.take(16).read_to_string(&mut answer)
    });
    matches!(read, Some(Ok(_))) && answer.trim() == "true"
}

/// The path and time of the files of all drives that were modified last, the
/// newest first. Blocks until the deadline, plus the reading of the setting.
pub(super) fn list(shared: &Arc<Shared>, remember: &Remember) -> Vec<(String, i64)> {
    if !remember() {
        return Vec::new();
    }
    // Not the folders themselves: a drive must not stay in use for this.
    let drives: Vec<_> = {
        let state = lock(&shared.state);
        let drives = state.entries.iter().map(|entry| {
            let folder = &entry.served.folder;
            let served = &entry.served;
            let turn = (served.searches.clone(), served.recents.clone());
            (folder.root.clone(), folder.drive.engine(), turn)
        });
        drives.collect()
    };
    let deadline = Instant::now() + DEADLINE;
    let (sender, answers) = mpsc::channel();
    for (root, engine, (served, turn)) in drives {
        let sender = sender.clone();
        // A drive whose thread cannot start lists nothing.
        let shared = Arc::downgrade(shared);
        let _ = std::thread::Builder::new()
            .name("clouddrive-recent".into())
            .spawn(move || {
                // The drive may be removed while this waits.
                let wanted = || is_served(&shared, &served);
                let ask = || wanted().then(|| engine.recent(PER_DRIVE, &wanted));
                let files = turn.run(deadline, ask).flatten();
                let mut files = files.and_then(Result::ok).unwrap_or_default();
                files.retain(|file| is_safe(&file.path));
                files.sort_by(|a, b| (b.modified, &a.path).cmp(&(a.modified, &b.path)));
                files.truncate(PER_DRIVE);
                let files = files.into_iter();
                let files: Vec<(String, i64)> = files
                    .map(|file| (format!("{root}/{}", file.path), file.modified))
                    .collect();
                // Fails if the answer came too late.
                let _ = sender.send(files);
            });
    }
    drop(sender);
    let mut found = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match answers.recv_timeout(left) {
            Ok(files) => found.extend(files),
            Err(_) => break,
        }
    }
    found.sort_by(|a, b| (b.1, &a.0).cmp(&(a.1, &b.0)));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn says(script: &str) -> bool {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        says_true(command, Duration::from_millis(500))
    }

    #[test]
    fn only_a_clear_yes_lets_recent_files_be_listed() {
        assert!(says("echo true"));
        for no in [
            "echo false",
            "echo",
            "echo true; exit 1",
            "echo trueish",
            // A setting that does not answer.
            "exec sleep 30",
        ] {
            assert!(!says(no), "{no}");
        }
        let missing = Command::new("/nonexistent/gsettings");
        assert!(!says_true(missing, Duration::from_millis(500)));
    }
}
