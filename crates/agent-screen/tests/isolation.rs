//! What a program on an agent screen reaches, tried from inside the sandbox
//! (ADR 0035). Each attempt is also made outside it, so a test cannot pass
//! because the attempt itself is broken. The desktop-proofs job runs these for
//! the G-AGENT-SCREEN gates with `TUNA_REQUIRE_SANDBOX=1`; without that, a
//! computer where bubblewrap makes no sandbox skips them.

use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::net::TcpListener;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use tuna_agent_screen::{Options, Screen, SHARED};

fn sandbox_works() -> bool {
    let works = Command::new("/usr/bin/bwrap")
        .args([
            "--unshare-user",
            "--unshare-net",
            "--ro-bind",
            "/",
            "/",
            "true",
        ])
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !works {
        assert!(
            std::env::var_os("TUNA_REQUIRE_SANDBOX").is_none(),
            "bubblewrap makes no sandbox here"
        );
        eprintln!("skipped: bubblewrap makes no sandbox here");
    }
    works
}

/// A user's home with a secret in it, and a folder to share.
struct User {
    base: tempfile::TempDir,
    options: Options,
}

impl User {
    fn new() -> Self {
        let base = tempfile::tempdir().unwrap();
        let home = base.path().join("home");
        fs::create_dir_all(home.join("Work")).unwrap();
        fs::write(home.join("secret"), "the user's secret").unwrap();
        let options = Options {
            root: home.join(".cache/tuna/agent-screens"),
            user_home: home,
            shared: None,
            bwrap: "/usr/bin/bwrap".into(),
        };
        Self { base, options }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.base.path().join(name)
    }

    /// The screens' directories.
    fn screens(&self) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(&self.options.root) else {
            return Vec::new();
        };
        entries
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_dir())
            .collect()
    }

    /// The program itself, for this user.
    fn launcher(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tuna-agent-screen"));
        command
            .env("HOME", &self.options.user_home)
            .env_remove("XDG_CACHE_HOME")
            .env("TUNA_AGENT_SCREENS", "1");
        command
    }
}

fn finish(child: &mut Child) -> (bool, String) {
    let mut said = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut said)
        .unwrap();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut said)
        .unwrap();
    (child.wait().unwrap().success(), said)
}

fn python(script: &str, argument: &str) -> Vec<OsString> {
    ["/usr/bin/python3", "-c", script, argument]
        .map(Into::into)
        .to_vec()
}

fn inside(screen: &mut Screen, script: &str, argument: &str) -> (bool, String) {
    let argv = python(script, argument);
    finish(screen.run(&argv, Stdio::piped(), Stdio::piped()).unwrap())
}

fn outside(script: &str, argument: &str) -> (bool, String) {
    let argv = python(script, argument);
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    finish(&mut command.spawn().unwrap())
}

