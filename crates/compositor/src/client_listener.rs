//! The session's Wayland socket, still serving after a connection could not
//! be accepted.
//!
//! Smithay's `ListeningSocketSource` hands an `accept` error to the event
//! loop, which then stops: a client flood that ran out of descriptors
//! (EMFILE) ended the whole session. libwayland-server, which Mutter listens
//! through, logs a failed accept and keeps listening (`socket_data` in
//! wayland-server.c). Here the socket also rests briefly after a failure, so
//! a connection that cannot be accepted yet is not retried in a busy loop;
//! it is accepted once descriptors are free again.
//!
//! Without an explicit name the socket is the first free `wayland-N`, as
//! Mutter's `wl_display_add_socket_auto` picks it: a login session is
//! `wayland-0`, which libwayland clients reach with no `WAYLAND_DISPLAY`,
//! and a nested session inside one is `wayland-1`. The bind itself decides
//! what is free, so two sessions starting at once never pick the same name.

use std::cell::Cell;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use calloop::generic::Generic;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{Interest, LoopHandle, Mode, PostAction, RegistrationToken};
use smithay::reexports::wayland_server::{BindError, ListeningSocket};

/// How long the socket rests after a failed accept.
const PAUSE: Duration = Duration::from_millis(250);

/// Accept every pending connection, stopping at the first failure.
fn drain(
    mut accept: impl FnMut() -> io::Result<Option<UnixStream>>,
    mut on_client: impl FnMut(UnixStream),
) -> io::Result<()> {
    loop {
        match accept() {
            Ok(Some(stream)) => on_client(stream),
            Ok(None) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// The highest `N` tried for `wayland-N`, as libwayland's
/// `wl_display_add_socket_auto` stops at `wayland-32`.
pub const LAST_AUTO_SOCKET: u32 = 32;

/// Bind the session socket under `$XDG_RUNTIME_DIR`: `name` when given,
/// else the first free `wayland-N` ([`bind_in`]). Returns the bound socket
/// and the name clients use as `WAYLAND_DISPLAY`.
pub fn bind(name: Option<&str>) -> io::Result<(ListeningSocket, String)> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .ok_or_else(|| io::Error::other(BindError::RuntimeDirNotSet))?;
    bind_in(&dir, name)
}

/// [`bind`] in `dir`. A name whose lock another process holds (a running
/// compositor) is taken and the next is tried; a stale socket and lock left
/// by a crashed one are reused, as libwayland reuses them.
pub fn bind_in(dir: &Path, name: Option<&str>) -> io::Result<(ListeningSocket, String)> {
    if let Some(name) = name {
        let socket = ListeningSocket::bind_absolute(dir.join(name)).map_err(io::Error::other)?;
        return Ok((socket, name.to_owned()));
    }
    for n in 0..=LAST_AUTO_SOCKET {
        let name = format!("wayland-{n}");
        match ListeningSocket::bind_absolute(dir.join(&name)) {
            Ok(socket) => return Ok((socket, name)),
            Err(BindError::AlreadyInUse) => {}
            Err(BindError::Io(error)) if error.kind() == io::ErrorKind::AddrInUse => {}
            Err(error) => return Err(io::Error::other(format!("{name}: {error}"))),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AddrInUse,
        format!("wayland-0 to wayland-{LAST_AUTO_SOCKET} are all taken"),
    ))
}

/// Listen on a socket from [`bind`], handing each accepted client to
/// `on_client`.
pub fn listen<D: 'static>(
    handle: &LoopHandle<'static, D>,
    socket: ListeningSocket,
    on_client: impl FnMut(UnixStream, &mut D) + 'static,
) -> io::Result<RegistrationToken> {
    insert(handle, socket, ListeningSocket::accept, on_client)
}

/// [`listen`] on any readable `socket` whose connections `accept` takes.
fn insert<D: 'static, S: AsFd + 'static>(
    handle: &LoopHandle<'static, D>,
    socket: S,
    mut accept: impl FnMut(&S) -> io::Result<Option<UnixStream>> + 'static,
    mut on_client: impl FnMut(UnixStream, &mut D) + 'static,
) -> io::Result<RegistrationToken> {
    let token: Rc<Cell<Option<RegistrationToken>>> = Rc::default();
    let own = token.clone();
    let rest_handle = handle.clone();
    let mut failing = false;
    let registered = handle
        .insert_source(
            Generic::new(socket, Interest::READ, Mode::Level),
            move |_, socket, data| match drain(|| accept(socket), |s| on_client(s, data)) {
                Ok(()) => {
                    failing = false;
                    Ok(PostAction::Continue)
                }
                Err(error) => {
                    if !failing {
                        eprintln!(
                            "tuna-compositor: cannot accept a Wayland client ({error}); \
                             the socket rests {} ms and retries",
                            PAUSE.as_millis()
                        );
                    }
                    failing = true;
                    let Some(token) = own.get() else {
                        return Ok(PostAction::Continue);
                    };
                    let enable = rest_handle.clone();
                    let rested =
                        rest_handle.insert_source(Timer::from_duration(PAUSE), move |_, _, _| {
                            let _ = enable.enable(&token);
                            TimeoutAction::Drop
                        });
                    // Without a timer, keep listening rather than stay off.
                    Ok(if rested.is_ok() {
                        PostAction::Disable
                    } else {
                        PostAction::Continue
                    })
                }
            },
        )
        .map_err(|e| io::Error::other(e.error))?;
    token.set(Some(registered));
    Ok(registered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::os::unix::net::UnixListener;
    use std::time::Instant;

    fn runtime_dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    /// Two sessions started without `--socket` take `wayland-0` and then
    /// `wayland-1`, as two Mutter sessions do; the first one's name frees
    /// again when it ends.
    #[test]
    fn sessions_take_the_first_free_wayland_n() {
        let dir = runtime_dir();
        let (first, first_name) = bind_in(dir.path(), None).unwrap();
        let (_second, second_name) = bind_in(dir.path(), None).unwrap();
        assert_eq!(
            (first_name.as_str(), second_name.as_str()),
            ("wayland-0", "wayland-1")
        );
        assert!(dir.path().join("wayland-0.lock").exists());
        drop(first);
        assert!(
            !dir.path().join("wayland-0").exists(),
            "an ended session removes its socket"
        );
        let (_third, third_name) = bind_in(dir.path(), None).unwrap();
        assert_eq!(third_name, "wayland-0");
    }

    /// A held `wayland-N.lock` is a running compositor (a host session
    /// under a nested one): it is skipped, and a gap below it is used.
    #[test]
    fn a_held_lock_is_taken_and_a_lower_free_name_is_not() {
        let dir = runtime_dir();
        let (_host, _) = bind_in(dir.path(), Some("wayland-0")).unwrap();
        let (_other, _) = bind_in(dir.path(), Some("wayland-2")).unwrap();
        let (_nested, name) = bind_in(dir.path(), None).unwrap();
        assert_eq!(name, "wayland-1");
        let (_next, name) = bind_in(dir.path(), None).unwrap();
        assert_eq!(name, "wayland-3");
    }

    /// A lock file nobody holds plus a socket nobody listens on are what a
    /// crashed compositor leaves: the name is free and reused.
    #[test]
    fn a_crashed_sessions_stale_lock_and_socket_are_reused() {
        let dir = runtime_dir();
        std::fs::write(dir.path().join("wayland-0.lock"), b"").unwrap();
        drop(UnixListener::bind(dir.path().join("wayland-0")).unwrap());
        assert!(dir.path().join("wayland-0").exists());
        let (socket, name) = bind_in(dir.path(), None).unwrap();
        assert_eq!(name, "wayland-0");
        let _client = UnixStream::connect(dir.path().join("wayland-0")).unwrap();
        assert!(
            socket.accept().unwrap().is_some(),
            "the reused socket serves"
        );
    }

    /// The lock is what marks a name taken: a lock another process holds
    /// skips the name even with no socket beside it.
    #[test]
    fn a_lock_held_elsewhere_is_taken() {
        let dir = runtime_dir();
        let lock = std::fs::File::create(dir.path().join("wayland-0.lock")).unwrap();
        lock.try_lock().unwrap();
        let (_socket, name) = bind_in(dir.path(), None).unwrap();
        assert_eq!(name, "wayland-1");
    }

    #[test]
    fn an_explicit_name_is_kept_and_all_taken_is_an_error() {
        let dir = runtime_dir();
        let (_named, name) = bind_in(dir.path(), Some("tuna-proof")).unwrap();
        assert_eq!(name, "tuna-proof");
        assert!(dir.path().join("tuna-proof").exists());
        assert!(
            bind_in(dir.path(), Some("tuna-proof")).is_err(),
            "an explicit name in use fails rather than moving"
        );
        let held: Vec<_> = (0..=LAST_AUTO_SOCKET)
            .map(|_| bind_in(dir.path(), None).unwrap())
            .collect();
        assert_eq!(
            held.last().unwrap().1,
            format!("wayland-{LAST_AUTO_SOCKET}")
        );
        let error = bind_in(dir.path(), None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AddrInUse);
    }

    fn emfile() -> io::Error {
        io::Error::from_raw_os_error(libc::EMFILE)
    }

    #[test]
    fn accepts_every_pending_connection() {
        let mut queue: VecDeque<io::Result<Option<UnixStream>>> = VecDeque::from([
            Ok(Some(UnixStream::pair().unwrap().0)),
            Err(io::Error::from(io::ErrorKind::Interrupted)),
            Ok(Some(UnixStream::pair().unwrap().0)),
            Ok(None),
        ]);
        let mut accepted = 0;
        drain(|| queue.pop_front().unwrap(), |_| accepted += 1).unwrap();
        assert_eq!(accepted, 2);
        assert!(queue.is_empty());
    }

    /// The regression (#203): with descriptors exhausted, a failed accept
    /// ended the event loop and the session. Now the loop keeps running,
    /// the socket rests, and the waiting client is accepted afterwards.
    #[test]
    fn exhausted_descriptors_pause_the_socket_without_ending_the_loop() {
        let dir = std::env::temp_dir().join(format!("tuna-listener-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("socket");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut event_loop: calloop::EventLoop<'static, Vec<UnixStream>> =
            calloop::EventLoop::try_new().unwrap();
        let failures = Rc::new(Cell::new(2));
        let remaining = failures.clone();
        let attempts = Rc::new(Cell::new(0));
        let counted = attempts.clone();
        insert(
            &event_loop.handle(),
            listener,
            move |listener: &UnixListener| {
                counted.set(counted.get() + 1);
                if remaining.get() > 0 {
                    remaining.set(remaining.get() - 1);
                    return Err(emfile());
                }
                match listener.accept() {
                    Ok((stream, _)) => Ok(Some(stream)),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
                    Err(e) => Err(e),
                }
            },
            |stream, accepted: &mut Vec<UnixStream>| accepted.push(stream),
        )
        .unwrap();
        let _client = UnixStream::connect(&path).unwrap();
        let mut accepted = Vec::new();
        let started = Instant::now();
        while accepted.is_empty() && started.elapsed() < Duration::from_secs(5) {
            event_loop
                .dispatch(Some(Duration::from_millis(20)), &mut accepted)
                .expect("a failed accept must not fail the event loop");
        }
        assert_eq!(
            accepted.len(),
            1,
            "the waiting client is accepted afterwards"
        );
        assert_eq!(failures.get(), 0);
        // Two failures rest the socket twice instead of spinning on it.
        assert!(started.elapsed() >= PAUSE * 2);
        assert!(attempts.get() <= 4, "{} accept attempts", attempts.get());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
