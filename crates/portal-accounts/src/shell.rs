//! Whether the shell of this session offers the consent dialog, checked the
//! way the cloud drive service checks its prompter (ADR 0020, "The path to
//! the person"): the answer is believed only from a connection that the
//! genuine compositor names as its shell's and that runs an installed shell.
//! Every doubt means no, and the dialog then goes to the GTK backend.

use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::Arc;

use zbus::fdo::{ConnectionCredentials, DBusProxy};
use zbus::names::{BusName, UniqueName};

/// The shell's `org.freedesktop.impl.portal.Access`.
pub const SHELL_ACCESS_NAME: &str = "org.freedesktop.impl.portal.desktop.tuna";
const IDENTITY: &str = "org.tuna.Shell.Identity";
const IDENTITY_PATH: &str = "/org/tuna/Shell/Identity";
const IDENTITY_IFACE: &str = "org.tuna.Shell.Identity1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Compositor,
    Shell,
}

impl Role {
    fn executables(self) -> &'static [&'static str] {
        match self {
            Role::Compositor => &["tuna-compositor"],
            Role::Shell => &["runa-tuna", "tuna-shell-gtk"],
        }
    }
}

/// Whether a connection is that of the genuine program of a role.
pub type Check = Arc<dyn Fn(Role, &ConnectionCredentials) -> bool + Send + Sync>;

/// The check of an installed system: the program is in `/usr/bin` or beside
/// the portal's own executable, owned by root and not writable by others.
pub fn installed() -> Check {
    Arc::new(|role, credentials| {
        let own = std::env::current_exe().ok();
        role.executables().iter().any(|name| {
            let beside = own.as_ref().map(|own| own.with_file_name(name));
            beside
                .into_iter()
                .chain([Path::new("/usr/bin").join(name)])
                .any(|file| runs(credentials, &file, 0))
        })
    })
}

/// The unique name of the shell's dialog, when it is the genuine one.
pub async fn shell_access(conn: &zbus::Connection, genuine: &Check) -> Option<UniqueName<'static>> {
    let bus = DBusProxy::new(conn).await.ok()?;
    let owner = |name: &'static str| {
        let bus = &bus;
        async move {
            let name = BusName::try_from(name).ok()?;
            Some(bus.get_name_owner(name).await.ok()?.into_inner())
        }
    };
    let is = |role, name: UniqueName<'static>| {
        let bus = &bus;
        async move {
            let credentials = bus.get_connection_credentials(name.into()).await.ok()?;
            genuine(role, &credentials).then_some(())
        }
    };
    let shell = owner(SHELL_ACCESS_NAME).await?;
    let compositor = owner(IDENTITY).await?;
    is(Role::Compositor, compositor.clone()).await?;
    let declared: Vec<String> = conn
        .call_method(
            Some(compositor),
            IDENTITY_PATH,
            Some(IDENTITY_IFACE),
            "ListShellNames",
            &(),
        )
        .await
        .ok()?
        .body()
        .deserialize()
        .ok()?;
    if !declared.iter().any(|name| name == shell.as_str()) {
        return None;
    }
    is(Role::Shell, shell.clone()).await?;
    Some(shell)
}

