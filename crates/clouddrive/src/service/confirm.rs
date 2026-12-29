//! Asking the person to confirm a share change (ADR 0020, "The path to the
//! person" and "No answer, no share"). The shell's prompter shows the dialog.
//! Every doubt refuses, and nothing here sends anything to a server.

use std::collections::HashMap;
use std::future::Future;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_io::Timer;
use futures_lite::{future, StreamExt};
use zbus::fdo::{ConnectionCredentials, DBusProxy};
use zbus::message::Type;
use zbus::names::{BusName, UniqueName};
use zbus::Variant as Value;
use zbus::{Connection, Message, MessageStream};

use super::{lock, Error, Gone};

const IDENTITY: &str = "org.tuna.Shell.Identity";
const IDENTITY_PATH: &str = "/org/tuna/Shell/Identity";
const IDENTITY_INTERFACE: &str = "org.tuna.Shell.Identity1";
const PROMPTER: &str = "org.tuna.Shell.SharePrompter";
const PROMPTER_PATH: &str = "/org/tuna/Shell/SharePrompter";
const PROMPTER_INTERFACE: &str = "org.tuna.Shell.SharePrompter1";
const PROMPTER_BUSY: &str = "org.tuna.Shell.SharePrompter1.Error.Busy";
const BUS: &str = "org.freedesktop.DBus";

/// How long the shell has to answer; it closes its dialog after 2 minutes.
const ANSWER_TIME: Duration = Duration::from_secs(130);
/// For the calls that wait for no person.
const CALL_TIME: Duration = Duration::from_secs(10);
/// After every dialog.
const QUIET: Duration = Duration::from_secs(10);
/// After this many dialogs in a row without a yes, for [`PAUSE`].
const UNCONFIRMED: u8 = 3;
const PAUSE: Duration = Duration::from_secs(10 * 60);

/// The `a{sv}` of `Confirm`.
pub(crate) type Values = HashMap<&'static str, Value<'static>>;

/// Whose executable is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Compositor,
    Prompter,
}

impl Role {
    /// The files beside the service's own executable, one of which it must
    /// run. The prompter is either shell: Runa, or the GTK one it falls back to.
    fn executables(self) -> &'static [&'static str] {
        match self {
            Role::Compositor => &["tuna-compositor"],
            Role::Prompter => &["runa-tuna", "tuna-shell-gtk"],
        }
    }
}

/// Whether a connection is that of the genuine program of a role.
type Check = dyn Fn(Role, &ConnectionCredentials) -> bool + Send + Sync;

/// How the service checks the two it talks to, and tells the time.
/// [`Default`] is what it does when installed; only tests choose another.
pub struct Confirmation {
    /// Whether the connection with these credentials, as the bus reports them,
    /// runs the installed executable of its role.
    pub genuine: Arc<Check>,
    /// The time that the pauses go by.
    pub now: Arc<dyn Fn() -> Instant + Send + Sync>,
    /// How long `Confirm` may take.
    pub answer_time: Duration,
    /// Whether a confirmed change is sent to the server. On when installed,
    /// as the conditions of ADR 0020 are met; only tests turn it off, to see
    /// that a yes alone then sends nothing.
    #[doc(hidden)]
    pub send_share_changes: bool,
}

impl Default for Confirmation {
    fn default() -> Self {
        Self {
            genuine: Arc::new(installed),
            now: Arc::new(Instant::now),
            answer_time: ANSWER_TIME,
            send_share_changes: true,
        }
    }
}

/// The `tuna-compositor` or a shell of Tuna Desktop beside this process's own
/// executable, owned by root and not writable by group or others.
fn installed(role: Role, credentials: &ConnectionCredentials) -> bool {
    let Ok(own) = std::env::current_exe() else {
        return false;
    };
    role.executables()
        .iter()
        .any(|name| runs(credentials, &own.with_file_name(name), 0))
}

