//! The sandbox of an agent screen (ADR 0035, docs/agent-screens.md).
//!
//! A [`Screen`] owns a home that is deleted when it closes, and runs apps and
//! commands in bubblewrap with that home, the system's `/usr`, an optional
//! folder the user picked and nothing else: no user files, session or system
//! bus, secrets, display of the user's, or network.
//!
//! It fails closed. [`Screen::open`] first runs a program that does nothing
//! in the same sandbox, and returns an error when that fails; there is no
//! mode with fewer restrictions to fall back to.
//!
//! The coding agent itself is not sandboxed, only what it starts here.

mod folder;
mod seccomp;

use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, File};
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};

use rustix::process::{pidfd_open, pidfd_send_signal, Pid, PidfdFlags, Signal};

/// Home inside the sandbox.
const HOME: &str = "/home/agent";
/// Where the folder the user picked is inside the sandbox.
pub const SHARED: &str = "/shared";
/// The compositor's socket, in [`Screen::runtime_dir`].
pub const DISPLAY: &str = "wayland-0";
/// Holds a screen's lock while it is open; also marks a directory as a
/// screen's, so that nothing else is ever deleted.
const LOCK: &str = "lock";
/// The system call filter, in the screen's directory.
const FILTER: &str = "seccomp";

/// Runs bubblewrap with the filter as descriptor 3 and the pipe it reports to,
/// which is this script's standard input, as 4. Opening them here keeps them
/// from being inherited by anything else the launcher's process starts.
const START: &str = r#"exec "$@" 3<"$0" 4>&0 0</dev/null"#;

/// The host's configuration a program needs to start and draw text. Nothing
/// else in /etc is visible.
const ETC: &[&str] = &[
    "/etc/alternatives",
    "/etc/fonts",
    "/etc/gtk-3.0",
    "/etc/gtk-4.0",
    "/etc/ld.so.cache",
    "/etc/ld.so.conf",
    "/etc/ld.so.conf.d",
    "/etc/localtime",
];

/// What a screen is made from.
#[derive(Debug, Clone)]
pub struct Options {
    /// The directory the screens' directories are in.
    pub root: PathBuf,
    /// The user's own home.
    pub user_home: PathBuf,
    /// A folder the user picked, read and written at [`SHARED`].
    pub shared: Option<PathBuf>,
    pub bwrap: PathBuf,
}

impl Options {
    /// The defaults for the user whose environment `lookup` reads.
    pub fn from_env(lookup: impl Fn(&str) -> Option<OsString>) -> io::Result<Self> {
        let absolute = |name| lookup(name).map(PathBuf::from).filter(|p| p.is_absolute());
        let user_home =
            absolute("HOME").ok_or_else(|| io::Error::other("HOME is not an absolute path"))?;
        let cache = absolute("XDG_CACHE_HOME").unwrap_or_else(|| user_home.join(".cache"));
        Ok(Self {
            root: cache.join("tuna/agent-screens"),
            user_home,
            shared: None,
            bwrap: "/usr/bin/bwrap".into(),
        })
    }
}

/// One running program: bubblewrap, and the first process inside it.
struct Program {
    child: Child,
    /// `None` when it had already ended.
    inside: Option<OwnedFd>,
}

impl Program {
    fn stop(&mut self) -> io::Result<ExitStatus> {
        // The first process inside takes every other one with it, and
        // bubblewrap ends once they are all gone. Killing bubblewrap
        // instead would return while they can still write.
        if let Some(inside) = &self.inside {
            let _ = pidfd_send_signal(inside, Signal::KILL);
        }
        self.child.wait()
    }
}

/// An open agent screen. Dropping it kills everything on it and deletes its
/// home.
pub struct Screen {
    dir: PathBuf,
    shared: Option<PathBuf>,
    bwrap: PathBuf,
    programs: Vec<Program>,
    closed: bool,
    _lock: File,
}

impl Screen {
    /// Make a screen, after deleting what screens that were killed left.
    pub fn open(options: &Options) -> io::Result<Self> {
        let shared = options
            .shared
            .as_deref()
            .map(|folder| folder::check(folder, options))
            .transpose()?;
        private_dir(&options.root, true)?;
        // Held while a new directory has no lock of its own yet.
        let root_lock = File::create(options.root.join(".lock"))?;
        root_lock.lock()?;
        sweep(&options.root)?;
        let dir = options.root.join(random_hex()?);
        private_dir(&dir, false)?;
        let lock = File::create(dir.join(LOCK))?;
        lock.lock()?;
        drop(root_lock);

        let mut screen = Self {
            dir,
            shared,
            bwrap: options.bwrap.clone(),
            programs: Vec::new(),
            closed: false,
            _lock: lock,
        };
        screen.fill()?;
        screen.probe()?;
        Ok(screen)
    }

