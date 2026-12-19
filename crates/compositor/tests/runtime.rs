//! T1 nested runtime loop + launch tests.
//!
//! Covers `tuna_compositor::runtime` without window mapping or input
//! (T2 scope): default session identity, `wayland-N` socket choice and
//! a live launch smoke test that skips cleanly when no host display/EGL exists.
//!
//! Conventions follow the sibling harnesses (`handshake.rs`,
//! `recovery.rs`): bounded retry loops, plain assert macros. All code
//! here is original.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tuna_compositor::runtime::NestedSession;

const RETRY_ROUNDS: usize = 500;
const RETRY_SLEEP: Duration = Duration::from_millis(5);

/// The `tuna-compositor` binary Cargo built for this integration test. Its
/// location relative to the test executable is not stable across Cargo
/// releases (1.100 moved test executables into the build directory).
const COMPOSITOR_BIN: &str = env!("CARGO_BIN_EXE_tuna-compositor");

/// Keep real child launches independent of the invoking user's migration state.
/// Retain the owner until the child exits so its private roots remain available.
fn private_launch_env(command: &mut Command) -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().expect("private launch root");
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))
        .expect("private launch root permissions");
    for (key, name) in [
        ("HOME", "home"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_STATE_HOME", "state"),
        ("XDG_RUNTIME_DIR", "runtime"),
    ] {
        let path = root.path().join(name);
        std::fs::create_dir(&path).expect("private launch directory");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
            .expect("private launch directory permissions");
        command.env(key, path);
    }
    root
}

/// The default session names no socket, so the runtime binds the first
/// free `wayland-N` as Mutter does, and picks a positive output size.
#[test]
fn default_session_takes_the_first_free_wayland_n_with_positive_size() {
    let session = NestedSession::first_free_socket();
    assert_eq!(session.socket_name, None);
    assert!(session.width > 0, "default width must be positive");
    assert!(session.height > 0, "default height must be positive");
}

/// Wait for `path` to appear while `child` runs. `false`: it exited first.
fn wait_for_socket(child: &mut std::process::Child, path: &std::path::Path) -> bool {
    for _ in 0..RETRY_ROUNDS * 4 {
        if path.exists() {
            return true;
        }
        if child.try_wait().expect("poll nested compositor").is_some() {
            return false;
        }
        std::thread::sleep(RETRY_SLEEP);
    }
    false
}