/// Whether the process of a connection runs `installed`, a file of the user
/// `root`. Without a `ProcessFD` the answer is no: a PID alone may have been
/// reused. The same check as the shell's of its caller.
fn runs(credentials: &ConnectionCredentials, installed: &Path, root: u32) -> bool {
    let (Some(pid), Some(pidfd)) = (credentials.process_id(), credentials.process_fd()) else {
        return false;
    };
    let pidfd = pidfd.as_fd();
    if pidfd_pid(pidfd) != Some(pid) || !live(pidfd) {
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

/// Which request may ask now. In memory only.
#[derive(Default)]
struct Turns {
    unfinished: bool,
    /// No dialog before this: the wait after the last one, or the pause.
    quiet_until: Option<Instant>,
    /// Dialogs in a row without a yes.
    unconfirmed: u8,
}

impl Turns {
    /// Whether a request may begin, which it then has.
    fn begin(&mut self, now: Instant) -> bool {
        if self.unfinished || self.quiet_until.is_some_and(|until| now < until) {
            return false;
        }
        self.unfinished = true;
        true
    }

    /// A dialog closed, however it did.
    fn closed(&mut self, now: Instant, confirmed: bool) {
        self.unconfirmed = if confirmed { 0 } else { self.unconfirmed + 1 };
        let wait = if self.unconfirmed == UNCONFIRMED {
            self.unconfirmed = 0;
            PAUSE
        } else {
            QUIET
        };
        self.quiet_until = Some(now + wait);
    }
}

/// A request from when it is accepted until everything it led to has ended.
pub(super) struct Turn<'a>(&'a Confirmations);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        lock(&self.0.turns).unfinished = false;
    }
}

/// How the wait for the reply to `Confirm` ended.
enum Answered {
    /// By the prompter, or by the bus that it is gone.
    Reply(Option<Message>),
    /// No answer in time, the caller left or the drive closed.
    GivenUp,
}

fn no_confirmation() -> Error {
    Error::NoConfirmation("nobody can be asked to confirm the share change".to_owned())
}

pub(super) fn declined() -> Error {
    Error::Declined("the share change was not confirmed".to_owned())
}

fn busy() -> Error {
    let text = "another share change is being confirmed, or one was asked just now";
    Error::Busy(text.to_owned())
}

/// `None` if `work` did not end in time.
async fn within<T>(time: Duration, work: impl Future<Output = Option<T>>) -> Option<T> {
    future::or(work, async {
        Timer::after(time).await;
        None
    })
    .await
}

/// Whether the drive has closed, or the caller is not there, as `present`
/// finds out from the bus.
async fn gone<E>(present: impl Future<Output = Result<bool, E>>, closed: &Gone) -> bool {
    let present = present.await.unwrap_or(false);
    // Read after the reply, so that a close during the wait counts.
    !present || closed.is_set()
}

/// Calls a unique name, which starts nothing, and gives the reply only if it
/// comes from that connection, or is an error of the bus. `sent` is set when
/// the call goes out.
async fn call<B>(
    connection: &Connection,
    to: &UniqueName<'_>,
    (path, interface, member): (&str, &str, &str),
    body: &B,
    sent: &AtomicBool,
) -> Option<Message>
where
    B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType,
{
    let message = Message::method_call(path, member)
        .destination(to.as_str())
        .interface(interface)
        .build(body)
        .ok()?;
    // Before the call, so that no reply is missed.
    let mut replies = MessageStream::from(connection);
    // Before sending, so that a call that is given up half-way is cancelled.
    sent.store(true, Ordering::Relaxed);
    connection.send(&message).await.ok()?;
    let serial = message.primary_header().serial_num();
    loop {
        let reply = replies.next().await?.ok()?;
        let header = reply.header();
        if header.reply_serial() != Some(serial) {
            continue;
        }
        let sender = header.sender().map(|sender| sender.as_str());
        let from_it = sender == Some(to.as_str())
            && matches!(reply.message_type(), Type::MethodReturn | Type::Error);
        let from_bus = sender == Some(BUS) && reply.message_type() == Type::Error;
        if from_it || from_bus {
            return Some(reply);
        }
    }
}