    fn fill(&self) -> io::Result<()> {
        for name in ["home", "run", "etc"] {
            private_dir(&self.dir.join(name), false)?;
        }
        let (uid, gid) = ids();
        let etc = self.dir.join("etc");
        fs::write(
            etc.join("passwd"),
            format!("agent:x:{uid}:{gid}:Agent screen:{HOME}:/bin/sh\n"),
        )?;
        fs::write(etc.join("group"), format!("agent:x:{gid}:\n"))?;
        fs::write(etc.join("nsswitch.conf"), "passwd: files\ngroup: files\n")?;
        fs::write(self.dir.join(FILTER), seccomp::program())?;
        // The host's would tell every screen which computer it is on.
        fs::write(etc.join("machine-id"), random_hex()? + "\n")
    }

    /// Start a program that does nothing in the sandbox.
    fn probe(&mut self) -> io::Result<()> {
        let mut program = self.start(&["/usr/bin/true".into()], Stdio::null(), Stdio::piped())?;
        let mut said = String::new();
        if let Some(mut stderr) = program.child.stderr.take() {
            stderr.read_to_string(&mut said)?;
        }
        let status = program.child.wait()?;
        if status.success() {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "the sandbox does not start ({status}): {}",
            said.trim()
        )))
    }

    /// The directory for the runtime files of the screen's compositor. A
    /// program started while its socket [`DISPLAY`] is there can use that
    /// socket, and sees nothing else of the directory.
    pub fn runtime_dir(&self) -> PathBuf {
        self.dir.join("run")
    }

    /// The screen's home, as the host sees it.
    pub fn home(&self) -> PathBuf {
        self.dir.join("home")
    }

    /// Run `argv` on the screen. Its standard input is empty. The kernel
    /// kills it when the calling *thread* ends, so call from one that lives
    /// as long as the screen.
    ///
    /// Do not pass a terminal, or a file opened for more than writing, as
    /// `stdout` or `stderr`: the program could read it.
    pub fn run(
        &mut self,
        argv: &[OsString],
        stdout: Stdio,
        stderr: Stdio,
    ) -> io::Result<&mut Child> {
        let program = self.start(argv, stdout, stderr)?;
        self.programs.push(program);
        let last = self.programs.len() - 1;
        Ok(&mut self.programs[last].child)
    }

    fn start(&self, argv: &[OsString], stdout: Stdio, stderr: Stdio) -> io::Result<Program> {
        if argv.is_empty() {
            return Err(io::Error::other("no command to run"));
        }
        refuse_inherited_files()?;
        let (info, reports_to) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)?;
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", START])
            .arg(self.dir.join(FILTER))
            .arg(&self.bwrap)
            .args(self.arguments()?)
            .args(["--seccomp", "3", "--info-fd", "4", "--"])
            .args(argv)
            // bubblewrap is the first process inside, where its environment
            // can be read.
            .env_clear()
            .current_dir("/")
            .stdin(reports_to)
            .stdout(stdout)
            .stderr(stderr);
        let mut child = command.spawn()?;
        // It holds this process's end for writing.
        drop(command);
        match first_process(File::from(info)) {
            Ok(inside) => Ok(Program { child, inside }),
            Err(error) => {
                let _ = child.kill();
                let mut said = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    let _ = stderr.read_to_string(&mut said);
                }
                let _ = child.wait();
                Err(io::Error::other(format!(
                    "the sandbox does not start: {error} {}",
                    said.trim()
                )))
            }
        }
    }

    /// Everything the sandbox is, except the descriptors.
    fn arguments(&self) -> io::Result<Vec<OsString>> {
        let mut args = Args::default();
        // By name, not `--unshare-all`, which goes on without the user and
        // cgroup namespaces when they cannot be made.
        for flag in [
            "--unshare-user",
            "--disable-userns",
            "--unshare-pid",
            "--unshare-net",
            "--unshare-ipc",
            "--unshare-uts",
            "--unshare-cgroup",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
        ] {
            args.add([flag]);
        }
        args.add(["--cap-drop", "ALL"]);
        args.add(["--hostname", "agent-screen"]);

        args.add(["--ro-bind", "/usr", "/usr"]);
        for dir in ["/bin", "/sbin", "/lib", "/lib64"] {
            match fs::read_link(dir) {
                Ok(target) => args.add([OsStr::new("--symlink"), target.as_ref(), dir.as_ref()]),
                Err(_) => args.add(["--ro-bind-try", dir, dir]),
            }
        }
        for path in ETC {
            args.add(["--ro-bind-try", path, path]);
        }
        for name in ["passwd", "group", "nsswitch.conf", "machine-id"] {
            let made = self.dir.join("etc").join(name);
            let seen = Path::new("/etc").join(name);
            args.add([OsStr::new("--ro-bind"), made.as_ref(), seen.as_ref()]);
        }
        args.add(["--proc", "/proc"]);
        args.add(["--dev", "/dev"]);
        args.add(["--tmpfs", "/tmp"]);
        args.add(["--tmpfs", "/var/tmp"]);

        let runtime = format!("/run/user/{}", ids().0);
        args.add(["--perms", "0700", "--tmpfs", &runtime]);
        let socket = self.runtime_dir().join(DISPLAY);
        let display = match fs::symlink_metadata(&socket) {
            Ok(found) if found.file_type().is_socket() => true,
            Ok(_) => return Err(io::Error::other("the screen's display is not a socket")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error),
        };
        if display {
            let seen = Path::new(&runtime).join(DISPLAY);
            args.add([OsStr::new("--ro-bind"), socket.as_ref(), seen.as_ref()]);
            args.add(["--setenv", "WAYLAND_DISPLAY", DISPLAY]);
        }
        args.add([OsStr::new("--bind"), self.home().as_ref(), HOME.as_ref()]);
        if let Some(shared) = &self.shared {
            args.add([OsStr::new("--bind"), shared.as_ref(), SHARED.as_ref()]);
        }
        args.add(["--remount-ro", "/"]);

        for (name, value) in [
            ("PATH", "/usr/bin:/bin"),
            ("HOME", HOME),
            ("USER", "agent"),
            ("LOGNAME", "agent"),
            ("LANG", "C.UTF-8"),
            ("TERM", "dumb"),
            ("XDG_RUNTIME_DIR", &runtime),
            ("XDG_SESSION_TYPE", "wayland"),
        ] {
            args.add(["--setenv", name, value]);
        }
        args.add(["--chdir", HOME]);
        Ok(args.0)
    }

    /// Kill everything on the screen and delete its home.
    pub fn close(mut self) -> io::Result<()> {
        self.end()
    }

    fn end(&mut self) -> io::Result<()> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        for program in &mut self.programs {
            program.stop()?;
        }
        delete(&self.dir)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        if let Err(error) = self.end() {
            eprintln!(
                "tuna-agent-screen: {} is not deleted: {error}",
                self.dir.display()
            );
        }
    }
}

