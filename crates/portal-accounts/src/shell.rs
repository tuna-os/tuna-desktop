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
pub const SHELL_ACCESS_NAME: &str = "org.tuna.Shell.Access";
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