/// The value of a method return of exactly this signature.
fn returned<T>(reply: &Message, signature: &str) -> Option<T>
where
    T: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
{
    let body = reply.body();
    let right = reply.message_type() == Type::MethodReturn && *body.signature() == signature;
    right.then(|| body.deserialize().ok()).flatten()
}

pub(super) struct Confirmations {
    confirmation: Confirmation,
    turns: Mutex<Turns>,
}

impl Confirmations {
    pub(super) fn new(confirmation: Confirmation) -> Self {
        Self {
            confirmation,
            turns: Mutex::default(),
        }
    }

    /// Accepts a request, or says `Busy`.
    pub(super) fn begin(&self) -> Result<Turn<'_>, Error> {
        let now = (self.confirmation.now)();
        if lock(&self.turns).begin(now) {
            Ok(Turn(self))
        } else {
            Err(busy())
        }
    }

    /// The unique name of the prompter of the shell that the compositor of
    /// this session runs, both checked.
    async fn prompter(
        &self,
        connection: &Connection,
        bus: &DBusProxy<'_>,
    ) -> Option<UniqueName<'static>> {
        let genuine = |role, name: UniqueName<'static>| async move {
            let credentials = bus.get_connection_credentials(BusName::from(name)).await;
            (self.confirmation.genuine)(role, &credentials.ok()?).then_some(())
        };
        let owner = |name: &'static str| async move {
            let name = BusName::try_from(name).ok()?;
            let owner = bus.get_name_owner(name).await.ok()?;
            Some(owner.into_inner())
        };
        let compositor = owner(IDENTITY).await?;
        genuine(Role::Compositor, compositor.clone()).await?;
        let member = (IDENTITY_PATH, IDENTITY_INTERFACE, "ListShellNames");
        let sent = AtomicBool::new(false);
        let reply = call(connection, &compositor, member, &(), &sent).await?;
        let declared: Vec<String> = returned(&reply, "as")?;
        let prompter = owner(PROMPTER).await?;
        if !declared.iter().any(|name| name == prompter.as_str()) {
            return None;
        }
        genuine(Role::Prompter, prompter.clone()).await?;
        Some(prompter)
    }

    /// Whether confirmed changes are sent.
    pub(super) fn sends(&self) -> bool {
        self.confirmation.send_share_changes
    }

    /// Whether the caller has left or its drive has closed, before anything is
    /// sent. What cannot be told counts as left.
    pub(super) async fn abandoned(
        &self,
        connection: &Connection,
        caller: &UniqueName<'_>,
        closed: &Gone,
    ) -> bool {
        let Ok(bus) = DBusProxy::new(connection).await else {
            return true;
        };
        let name = BusName::from(caller.clone());
        gone(bus.name_has_owner(name), closed).await
    }

    /// Calls a member of the prompter that returns nothing, and tells whether
    /// it did in time.
    async fn tell<B>(
        &self,
        connection: &Connection,
        prompter: &UniqueName<'_>,
        member: &str,
        body: &B,
    ) -> bool
    where
        B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType,
    {
        let member = (PROMPTER_PATH, PROMPTER_INTERFACE, member);
        let sent = AtomicBool::new(false);
        let call = call(connection, prompter, member, body, &sent);
        let reply = within(CALL_TIME, call).await;
        reply.is_some_and(|reply| reply.message_type() == Type::MethodReturn)
    }

    /// `ShowLink` of the prompter that confirmed the link. Whether the offer
    /// was shown.
    pub(super) async fn show_link(
        &self,
        connection: &Connection,
        prompter: &UniqueName<'_>,
        address: &str,
    ) -> bool {
        self.tell(connection, prompter, "ShowLink", &(address,))
            .await
    }

    /// `Warn` of the prompter that confirmed. Without it, only the caller is
    /// told.
    pub(super) async fn warn(
        &self,
        connection: &Connection,
        prompter: &UniqueName<'_>,
        values: Values,
    ) {
        self.tell(connection, prompter, "Warn", &(values,)).await;
    }

    /// Asks the person about `values` for the connection `caller`, unless it
    /// leaves or the drive closes. Only for a yes, gives the prompter that said
    /// it.
    pub(super) async fn ask(
        &self,
        connection: &Connection,
        caller: UniqueName<'_>,
        closed: &Gone,
        values: Values,
    ) -> Result<UniqueName<'static>, Error> {
        let Ok(bus) = DBusProxy::new(connection).await else {
            return Err(no_confirmation());
        };
        let filter = [(0, caller.as_str())];
        let changes = bus.receive_name_owner_changed_with_args(&filter);
        let Ok(mut changes) = changes.await else {
            return Err(no_confirmation());
        };
        let left = async {
            // Asked after subscribing, so that leaving is not missed. A unique
            // name changes only by going.
            let name = BusName::from(caller.clone());
            if bus.name_has_owner(name).await.unwrap_or(false) {
                changes.next().await;
            }
        };
        let mut abandoned = pin!(future::or(left, closed.wait()));

        let found = future::or(
            async {
                (&mut abandoned).await;
                Err(declined())
            },
            async {
                let found = within(CALL_TIME, self.prompter(connection, &bus)).await;
                found.ok_or_else(no_confirmation)
            },
        );
        let prompter = match found.await {
            Ok(prompter) => prompter,
            Err(error) => return Err(error),
        };

        let shown = AtomicBool::new(false);
        let body = (&values,);
        let answered = future::or(
            async {
                // First, so that nothing is shown for a caller that has left.
                (&mut abandoned).await;
                Answered::GivenUp
            },
            future::or(
                async {
                    let member = (PROMPTER_PATH, PROMPTER_INTERFACE, "Confirm");
                    let reply = call(connection, &prompter, member, &body, &shown);
                    Answered::Reply(reply.await)
                },
                async {
                    Timer::after(self.confirmation.answer_time).await;
                    Answered::GivenUp
                },
            ),
        )
        .await;
        let shown = shown.load(Ordering::Relaxed);
        let (result, confirmed) = match answered {
            Answered::GivenUp => {
                if shown {
                    let member = (PROMPTER_PATH, PROMPTER_INTERFACE, "Cancel");
                    let sent = AtomicBool::new(false);
                    let cancel = call(connection, &prompter, member, &(), &sent);
                    let _ = within(CALL_TIME, cancel).await;
                }
                (Err(declined()), false)
            }
            Answered::Reply(reply) => {
                let error = reply.as_ref().map(Message::header);
                let error = error.as_ref().and_then(|header| header.error_name());
                // It shows no dialog, so none closed.
                if error.is_some_and(|name| name.as_str() == PROMPTER_BUSY) {
                    return Err(busy());
                }
                match reply
                    .as_ref()
                    .and_then(|reply| returned::<bool>(reply, "b"))
                {
                    Some(true) => (Ok(()), true),
                    Some(false) => (Err(declined()), false),
                    None => (Err(no_confirmation()), false),
                }
            }
        };
        if shown {
            let now = (self.confirmation.now)();
            lock(&self.turns).closed(now, confirmed);
        }
        result.map(|()| prompter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::Permissions;
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};

    /// A shell, copied into a directory of its own. `cp` writes the copy, so
    /// that no thread of this process holds it open for writing when it runs.
    fn copy(directory: &Path) -> PathBuf {
        let path = directory.join("tuna-compositor");
        let status = Command::new("cp").arg("/bin/sh").arg(&path).status();
        assert!(status.unwrap().success());
        std::fs::set_permissions(&path, Permissions::from_mode(0o755)).unwrap();
        path
    }

    struct Process(Child);

    impl Process {
        fn start(path: &Path) -> Self {
            let mut command = Command::new(path);
            command.args(["-c", "read line"]).stdin(Stdio::piped());
            Self(command.spawn().unwrap())
        }

        fn pidfd(&self) -> OwnedFd {
            let pid = rustix::process::Pid::from_raw(self.0.id() as i32).unwrap();
            rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()).unwrap()
        }

        fn credentials(&self) -> ConnectionCredentials {
            ConnectionCredentials::default()
                .set_process_id(self.0.id())
                .set_process_fd(self.pidfd().into())
        }
    }

    impl Drop for Process {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// A running genuine process, its installed file and that file's owner.
    fn genuine() -> (tempfile::TempDir, PathBuf, u32, Process) {
        let directory = tempfile::tempdir().unwrap();
        let installed = copy(directory.path());
        let owner = installed.metadata().unwrap().uid();
        let process = Process::start(&installed);
        (directory, installed, owner, process)
    }

    #[test]
    fn only_the_installed_file_of_root_that_others_cannot_write_passes() {
        let (_directory, installed, owner, process) = genuine();
        let credentials = process.credentials();
        assert!(runs(&credentials, &installed, owner));
        assert!(!runs(&credentials, &installed, owner + 1));
        for mode in [0o775, 0o757] {
            std::fs::set_permissions(&installed, Permissions::from_mode(mode)).unwrap();
            assert!(!runs(&credentials, &installed, owner), "{mode:o}");
        }
        // Not beside this test, whoever owns it.
        assert!(!super::installed(Role::Compositor, &credentials));
    }

    #[test]
    fn either_shell_may_ask_and_only_the_compositor_names_it() {
        assert_eq!(Role::Compositor.executables(), ["tuna-compositor"]);
        assert_eq!(
            Role::Prompter.executables(),
            ["runa-tuna", "tuna-shell-gtk"]
        );
    }

    #[test]
    fn another_inode_at_the_installed_path_fails() {
        let (directory, installed, owner, process) = genuine();
        std::fs::remove_file(&installed).unwrap();
        copy(directory.path());
        assert!(!runs(&process.credentials(), &installed, owner));
    }

    #[test]
    fn without_a_process_fd_of_the_live_pid_even_the_genuine_one_fails() {
        let (_directory, installed, owner, process) = genuine();
        let alone = ConnectionCredentials::default().set_process_id(process.0.id());
        assert!(!runs(&alone, &installed, owner));
        let other = Process::start(&installed);
        let mixed = other.credentials().set_process_fd(process.pidfd().into());
        assert!(!runs(&mixed, &installed, owner));
        let credentials = process.credentials();
        drop(process);
        assert!(!runs(&credentials, &installed, owner));
    }

    #[test]
    fn a_drive_that_closes_while_the_bus_is_asked_about_the_caller_is_noticed() {
        let closed = Gone::default();
        let present = async {
            closed.set();
            Ok::<_, ()>(true)
        };
        assert!(future::block_on(gone(present, &closed)));
        let open = Gone::default();
        assert!(!future::block_on(gone(async { Ok::<_, ()>(true) }, &open)));
        assert!(future::block_on(gone(async { Ok::<_, ()>(false) }, &open)));
        assert!(future::block_on(gone(async { Err(()) }, &open)));
    }

    #[test]
    fn one_request_at_a_time_and_the_waits_after_dialogs() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut turns = Turns::default();
        let mut ask = |now: u64, confirmed| {
            assert!(turns.begin(at(now)), "{now}");
            assert!(!turns.begin(at(now)), "another is unfinished");
            turns.closed(at(now), confirmed);
            turns.unfinished = false;
            let free = |turns: &Turns, then| !turns.quiet_until.is_some_and(|until| then < until);
            (0..=600).find(|wait| free(&turns, at(now + wait))).unwrap()
        };
        let waits = [false, false, true, false, false, false, false];
        let waits: Vec<u64> = waits
            .into_iter()
            .zip(0..)
            .map(|(confirmed, turn)| ask(turn * 1000, confirmed))
            .collect();
        assert_eq!(waits, [10, 10, 10, 10, 10, 600, 10]);
    }
}