#[derive(Default)]
struct Args(Vec<OsString>);

impl Args {
    fn add<T: AsRef<OsStr>, const N: usize>(&mut self, words: [T; N]) {
        self.0.extend(words.iter().map(|w| w.as_ref().to_owned()));
    }
}

fn ids() -> (u32, u32) {
    (
        rustix::process::geteuid().as_raw(),
        rustix::process::getegid().as_raw(),
    )
}

/// Refuse to start anything while this process holds a file that a program
/// it starts would inherit: bubblewrap passes those on, and an open directory
/// or bus connection is a way out of the sandbox. Rust opens files without
/// that property, so what is found came from the parent process.
fn refuse_inherited_files() -> io::Result<()> {
    for entry in fs::read_dir("/proc/self/fdinfo")? {
        let name = entry?.file_name();
        let Some(number) = name.to_str().and_then(|n| n.parse::<i32>().ok()) else {
            continue;
        };
        if number <= 2 {
            continue;
        }
        let info = match fs::read_to_string(Path::new("/proc/self/fdinfo").join(&name)) {
            Ok(info) => info,
            // The descriptor this loop reads the directory with, or one
            // another thread closed.
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if !closes_on_exec(&info) {
            let target = fs::read_link(format!("/proc/self/fd/{number}")).unwrap_or_default();
            return Err(io::Error::other(format!(
                "file descriptor {number} ({}) would be open inside the sandbox; \
                 start this program without it",
                target.display()
            )));
        }
    }
    Ok(())
}

/// Whether an `fdinfo` file's octal flags have `O_CLOEXEC`.
fn closes_on_exec(info: &str) -> bool {
    info.lines()
        .find_map(|line| line.strip_prefix("flags:"))
        .and_then(|flags| i32::from_str_radix(flags.trim(), 8).ok())
        .is_some_and(|flags| flags & libc::O_CLOEXEC != 0)
}

/// The first process inside the sandbox, from bubblewrap's `--info-fd`.
fn first_process(mut info: File) -> io::Result<Option<OwnedFd>> {
    let mut text = String::new();
    info.read_to_string(&mut text)?;
    let pid = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|info| info["child-pid"].as_i64())
        .and_then(|pid| Pid::from_raw(i32::try_from(pid).ok()?))
        .ok_or_else(|| io::Error::other("bubblewrap reported no process."))?;
    match pidfd_open(pid, PidfdFlags::empty()) {
        Ok(process) => Ok(Some(process)),
        Err(rustix::io::Errno::SRCH) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn private_dir(path: &Path, parents: bool) -> io::Result<()> {
    DirBuilder::new()
        .mode(0o700)
        .recursive(parents)
        .create(path)
}

fn random_hex() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    let got = rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::empty())?;
    if got != bytes.len() {
        return Err(io::Error::other("the kernel gave too few random bytes"));
    }
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Delete the screens whose launcher was killed: their lock is free.
fn sweep(root: &Path) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let Ok(lock) = File::open(entry.path().join(LOCK)) else {
            continue;
        };
        if lock.try_lock().is_ok() {
            delete(&entry.path())?;
        }
    }
    Ok(())
}

