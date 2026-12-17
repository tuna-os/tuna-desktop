//! `tuna-extensions dev`: publish a one-shot registration, then hold the
//! returned stderr stream open as the lifetime of the development extension.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::os::unix::{
    fs::symlink,
    net::{UnixListener, UnixStream},
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags, Timespec};

use crate::extensions_dev_dir::{self as transport, TOKEN_HEX_LEN};

const USAGE: &str = "Usage: tuna-extensions dev <manifest.toml-or-binary>\n\
    Run an extension until this command exits. Rebuilds restart it; stderr is streamed here.\n\
    A bare binary has no capabilities and must use TUNA_EXTENSION_ID for its protocol ID.";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> glib::ExitCode {
    let Some(path) = args.next().filter(|_| args.next().is_none()) else {
        eprintln!("{USAGE}");
        return glib::ExitCode::from(2);
    };
    if path == "--help" || path == "-h" {
        println!("{USAGE}");
        return glib::ExitCode::SUCCESS;
    }
    match run_session(Path::new(&path)) {
        Ok(()) => glib::ExitCode::SUCCESS,
        Err(err) => {
            let _ = writeln!(io::stderr().lock(), "tuna-extensions dev: {err}");
            glib::ExitCode::FAILURE
        }
    }
}

fn run_session(path: &Path) -> io::Result<()> {
    // Do not canonicalize: replacing the executable or retargeting its
    // symlink is part of a normal development build.
    let target = std::path::absolute(path)?;
    let mut stream = {
        let signals = StartupSignals::new()?;
        let (_, dir) = transport::directory()?;
        let mut registration = Registration::bind(dir)?;
        registration.publish(&target)?;
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        let mut stream = registration.accept(&signals, deadline)?;
        drop(registration);
        stream.set_nonblocking(true)?;
        response(&mut stream, &signals, deadline)?;
        stream.set_nonblocking(false)?;
        // StartupSignals restores normal signal handling here, after both
        // registration paths have been removed, before we stream stderr.
        stream
    };
    io::copy(&mut stream, &mut io::stderr().lock()).map(|_| ())
}

struct Registration {
    listener: UnixListener,
    socket: PathBuf,
    request: Option<PathBuf>,
    _directory: File,
}

impl Registration {
    fn bind(dir: File) -> io::Result<Self> {
        let mut bytes = [0; 8];
        File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        let token = u64::from_ne_bytes(bytes);
        let socket = transport::pinned_path(&dir).join(format!(
            "{token:0TOKEN_HEX_LEN$x}.{}",
            transport::SOCKET_EXT
        ));
        let listener = UnixListener::bind(&socket)?;
        let registration = Self {
            listener,
            socket,
            request: None,
            _directory: dir,
        };
        registration.listener.set_nonblocking(true)?;
        Ok(registration)
    }

    fn publish(&mut self, target: &Path) -> io::Result<()> {
        let path = self.socket.with_extension(transport::REQUEST_EXT);
        // symlink() creates the complete request atomically without overwriting
        // anyone else's request. Record ownership only if it succeeded.
        symlink(target, &path)?;
        self.request = Some(path);
        Ok(())
    }

    fn accept(&self, signals: &StartupSignals, deadline: Instant) -> io::Result<UnixStream> {
        loop {
            signals.wait_for(&self.listener, deadline)?;
            match self.listener.accept() {
                Ok((stream, _)) => {
                    transport::check_peer(&stream)?;
                    return Ok(stream);
                }
                Err(err) if retry_read(&err) => continue,
                Err(err) => return Err(err),
            }
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(path) = self.request.take() {
            let _ = fs::remove_file(path);
        }
        let _ = fs::remove_file(&self.socket);
    }
}

/// Block exit signals only while we own filesystem entries. Polling the
/// signal fd interrupts the initial wait without leaking those entries;
/// restoring the mask then lets the pending signal take its normal action.
struct StartupSignals {
    fd: OwnedFd,
    saved: libc::sigset_t,
}

impl StartupSignals {
    fn new() -> io::Result<Self> {
        // SAFETY: both masks are initialized writable values. signalfd returns
        // a fresh fd on success, and pthread_sigmask changes only this thread.
        unsafe {
            let mut set = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGINT);
            libc::sigaddset(&mut set, libc::SIGTERM);
            libc::sigaddset(&mut set, libc::SIGHUP);
            let fd = libc::signalfd(-1, &set, libc::SFD_CLOEXEC);
            if fd == -1 {
                return Err(io::Error::last_os_error());
            }
            let fd = OwnedFd::from_raw_fd(fd);
            let mut saved = std::mem::zeroed();
            let status = libc::pthread_sigmask(libc::SIG_BLOCK, &set, &mut saved);
            if status != 0 {
                return Err(io::Error::from_raw_os_error(status));
            }
            Ok(Self { fd, saved })
        }
    }

