//! Who may call the prompter's four members (ADR 0020, "The path to the
//! person", "Executables"): the owner of `org.tuna.CloudDrive` that runs the
//! installed `tuna-clouddrive`. Every doubt and every error refuses. Nothing
//! here depends on a bus library; the facts come from whatever serves the
//! prompter.

use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// The bus name the caller must own.
pub const SERVICE_NAME: &str = "org.tuna.CloudDrive";
/// The file beside the checker's own executable that the caller must run.
const EXECUTABLE: &str = "tuna-clouddrive";

/// Whether `sender`, a unique bus name, may call `Confirm`, `Cancel`,
/// `ShowLink` or `Warn`.
///
/// `owner` is the current owner of [`SERVICE_NAME`]. `pid` and `pidfd` are
/// the `ProcessID` and `ProcessFD` that `GetConnectionCredentials` reports
/// for `sender`. Without a `ProcessFD` the answer is no: a PID alone may
/// have been reused.
///
/// The installed file is the `tuna-clouddrive` beside this process's own
/// executable, owned by root and not writable by group or others.
pub fn may_call(
    sender: &str,
    owner: Option<&str>,
    pid: Option<u32>,
    pidfd: Option<BorrowedFd<'_>>,
) -> bool {
    let Ok(own) = std::env::current_exe() else {
        return false;
    };
    check(
        sender,
        owner,
        pid,
        pidfd,
        &own.with_file_name(EXECUTABLE),
        0,
    )
}

/// Whether the process with this `ProcessID` and `ProcessFD` runs the installed
/// `executable`: the one beside this process's own or in `/usr/bin`, with the
/// checks of [`may_call`]. For a program that is about to be told a secret.
pub fn runs_installed(executable: &str, pid: Option<u32>, pidfd: Option<BorrowedFd<'_>>) -> bool {
    let own = std::env::current_exe().ok();
    let beside = own.map(|own| own.with_file_name(executable));
    beside
        .into_iter()
        .chain([Path::new("/usr/bin").join(executable)])
        .any(|installed| check("", Some(""), pid, pidfd, &installed, 0))
}

/// [`may_call`], with the installed file and its required owner, which only
/// tests choose.
fn check(
    sender: &str,
    owner: Option<&str>,
    pid: Option<u32>,
    pidfd: Option<BorrowedFd<'_>>,
    installed: &Path,
    root: u32,
) -> bool {
    let (Some(pid), Some(pidfd)) = (pid, pidfd) else {
        return false;
    };
    if owner != Some(sender) || pidfd_pid(pidfd) != Some(pid) || !live(pidfd) {
        return false;
    }
    // `stat` of the link itself reaches the running file. The link's text is
    // a path in the process's mount namespace and proves nothing.
    let running = std::fs::metadata(format!("/proc/{pid}/exe"));
    // Still alive, so the read did not reach a process with a reused PID.
    if !live(pidfd) {
        return false;
    }
    let (Ok(running), Ok(installed)) = (running, std::fs::metadata(installed)) else {
        return false;
    };
    installed.is_file()
        && installed.uid() == root
        && installed.mode() & 0o022 == 0
        && (running.dev(), running.ino()) == (installed.dev(), installed.ino())
}

/// The PID a pidfd pins. `None` for a descriptor that is not a pidfd, or
/// whose process was reaped.
fn pidfd_pid(pidfd: BorrowedFd<'_>) -> Option<u32> {
    let info = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", pidfd.as_raw_fd())).ok()?;
    info.lines()
        .find_map(|line| line.strip_prefix("Pid:"))
        .and_then(|pid| pid.trim().parse::<u32>().ok())
        .filter(|pid| *pid != 0)
}