/// Delete a screen's directory. Symbolic links in it are deleted, not
/// followed. Nothing may be running on the screen.
fn delete(dir: &Path) -> io::Result<()> {
    if fs::remove_dir_all(dir).is_ok() {
        return Ok(());
    }
    // A program can leave directories its user may not list or change.
    unlock(dir)?;
    fs::remove_dir_all(dir)
}

fn unlock(dir: &Path) -> io::Result<()> {
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            unlock(&entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(base: &Path) -> Options {
        Options {
            root: base.join("screens"),
            user_home: base.join("home"),
            shared: None,
            bwrap: "/usr/bin/bwrap".into(),
        }
    }

    fn screens(options: &Options) -> usize {
        fs::read_dir(&options.root)
            .unwrap()
            .filter(|e| e.as_ref().unwrap().file_type().unwrap().is_dir())
            .count()
    }

    #[test]
    fn a_screen_without_a_working_sandbox_does_not_open() {
        let base = tempfile::tempdir().unwrap();
        for bwrap in ["/nonexistent/bwrap", "/usr/bin/true", "/usr/bin/false"] {
            let mut options = options(base.path());
            options.bwrap = bwrap.into();
            let error = Screen::open(&options).err().expect(bwrap);
            assert!(!error.to_string().is_empty());
            assert_eq!(screens(&options), 0, "{bwrap} left a home");
        }
    }

    #[test]
    fn the_root_is_in_the_users_cache_and_needs_a_home() {
        let options = Options::from_env(|name| (name == "HOME").then(|| "/home/u".into())).unwrap();
        assert_eq!(options.root, Path::new("/home/u/.cache/tuna/agent-screens"));
        assert!(options.shared.is_none());
        assert!(Options::from_env(|_| None).is_err());
        assert!(Options::from_env(|_| Some("relative".into())).is_err());
    }

    #[test]
    fn a_killed_launchers_screen_is_deleted_and_an_open_one_is_kept() {
        let base = tempfile::tempdir().unwrap();
        let outside = base.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("kept"), "").unwrap();
        for name in ["killed", "open", "other"] {
            fs::create_dir(base.path().join(name)).unwrap();
        }
        let killed = base.path().join("killed");
        fs::write(killed.join(LOCK), "").unwrap();
        fs::create_dir_all(killed.join("home/closed/deeper")).unwrap();
        std::os::unix::fs::symlink(&outside, killed.join("home/link")).unwrap();
        fs::set_permissions(
            killed.join("home/closed"),
            fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        let open = File::create(base.path().join("open").join(LOCK)).unwrap();
        open.lock().unwrap();

        sweep(base.path()).unwrap();
        assert!(!killed.exists());
        assert!(base.path().join("open").exists());
        assert!(base.path().join("other").exists(), "it is no screen");
        assert!(outside.join("kept").exists(), "a link was followed");
    }

    #[test]
    fn descriptors_are_inherited_unless_their_flags_say_otherwise() {
        assert!(closes_on_exec("pos:\t0\nflags:\t02100000\nmnt_id:\t1\n"));
        assert!(!closes_on_exec("pos:\t0\nflags:\t0100000\nmnt_id:\t1\n"));
        assert!(!closes_on_exec("pos:\t0\n"));
    }
}