/// Two compositors started without `--socket` in one runtime directory
/// listen on `wayland-0` and `wayland-1`, as a login session and a nested
/// one inside it do with Mutter; each supervised shell is handed its
/// compositor's own name. Skips like the launch smoke test without a host
/// display.
#[test]
fn compositors_without_socket_take_wayland_0_then_wayland_1() {
    let mut first_command = Command::new(COMPOSITOR_BIN);
    let first_root = private_launch_env(&mut first_command);
    let runtime = first_root.path().join("runtime");
    let mut second_command = Command::new(COMPOSITOR_BIN);
    let _second_root = private_launch_env(&mut second_command);
    second_command.env("XDG_RUNTIME_DIR", &runtime);
    for command in [&mut first_command, &mut second_command] {
        // A relative host WAYLAND_DISPLAY names a socket in the real runtime
        // directory, not this private one (where it would be the first
        // compositor).
        if std::env::var_os("WAYLAND_DISPLAY")
            .is_some_and(|display| !std::path::Path::new(&display).is_absolute())
        {
            command.env_remove("WAYLAND_DISPLAY");
        }
        command
            .args(["--width", "640", "--height", "480"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
    }
    let mut first = first_command.spawn().expect("spawn first compositor");
    if !wait_for_socket(&mut first, &runtime.join("wayland-0")) {
        let _ = first.kill();
        let _ = first.wait();
        eprintln!("SKIP: no host display/EGL for nested launch");
        return;
    }
    let mut second = second_command.spawn().expect("spawn second compositor");
    let second_bound = wait_for_socket(&mut second, &runtime.join("wayland-1"))
        && wait_for_socket(&mut second, &runtime.join("tuna-wayland-1.control"));
    let first_control = runtime.join("tuna-wayland-0.control").exists();
    for child in [&mut second, &mut first] {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert!(
        second_bound,
        "the second compositor did not take wayland-1 and tuna-wayland-1.control"
    );
    assert!(first_control, "the control socket follows the bound name");
    let mut said = String::new();
    second
        .stdout
        .take()
        .expect("second compositor stdout")
        .read_to_string(&mut said)
        .expect("read second compositor stdout");
    assert!(
        said.contains("tuna-compositor: Wayland socket wayland-1"),
        "second compositor reported {said:?}"
    );
}

/// Live launch smoke test: run the real binary (which drives
/// `Runtime::launch` on its main thread) with a unique `--socket` name.
/// Without a host display/EGL the child exits with a
/// `RuntimeError::Backend` diagnostic — a skip, not a failure. On success
/// the private socket file must appear; killing the child then shuts the
/// session down cleanly.
///
/// NOTE: this deliberately does NOT call `Runtime::launch` in-process.
/// `winit::init` asserts it runs on the main thread and panics on any
/// `cargo test` worker thread, so the success path would be unreachable
/// in-process. The child process exercises the genuine main-thread path.
#[test]
fn launch_smoke_binds_private_socket_or_skips_without_backend() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let socket_name = format!("tuna-test-{}-{nanos}", std::process::id());
    let mut command = Command::new(COMPOSITOR_BIN);
    let private_root = private_launch_env(&mut command);
    let mut child = command
        .args([
            "--socket",
            &socket_name,
            "--width",
            "800",
            "--height",
            "600",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn nested compositor");

    // `ListeningSocketSource::with_name` binds under `XDG_RUNTIME_DIR`.
    let socket_path = private_root.path().join("runtime").join(&socket_name);
    let mut bound = false;
    let mut exited = None;
    for _ in 0..RETRY_ROUNDS {
        if socket_path.exists() {
            bound = true;
            break;
        }
        match child.try_wait().expect("poll nested compositor") {
            Some(status) => {
                exited = Some(status);
                break;
            }
            None => std::thread::sleep(RETRY_SLEEP),
        }
    }

    if bound {
        assert!(
            socket_path.exists(),
            "private socket {} vanished",
            socket_path.display()
        );
        child.kill().expect("stop nested compositor");
        child.wait().expect("reap nested compositor");
        // Best-effort cleanup of our uniquely named socket.
        let _ = std::fs::remove_file(&socket_path);
        return;
    }

    // The child exited before binding: only acceptable when the backend
    // itself is unavailable in this environment (headless CI).
    let status = match exited {
        Some(status) => status,
        None => {
            child.kill().expect("stop hung nested compositor");
            child.wait().expect("reap nested compositor")
        }
    };
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }
    assert!(
        stderr.contains("nested backend unavailable"),
        "nested compositor exited ({status}) without binding: {stderr}"
    );
    eprintln!("SKIP: no host display/EGL for nested launch ({status}): {stderr}");
}

#[test]
fn backend_choice_parses_and_auto_resolves_by_host_display() {
    use tuna_compositor::runtime::BackendChoice;
    assert_eq!(BackendChoice::parse("auto"), Some(BackendChoice::Auto));
    assert_eq!(BackendChoice::parse("nested"), Some(BackendChoice::Winit));
    assert_eq!(BackendChoice::parse("kms"), Some(BackendChoice::Drm));
    assert_eq!(BackendChoice::parse("vulkan"), None);
    // A host display always means nested.
    assert_eq!(BackendChoice::Auto.resolve(true), BackendChoice::Winit);
    // No host display (GDM or a TTY): hardware when built with it.
    let bare = BackendChoice::Auto.resolve(false);
    if cfg!(feature = "drm") {
        assert_eq!(bare, BackendChoice::Drm);
    } else {
        assert_eq!(bare, BackendChoice::Winit);
    }
    // Explicit choices are never overridden.
    assert_eq!(BackendChoice::Drm.resolve(true), BackendChoice::Drm);
    assert_eq!(BackendChoice::Winit.resolve(false), BackendChoice::Winit);
}

/// logind session scopes send SIGHUP right after SIGTERM (SendSIGHUP=yes).
/// The compositor must end through its loop and `Drop` teardown (which
/// retires the owned screen reader, #836), never by SIGHUP's default
/// termination. SIGHUP goes out the moment the socket appears, while
/// `launch` is still building the session: the handlers must already be in
/// place by then (#1174). Skips like the launch smoke test without a host
/// display.
#[test]
fn sighup_ends_the_session_through_teardown() {
    use std::os::unix::process::ExitStatusExt;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let socket_name = format!("tuna-hup-{}-{nanos}", std::process::id());
    let mut command = Command::new(COMPOSITOR_BIN);
    let private_root = private_launch_env(&mut command);
    let mut child = command
        .args([
            "--socket",
            &socket_name,
            "--width",
            "800",
            "--height",
            "600",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn nested compositor");
    let socket_path = private_root.path().join("runtime").join(&socket_name);
    let mut bound = false;
    for _ in 0..RETRY_ROUNDS {
        if socket_path.exists() {
            bound = true;
            break;
        }
        if child.try_wait().expect("poll nested compositor").is_some() {
            break;
        }
        std::thread::sleep(RETRY_SLEEP);
    }
    if !bound {
        let _ = child.kill();
        let _ = child.wait();
        eprintln!("SKIP: no host display/EGL for nested launch");
        return;
    }
    // SAFETY: kill(2) on our own unreaped child.
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGHUP);
    }
    let mut status = None;
    for _ in 0..2000 {
        status = child.try_wait().expect("poll nested compositor");
        if status.is_some() {
            break;
        }
        std::thread::sleep(RETRY_SLEEP);
    }
    let status = status.unwrap_or_else(|| {
        let _ = child.kill();
        child.wait().expect("reap hung nested compositor")
    });
    let _ = std::fs::remove_file(&socket_path);
    assert_eq!(status.signal(), None, "SIGHUP bypassed teardown: {status}");
    assert!(
        status.success(),
        "nested compositor exited {status} on SIGHUP"
    );
}