fn until(what: &str, mut check: impl FnMut() -> bool) {
    let started = Instant::now();
    while !check() {
        assert!(started.elapsed() < Duration::from_secs(20), "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

const READ: &str = "import sys; print(open(sys.argv[1]).read())";
const CONNECT: &str = "\
import socket, sys
name = sys.argv[1]
if name.startswith('tcp:'):
    socket.create_connection(('127.0.0.1', int(name[4:])), 5)
else:
    socket.socket(socket.AF_UNIX).connect(name.replace('@', '\\0', 1))
";

#[test]
fn the_users_files_and_environment_are_out_of_reach() {
    if !sandbox_works() {
        return;
    }
    let user = User::new();
    let secret = user.options.user_home.join("secret");
    let secret = secret.to_str().unwrap();
    let mut screen = Screen::open(&user.options).unwrap();

    assert!(outside(READ, secret).0);
    let (read, said) = inside(&mut screen, READ, secret);
    assert!(!read && said.contains("FileNotFoundError"), "{said}");

    // Nothing of the host but what a program needs to start.
    let (listed, said) = inside(
        &mut screen,
        "import os; print(sorted(os.listdir('/'))); print(sorted(os.listdir('/home'))); \
         print(sorted(os.listdir('/etc'))); print(sorted(os.environ))",
        "",
    );
    assert!(listed, "{said}");
    let lines: Vec<_> = said.lines().collect();
    for hidden in [
        "'root'", "'mnt'", "'opt'", "'srv'", "'sys'", "'boot'", "'media'",
    ] {
        assert!(!lines[0].contains(hidden), "{hidden} in {}", lines[0]);
    }
    assert_eq!(lines[1], "['agent']");
    for hidden in [
        "'shadow'",
        "'ssh'",
        "'hostname'",
        "'environment'",
        "'NetworkManager'",
    ] {
        assert!(!lines[2].contains(hidden), "{hidden} in {}", lines[2]);
    }
    for hidden in ["CARGO", "DBUS", "DISPLAY", "SSH_AUTH_SOCK"] {
        assert!(!lines[3].contains(hidden), "{hidden} in {}", lines[3]);
    }
    // Not through another process either: only the sandbox's are visible.
    let (read, said) = inside(
        &mut screen,
        "import glob; print(b''.join(open(p, 'rb').read() for p in glob.glob('/proc/[0-9]*/environ')))",
        "",
    );
    assert!(read && !said.contains("CARGO"), "{said}");

    // The system is read-only, and so is everything but the home and /tmp.
    let (_, said) = inside(
        &mut screen,
        "\
import os
for path in ('/usr/x', '/etc/x', '/x', '/home/x', '/home/agent/x', '/tmp/x'):
    try: open(path, 'w'); print(path)
    except OSError: pass",
        "",
    );
    assert_eq!(said, "/home/agent/x\n/tmp/x\n");
}

#[test]
fn no_bus_display_or_other_socket_of_the_user_is_reached() {
    if !sandbox_works() {
        return;
    }
    let user = User::new();
    let mut screen = Screen::open(&user.options).unwrap();

    let file = user.path("bus");
    let _file = UnixListener::bind(&file).unwrap();
    // The kind that needs no file, as X11 displays have.
    let name = format!("tuna-agent-screen-test-{}", std::process::id());
    let address = SocketAddr::from_abstract_name(&name).unwrap();
    let _abstract = UnixListener::bind_addr(&address).unwrap();
    for socket in [file.to_str().unwrap(), &format!("@{name}")] {
        assert!(outside(CONNECT, socket).0, "{socket}");
        let (reached, said) = inside(&mut screen, CONNECT, socket);
        assert!(!reached, "{socket}");
        assert!(
            said.contains("FileNotFoundError") || said.contains("ConnectionRefusedError"),
            "{said}"
        );
    }
    let (looked, said) = inside(
        &mut screen,
        "import os; print(os.listdir(os.environ['XDG_RUNTIME_DIR']), os.listdir('/run'), \
         os.path.exists('/var/run'), os.listdir('/tmp'))",
        "",
    );
    assert!(looked, "{said}");
    assert_eq!(said, "[] ['user'] False []\n");
}

#[test]
fn a_program_reaches_the_screens_own_display() {
    if !sandbox_works() {
        return;
    }
    let user = User::new();
    let mut screen = Screen::open(&user.options).unwrap();
    let _display = UnixListener::bind(screen.runtime_dir().join("wayland-0")).unwrap();
    fs::write(screen.runtime_dir().join("private"), "").unwrap();
    let (reached, said) = inside(
        &mut screen,
        "\
import os, socket
folder = os.environ['XDG_RUNTIME_DIR']
socket.socket(socket.AF_UNIX).connect(os.path.join(folder, os.environ['WAYLAND_DISPLAY']))
print(os.listdir(folder))",
        "",
    );
    assert!(reached, "{said}");
    assert_eq!(said, "['wayland-0']\n");

    // Anything else in its place starts nothing.
    fs::remove_file(screen.runtime_dir().join("wayland-0")).unwrap();
    fs::write(screen.runtime_dir().join("wayland-0"), "").unwrap();
    let argv = python("", "");
    assert!(screen.run(&argv, Stdio::null(), Stdio::null()).is_err());
}

#[test]
fn there_is_no_network() {
    if !sandbox_works() {
        return;
    }
    let user = User::new();
    let mut screen = Screen::open(&user.options).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let service = format!("tcp:{}", listener.local_addr().unwrap().port());
    assert!(outside(CONNECT, &service).0);
    let (reached, said) = inside(&mut screen, CONNECT, &service);
    assert!(
        !reached && said.contains("ConnectionRefusedError"),
        "{said}"
    );

    let (looked, said) = inside(
        &mut screen,
        "\
import errno, socket
print([name for _, name in socket.if_nameindex()])
for family, address in ((socket.AF_INET, '192.0.2.1'), (socket.AF_INET6, '2001:db8::1')):
    try: socket.socket(family, socket.SOCK_DGRAM).connect((address, 53)); print('routed')
    except OSError as error: print(errno.errorcode[error.errno])
try: socket.socket(socket.AF_VSOCK); print('vsock')
except OSError as error: print(errno.errorcode[error.errno])",
        "",
    );
    assert!(looked, "{said}");
    let lines: Vec<_> = said.lines().collect();
    assert_eq!(lines[..2], ["['lo']", "ENETUNREACH"]);
    // The second where the kernel has no IPv6.
    assert!(
        ["ENETUNREACH", "EAFNOSUPPORT"].contains(&lines[2]),
        "{said}"
    );
    assert_eq!(lines[3], "EAFNOSUPPORT");
}

#[test]
fn keys_and_more_privileges_are_refused() {
    if !sandbox_works() {
        return;
    }
    let user = User::new();
    let mut screen = Screen::open(&user.options).unwrap();
    // keyctl(KEYCTL_GET_KEYRING_ID, KEY_SPEC_SESSION_KEYRING, 0), then a
    // user namespace, where a program would have every capability.
    let (ran, said) = inside(
        &mut screen,
        "\
import ctypes, errno, platform
libc = ctypes.CDLL(None, use_errno=True)
number = {'x86_64': 250, 'aarch64': 219}[platform.machine()]
print(libc.syscall(number, 0, -3, 0), errno.errorcode[ctypes.get_errno()])
print(libc.unshare(0x10000000))
status = open('/proc/self/status').read().split()
print(status[status.index('CapEff:') + 1], status[status.index('CapBnd:') + 1],
      status[status.index('NoNewPrivs:') + 1], status[status.index('Seccomp:') + 1])",
        "",
    );
    assert!(ran, "{said}");
    assert_eq!(
        said,
        "-1 EPERM\n-1\n0000000000000000 0000000000000000 1 2\n"
    );
}

#[test]
fn only_the_picked_folder_is_shared() {
    if !sandbox_works() {
        return;
    }
    let mut user = User::new();
    let work = user.options.user_home.join("Work");
    fs::write(work.join("in"), "hello").unwrap();
    std::os::unix::fs::symlink("../secret", work.join("link")).unwrap();
    user.options.shared = Some(work.clone());
    let mut screen = Screen::open(&user.options).unwrap();
    let script = "import os, sys; os.chdir(sys.argv[1]); open('out', 'w').write(open('in').read())";
    let (copied, said) = inside(&mut screen, script, SHARED);
    assert!(copied, "{said}");
    assert_eq!(fs::read_to_string(work.join("out")).unwrap(), "hello");
    // Links and `..` lead to the sandbox's own files.
    for path in ["link", "../secret"] {
        assert!(
            !inside(&mut screen, READ, &format!("{SHARED}/{path}")).0,
            "{path}"
        );
    }
    screen.close().unwrap();
    assert!(work.join("out").exists());

    user.options.shared = Some(user.options.user_home.clone());
    assert!(Screen::open(&user.options).is_err());
    assert_eq!(user.screens(), Vec::<PathBuf>::new());
}

#[test]
fn a_screens_home_is_its_own_and_goes_with_everything_running() {
    if !sandbox_works() {
        return;
    }
    let user = User::new();
    let mut first = Screen::open(&user.options).unwrap();
    let mut second = Screen::open(&user.options).unwrap();
    let write = "open('note', 'w').write('mine')";
    assert!(inside(&mut first, write, "").0);
    assert!(inside(&mut first, READ, "/home/agent/note").0);
    assert!(!inside(&mut second, READ, "/home/agent/note").0);
    second.close().unwrap();
    assert_eq!(user.screens().len(), 1);

    // A background process that left its parent and its session, and keeps
    // writing, next to a folder that cannot be listed.
    let busy = python(
        "\
import os, time
os.makedirs('closed/deeper'); os.chmod('closed', 0)
if os.fork(): time.sleep(1000)
os.setsid()
n = 0
while True:
    open(f'busy{n}', 'w'); n += 1",
        "",
    );
    first.run(&busy, Stdio::null(), Stdio::null()).unwrap();
    let home = first.home();
    until("the background process writes", || {
        home.join("busy0").exists()
    });
    first.close().unwrap();
    assert_eq!(user.screens(), Vec::<PathBuf>::new());
    std::thread::sleep(Duration::from_millis(200));
    assert!(!home.exists(), "something still writes there");
    assert!(user.options.user_home.join("secret").exists());
}

#[test]
fn the_program_is_off_by_default_and_cleans_up_when_stopped() {
    let user = User::new();
    let off = user
        .launcher()
        .env_remove("TUNA_AGENT_SCREENS")
        .args(["run", "--", "touch", "/tmp/x"])
        .output()
        .unwrap();
    assert_eq!(off.status.code(), Some(125));
    assert!(String::from_utf8_lossy(&off.stderr).contains("agent screens are off"));
    assert!(!user.options.root.exists());
    if !sandbox_works() {
        return;
    }

    let done = user
        .launcher()
        .args([
            "run",
            "--",
            "sh",
            "-c",
            "echo out; echo err >&2; readlink /proc/self/fd/0; exit 7",
        ])
        .output()
        .unwrap();
    assert_eq!(done.status.code(), Some(7));
    assert_eq!(String::from_utf8_lossy(&done.stdout), "out\n/dev/null\n");
    assert_eq!(String::from_utf8_lossy(&done.stderr), "err\n");
    assert_eq!(user.screens(), Vec::<PathBuf>::new());

    // An open directory handed down by the caller would be a way out.
    let program = env!("CARGO_BIN_EXE_tuna-agent-screen");
    let handed = user.launcher_from_shell(&format!(
        "exec 7</ 142</; exec '{program}' run -- sh -c 'echo /proc/self/fd/*; ls /proc/self/fd/142/'"
    ));
    let listed = String::from_utf8_lossy(&handed.stdout).into_owned();
    // 3 is the listing itself.
    assert_eq!(
        listed,
        "/proc/self/fd/0 /proc/self/fd/1 /proc/self/fd/2 /proc/self/fd/3\n"
    );
    assert!(!handed.status.success());

    let start = || {
        let mut child = user
            .launcher()
            .args(["run", "--", "sh", "-c", "touch started; sleep 1000"])
            .spawn()
            .unwrap();
        until("the command runs", || {
            assert!(child.try_wait().unwrap().is_none());
            user.screens()
                .iter()
                .any(|dir| dir.join("home/started").exists())
        });
        child
    };
    let mut stopped = start();
    signal(&stopped, "TERM");
    assert_eq!(stopped.wait().unwrap().code(), Some(130));
    assert_eq!(user.screens(), Vec::<PathBuf>::new());

    // Killed, it cannot clean up: the next screen does.
    let mut killed = start();
    signal(&killed, "KILL");
    killed.wait().unwrap();
    let left = user.screens();
    assert_eq!(left.len(), 1);
    until("the next screen deletes it", || {
        drop(Screen::open(&user.options).unwrap());
        !left[0].exists()
    });
}

impl User {
    fn launcher_from_shell(&self, script: &str) -> std::process::Output {
        let environment = self.launcher();
        let mut shell = Command::new("bash");
        shell.args(["-c", script]);
        for (name, value) in environment.get_envs() {
            match value {
                Some(value) => shell.env(name, value),
                None => shell.env_remove(name),
            };
        }
        shell.output().unwrap()
    }
}

fn signal(child: &Child, name: &str) {
    let sent = Command::new("kill")
        .args([format!("-{name}"), child.id().to_string()])
        .status();
    assert!(sent.unwrap().success());
}

#[test]
fn a_sandbox_that_cannot_be_made_starts_nothing() {
    let mut user = User::new();
    let fake = user.path("bwrap");
    // As bubblewrap fails where user namespaces are not allowed.
    let script = "#!/bin/sh\necho 'bwrap: No permissions to create a new namespace' >&2\nexit 1\n";
    write_program(&fake, script);
    user.options.bwrap = fake;
    let error = Screen::open(&user.options).err().unwrap().to_string();
    assert!(error.contains("No permissions to create"), "{error}");
    assert_eq!(user.screens(), Vec::<PathBuf>::new());
}

/// Written by another process, so that this one never holds it open for
/// writing while it runs (ETXTBSY).
fn write_program(path: &Path, text: &str) {
    let status = Command::new("sh")
        .args(["-c", "printf '%s' \"$1\" > \"$0\" && chmod 755 \"$0\""])
        .arg(path)
        .arg(text)
        .status();
    assert!(status.unwrap().success());
}