/// Whether the process of a connection runs `installed`, a file of the user
/// `root`. Without a `ProcessFD` the answer is no: a PID alone may have been
/// reused.
fn runs(credentials: &ConnectionCredentials, installed: &Path, root: u32) -> bool {
    let (Some(pid), Some(pidfd)) = (credentials.process_id(), credentials.process_fd()) else {
        return false;
    };
    let pidfd = pidfd.as_fd();
    if pidfd_pid(pidfd) != Some(pid) || !live(pidfd) {
        return false;
    }
    // `stat` of the link reaches the running file; its text proves nothing.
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

/// The PID a pidfd pins; `None` for another descriptor or a reaped process.
fn pidfd_pid(pidfd: BorrowedFd<'_>) -> Option<u32> {
    let info = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", pidfd.as_raw_fd())).ok()?;
    info.lines()
        .find_map(|line| line.strip_prefix("Pid:"))
        .and_then(|pid| pid.trim().parse::<u32>().ok())
        .filter(|pid| *pid != 0)
}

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
    use std::io::BufRead;
    use std::os::fd::OwnedFd;
    use std::process::{Child, Command, Stdio};
    use std::sync::Mutex;

    use super::*;

    /// A private bus, or `None` where there is no `dbus-daemon`.
    struct Bus(Child, String);

    impl Bus {
        fn start() -> Option<Self> {
            let mut daemon = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address"])
                .stdout(Stdio::piped())
                .spawn()
                .ok()?;
            let mut address = String::new();
            std::io::BufReader::new(daemon.stdout.take()?)
                .read_line(&mut address)
                .ok()?;
            Some(Self(daemon, address.trim().to_owned()))
        }

        fn connect(&self) -> zbus::Connection {
            let builder = zbus::connection::Builder::address(self.1.as_str());
            zbus::block_on(builder.build()).unwrap()
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    struct Identity(Vec<String>);

    #[zbus::interface(name = "org.tuna.Shell.Identity1")]
    impl Identity {
        fn list_shell_names(&self) -> Vec<String> {
            self.0.clone()
        }
    }

    /// What `shell_access` says, and which programs it checked. `declared` is whether the
    /// compositor names the dialog's owner; `genuine` is which role passes the check.
    fn ask(
        declared: bool,
        genuine: impl Fn(Role) -> bool + Send + Sync + 'static,
    ) -> Option<(bool, Vec<Role>)> {
        let bus = Bus::start()?;
        let shell = bus.connect();
        // The one name of ADR 0034, which the routing names too.
        zbus::block_on(shell.request_name("org.freedesktop.impl.portal.desktop.tuna")).unwrap();
        let own = shell.unique_name().unwrap().to_string();
        let compositor = bus.connect();
        let names = vec![if declared {
            own.clone()
        } else {
            ":1.999".into()
        }];
        zbus::block_on(
            compositor
                .object_server()
                .at(IDENTITY_PATH, Identity(names)),
        )
        .unwrap();
        zbus::block_on(compositor.request_name(IDENTITY)).unwrap();
        let checked = Arc::new(Mutex::new(Vec::new()));
        let seen = checked.clone();
        let check: Check = Arc::new(move |role, _| {
            seen.lock().unwrap().push(role);
            genuine(role)
        });
        let found = zbus::block_on(shell_access(&bus.connect(), &check));
        assert!(found.as_ref().is_none_or(|name| name.as_str() == own));
        let checked = checked.lock().unwrap().clone();
        Some((found.is_some(), checked))
    }

    #[test]
    fn only_a_declared_shell_that_runs_the_right_program_is_asked() {
        let Some(all) = ask(true, |_| true) else {
            eprintln!("skipped: no dbus-daemon");
            return;
        };
        assert_eq!(all, (true, vec![Role::Compositor, Role::Shell]));
        // A genuine shell the compositor doesn't name.
        assert_eq!(ask(false, |_| true), Some((false, vec![Role::Compositor])));
        // A declared one that runs another program.
        let wrong_shell = ask(true, |role| role != Role::Shell);
        assert_eq!(
            wrong_shell,
            Some((false, vec![Role::Compositor, Role::Shell]))
        );
        let wrong_compositor = ask(true, |role| role != Role::Compositor);
        assert_eq!(wrong_compositor, Some((false, vec![Role::Compositor])));
    }

    #[test]
    fn a_process_passes_only_for_the_file_it_runs_and_that_files_owner() {
        let pid = std::process::id();
        let own = rustix::process::Pid::from_raw(pid as i32).unwrap();
        let pidfd: OwnedFd =
            rustix::process::pidfd_open(own, rustix::process::PidfdFlags::empty()).unwrap();
        let credentials = ConnectionCredentials::default()
            .set_process_id(pid)
            .set_process_fd(pidfd.into());
        let exe = std::env::current_exe().unwrap();
        let uid = exe.metadata().unwrap().uid();
        assert!(runs(&credentials, &exe, uid));
        assert!(!runs(&credentials, &exe, uid + 1));
        assert!(!runs(&credentials, Path::new("/bin/sh"), 0));
        let unpinned = ConnectionCredentials::default().set_process_id(pid);
        assert!(!runs(&unpinned, &exe, uid));
    }
}