/// Whether the process of a pidfd has not exited.
fn live(pidfd: BorrowedFd<'_>) -> bool {
    let mut poll = [rustix::event::PollFd::new(
        &pidfd,
        rustix::event::PollFlags::IN,
    )];
    let now = rustix::event::Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    rustix::event::poll(&mut poll, Some(&now)).is_ok_and(|ready| ready == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::Permissions;
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};

    const SENDER: &str = ":1.7";

    /// A shell under the service's name, copied into a directory of its own.
    /// `cp` writes the copy, so that no thread of this process holds it open
    /// for writing when it runs.
    fn copy(directory: &Path) -> PathBuf {
        let path = directory.join(EXECUTABLE);
        let status = Command::new("cp").arg("/bin/sh").arg(&path).status();
        assert!(status.unwrap().success());
        std::fs::set_permissions(&path, Permissions::from_mode(0o755)).unwrap();
        path
    }

    struct Service {
        child: Child,
        pidfd: OwnedFd,
    }

    impl Service {
        fn start(path: &Path) -> Self {
            let child = Command::new(path)
                .args(["-c", "read line"])
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            let pid = rustix::process::Pid::from_raw(child.id() as i32).unwrap();
            let pidfd =
                rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()).unwrap();
            Self { child, pidfd }
        }

        /// Whether the check accepts this process as the owner of the name.
        fn accepted(&self, installed: &Path, uid: u32) -> bool {
            let pid = Some(self.child.id());
            let pidfd = Some(self.pidfd.as_fd());
            check(SENDER, Some(SENDER), pid, pidfd, installed, uid)
        }

        fn stop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    impl Drop for Service {
        fn drop(&mut self) {
            self.stop();
        }
    }

    /// A running genuine service, its installed file and that file's owner.
    fn genuine() -> (tempfile::TempDir, PathBuf, u32, Service) {
        let directory = tempfile::tempdir().unwrap();
        let installed = copy(directory.path());
        let uid = installed.metadata().unwrap().uid();
        let service = Service::start(&installed);
        (directory, installed, uid, service)
    }

    #[test]
    fn share_prompt_caller_accepts_the_installed_service() {
        let (_directory, installed, uid, service) = genuine();
        assert!(service.accepted(&installed, uid));
    }

    #[test]
    fn share_prompt_caller_refuses_another_inode() {
        let (_directory, installed, uid, _service) = genuine();
        let elsewhere = tempfile::tempdir().unwrap();
        let other = Service::start(&copy(elsewhere.path()));
        assert!(!other.accepted(&installed, uid));
        assert!(!other.accepted(&elsewhere.path().join("missing"), uid));
    }

    /// The link's text is what a process in another mount namespace could
    /// make read as the installed path: here the file it ran is gone, and
    /// another has the very name the kernel then reports.
    #[test]
    fn share_prompt_caller_refuses_an_exe_link_that_reads_as_the_installed_path() {
        let (directory, installed, uid, service) = genuine();
        std::fs::remove_file(&installed).unwrap();
        let link = std::fs::read_link(format!("/proc/{}/exe", service.child.id())).unwrap();
        std::fs::rename(copy(directory.path()), &link).unwrap();
        assert!(!service.accepted(&link, uid));
    }

    #[test]
    fn share_prompt_caller_refuses_a_file_others_may_write_or_of_another_user() {
        let (_directory, installed, uid, service) = genuine();
        for mode in [0o775, 0o757] {
            std::fs::set_permissions(&installed, Permissions::from_mode(mode)).unwrap();
            assert!(!service.accepted(&installed, uid), "{mode:o}");
        }
        std::fs::set_permissions(&installed, Permissions::from_mode(0o755)).unwrap();
        assert!(!service.accepted(&installed, uid + 1));
        assert!(service.accepted(&installed, uid), "nothing else was wrong");
    }

    #[test]
    fn share_prompt_caller_refuses_without_a_pidfd() {
        let (_directory, installed, uid, service) = genuine();
        let pid = Some(service.child.id());
        assert!(!check(SENDER, Some(SENDER), pid, None, &installed, uid));
        let pidfd = Some(service.pidfd.as_fd());
        assert!(!check(SENDER, Some(SENDER), None, pidfd, &installed, uid));
        let file = std::fs::File::open(&installed).unwrap();
        let not_a_pidfd = Some(file.as_fd());
        assert!(!check(
            SENDER,
            Some(SENDER),
            pid,
            not_a_pidfd,
            &installed,
            uid
        ));
    }

    #[test]
    fn share_prompt_caller_refuses_another_or_an_exited_process() {
        let (_directory, installed, uid, mut service) = genuine();
        let other = Service::start(&installed);
        let pid = Some(other.child.id());
        let pidfd = Some(service.pidfd.as_fd());
        assert!(!check(SENDER, Some(SENDER), pid, pidfd, &installed, uid));
        service.stop();
        assert!(!service.accepted(&installed, uid));
    }

    #[test]
    fn share_prompt_caller_refuses_a_sender_that_does_not_own_the_name() {
        let (_directory, installed, uid, service) = genuine();
        let pid = Some(service.child.id());
        for owner in [None, Some(":1.8"), Some(SERVICE_NAME)] {
            let pidfd = Some(service.pidfd.as_fd());
            assert!(!check(SENDER, owner, pid, pidfd, &installed, uid));
        }
    }

    #[test]
    fn share_prompt_caller_refuses_what_is_not_beside_the_checker() {
        let (_directory, _installed, _uid, service) = genuine();
        let pid = Some(service.child.id());
        let pidfd = Some(service.pidfd.as_fd());
        assert!(!may_call(SENDER, Some(SENDER), pid, pidfd));
    }
}