    fn wait_for(&self, fd: &impl AsFd, deadline: Instant) -> io::Result<()> {
        let mut fds = [
            PollFd::new(&self.fd, PollFlags::IN),
            PollFd::new(fd, PollFlags::IN),
        ];
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "no response from the Tuna shell in this session",
                ));
            }
            let timeout = Timespec {
                tv_sec: remaining.as_secs() as _,
                tv_nsec: remaining.subsec_nanos().into(),
            };
            match poll(&mut fds, Some(&timeout)) {
                Ok(0) | Err(rustix::io::Errno::INTR) => continue,
                Ok(_) if !fds[0].revents().is_empty() => {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(_) => return Ok(()),
                Err(err) => return Err(err.into()),
            }
        }
    }
}

impl Drop for StartupSignals {
    fn drop(&mut self) {
        // SAFETY: saved is the mask recorded for this thread in new().
        unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &self.saved, std::ptr::null_mut()) };
    }
}

fn retry_read(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

fn response(
    stream: &mut UnixStream,
    signals: &StartupSignals,
    deadline: Instant,
) -> io::Result<()> {
    let mut read = |buf: &mut [u8]| loop {
        signals.wait_for(stream, deadline)?;
        match stream.read(buf) {
            Err(err) if retry_read(&err) => continue,
            result => return result,
        }
    };
    let mut status = [0];
    if read(&mut status)? == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "shell closed the development session before accepting it",
        ));
    }
    match status[0] {
        transport::ACCEPTED => Ok(()),
        transport::REFUSED => {
            let mut reason = [0; transport::MAX_REFUSAL_BYTES + 1];
            let mut used = 0;
            loop {
                let count = read(&mut reason[used..])?;
                if count == 0 {
                    let reason = std::str::from_utf8(&reason[..used]).map_err(io::Error::other)?;
                    return Err(io::Error::other(format!(
                        "shell refused the development extension: {reason}"
                    )));
                }
                used += count;
                if used == reason.len() {
                    break;
                }
            }
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "shell sent an oversized development refusal",
            ))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid development session response from shell",
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn registration_cleanup_does_not_remove_someone_elses_request() {
        let runtime = tempfile::tempdir().unwrap();
        fs::set_permissions(runtime.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let dir = || transport::open_directory(runtime.path(), true).unwrap();
        let target = runtime.path().join("build-result");
        let mut registration = Registration::bind(dir()).unwrap();
        let directory = runtime.path().join(transport::SUBDIR);
        let socket = directory.join(registration.socket.file_name().unwrap());
        let request = socket.with_extension(transport::REQUEST_EXT);
        symlink(&target, &request).unwrap();
        assert_eq!(
            registration.publish(&target).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        drop(registration);
        assert_eq!(fs::read_link(&request).unwrap(), target);
        assert!(fs::symlink_metadata(&socket).is_err());
        fs::remove_file(request).unwrap();

        let mut registration = Registration::bind(dir()).unwrap();
        registration.publish(&target).unwrap();
        assert_eq!(
            fs::read_link(registration.request.as_ref().unwrap()).unwrap(),
            target
        );
        drop(registration);
        assert_eq!(fs::read_dir(directory).unwrap().count(), 0);
    }

    #[test]
    fn initial_acceptance_does_not_consume_the_first_stderr_bytes() {
        let (mut cli, mut shell) = UnixStream::pair().unwrap();
        shell.write_all(b"+first line\n").unwrap();
        drop(shell);
        let signals = StartupSignals::new().unwrap();
        response(&mut cli, &signals, Instant::now() + STARTUP_TIMEOUT).unwrap();
        let mut data = Vec::new();
        cli.read_to_end(&mut data).unwrap();
        assert_eq!(data, b"first line\n");
    }

    #[test]
    fn a_refusal_without_eof_cannot_send_an_unbounded_reason() {
        let (mut cli, mut shell) = UnixStream::pair().unwrap();
        shell.write_all(&[transport::REFUSED]).unwrap();
        shell
            .write_all(&[b'x'; transport::MAX_REFUSAL_BYTES + 1])
            .unwrap();
        let signals = StartupSignals::new().unwrap();
        let err = response(&mut cli, &signals, Instant::now() + STARTUP_TIMEOUT).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
