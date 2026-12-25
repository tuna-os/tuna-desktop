//! The sandbox identity of an X11 window's application (#410), as Mutter 51
//! publishes it (`meta_window_update_sandboxed_app_id` in `window.c`, with
//! the PID of `meta_window_x11_get_client_pid` in `window-x11.c`).
//!
//! The PID is the X server's own answer (XRes `LOCAL_CLIENT_PID`), never
//! `_NET_WM_PID` or `WM_CLASS`, which the client writes, nor the Wayland
//! peer, which is Xwayland. XRes gives a bare number, so [`pin_client`]
//! rules out a recycled one before the shared discovery reads anything.
//!
//! This identity describes a window and authorizes nothing. It feeds only
//! the window snapshot (Introspect and the shell's `WindowSandboxes`) and,
//! as the PID alone, `PointerLocator`'s answer to the screen reader. It is
//! apart from `State::authenticated_client_pid` and
//! `State::authenticated_sandboxed_app_id` on purpose: those come from a
//! kernel pin of the connecting peer, this one does not, and it must not
//! reach clipboard paste ownership, capture, provider, input, IME or lock
//! decisions.

use std::sync::{Arc, OnceLock};

use smithay::xwayland::X11Surface;
use zbus::fdo::ConnectionCredentials;

/// When the compositor first saw an X11 window, in the clock and unit of a
/// process's start time in `/proc` (ticks since boot).
#[derive(Debug, Clone, Copy)]
struct FirstSeen(u64);

/// Note that `surface` exists, once: at its creation, else at its map.
pub(crate) fn note_first_seen(surface: &X11Surface) {
    if let Some(now) = boot_ticks() {
        surface
            .user_data()
            .insert_if_missing_threadsafe(|| FirstSeen(now));
    }
}

fn boot_ticks() -> Option<u64> {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    let per_second = rustix::param::clock_ticks_per_second();
    let nanoseconds = u64::try_from(now.tv_nsec).ok()?;
    Some(u64::try_from(now.tv_sec).ok()? * per_second + nanoseconds * per_second / 1_000_000_000)
}

/// `starttime`, the 22nd field of `/proc/PID/stat`. The second field is the
/// process's own name, which may hold spaces and parentheses.
fn start_ticks(pid: u32) -> Option<u64> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let name_end = stat.iter().rposition(|byte| *byte == b')')?;
    std::str::from_utf8(&stat[name_end + 1..])
        .ok()?
        .split_ascii_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

/// Pin the process `ask` (the X server) names as the window's client, or
/// `None` when it may be another one: the PID must be neither missing nor
/// the compositor's or Xwayland's, its process must have started no later
/// than the window was first seen, and the server must still give the same
/// answer once the descriptor is open.
fn pin_client(
    first_seen: u64,
    xwayland: Option<u32>,
    mut ask: impl FnMut() -> Option<u32>,
) -> Option<Arc<ConnectionCredentials>> {
    let xwayland = xwayland?;
    let pid = ask().filter(|pid| ![0, std::process::id(), xwayland].contains(pid))?;
    let process = rustix::process::Pid::from_raw(i32::try_from(pid).ok()?)?;
    let pin = rustix::process::pidfd_open(process, rustix::process::PidfdFlags::empty()).ok()?;
    let started = start_ticks(pid)?;
    if started > first_seen || ask() != Some(pid) {
        return None;
    }
    let credentials = ConnectionCredentials::default()
        .set_process_id(pid)
        .set_process_fd(pin.into());
    // Live after the reads above: they were about the pinned process.
    crate::capture_security::pinned_process_id(&credentials)?;
    Some(Arc::new(credentials))
}

/// Ask the X server for `surface`'s client and pin it. Two XRes round
/// trips.
pub(super) fn pinned_client(
    surface: &X11Surface,
    xwayland: Option<u32>,
) -> Option<Arc<ConnectionCredentials>> {
    note_first_seen(surface);
    let FirstSeen(first_seen) = *surface.user_data().get::<FirstSeen>()?;
    pin_client(first_seen, xwayland, || surface.get_client_pid().ok())
}

/// One X11 window's pinned client and what discovery found about it.
#[derive(Debug)]
pub(super) struct X11Identity {
    credentials: Arc<ConnectionCredentials>,
    sandboxed_app_id: Arc<OnceLock<Option<String>>>,
}

impl X11Identity {
    /// Ask the X server for `surface`'s client and start the bounded
    /// background discovery. Two XRes round trips, so once per map only.
    pub(super) fn of(surface: &X11Surface, xwayland: Option<u32>) -> Option<Self> {
        let credentials = pinned_client(surface, xwayland)?;
        Some(Self {
            sandboxed_app_id: crate::sandbox_identity::discover_async(credentials.clone()),
            credentials,
        })
    }

    /// The sandboxed app's ID, while the pinned process lives.
    pub(super) fn sandboxed_app_id(&self) -> Option<String> {
        crate::capture_security::pinned_process_id(&self.credentials)?;
        self.sandboxed_app_id.get()?.clone()
    }

    /// The pinned PID, while that process lives.
    pub(super) fn pinned_pid(&self) -> Option<u32> {
        crate::capture_security::pinned_process_id(&self.credentials)
    }

    /// An identity discovery has already answered for the live process `pid`.
    #[cfg(test)]
    pub(super) fn discovered(pid: u32, app_id: &str) -> Self {
        Self {
            credentials: pin_client(u64::MAX, Some(u32::MAX), || Some(pid))
                .expect("a live process"),
            sandboxed_app_id: Arc::new(OnceLock::from(Some(app_id.to_owned()))),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::process::{Child, Command, Stdio};

    use x11rb::{
        connection::Connection,
        protocol::xproto::{AtomEnum, ConnectionExt as _, CreateWindowAux, PropMode, WindowClass},
        wrapper::ConnectionExt as _,
        COPY_DEPTH_FROM_PARENT,
    };

    use super::*;
    use crate::{
        capture_security::pinned_process_id, windows::WindowManager,
        xwayland_grab::xwayland_tests::Session,
    };

    /// A process that lives until it is dropped.
    pub(in crate::windows) struct Client(Child);

    impl Client {
        pub(in crate::windows) fn start() -> Self {
            Self(
                Command::new("sleep")
                    .arg("60")
                    .stdin(Stdio::null())
                    .spawn()
                    .unwrap(),
            )
        }

        pub(in crate::windows) fn pid(&self) -> u32 {
            self.0.id()
        }

        /// End it without reaping it: its PID stays taken.
        fn end(&mut self) {
            self.0.kill().unwrap();
            let pid = rustix::process::Pid::from_child(&self.0);
            rustix::process::waitid(
                rustix::process::WaitId::Pid(pid),
                rustix::process::WaitIdOptions::EXITED | rustix::process::WaitIdOptions::NOWAIT,
            )
            .unwrap();
        }
    }

    impl Drop for Client {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// No test process has this PID (above the kernel's PID_MAX_LIMIT).
    const XWAYLAND: Option<u32> = Some(u32::MAX);

    fn pinned(first_seen: u64, xwayland: Option<u32>, answers: [Option<u32>; 2]) -> Option<u32> {
        let mut answers = answers.into_iter();
        let credentials = pin_client(first_seen, xwayland, || answers.next().flatten())?;
        pinned_process_id(&credentials)
    }

    #[test]
    fn x11_client_pin_accepts_a_live_process_older_than_its_window() {
        let client = Client::start();
        let pid = client.pid();
        let now = boot_ticks().unwrap();
        assert_eq!(pinned(now, XWAYLAND, [Some(pid); 2]), Some(pid));
        let started = start_ticks(pid).unwrap();
        assert!(started <= now, "{started} is after {now}");
        assert_eq!(pinned(started, XWAYLAND, [Some(pid); 2]), Some(pid));
    }

    #[test]
    fn x11_client_pin_refuses_a_process_started_after_its_window() {
        let client = Client::start();
        let pid = client.pid();
        let before = start_ticks(pid).unwrap() - 1;
        assert_eq!(pinned(before, XWAYLAND, [Some(pid); 2]), None);
    }

    #[test]
    fn x11_client_pin_refuses_an_exited_process_and_expires_with_it() {
        let mut client = Client::start();
        let pid = client.pid();
        let identity = X11Identity::discovered(pid, "org.example.Sandboxed");
        assert_eq!(
            identity.sandboxed_app_id().as_deref(),
            Some("org.example.Sandboxed")
        );
        client.end();
        assert_eq!(identity.sandboxed_app_id(), None);
        assert_eq!(pinned(u64::MAX, XWAYLAND, [Some(pid); 2]), None);
        drop(client);
        assert_eq!(pinned(u64::MAX, XWAYLAND, [Some(pid); 2]), None);
    }

    #[test]
    fn x11_client_pin_refuses_a_changed_second_answer() {
        let (client, other) = (Client::start(), Client::start());
        let pid = client.pid();
        for second in [None, Some(0), Some(other.pid())] {
            assert_eq!(pinned(u64::MAX, XWAYLAND, [Some(pid), second]), None);
        }
    }

    #[test]
    fn x11_client_pin_refuses_no_pid_the_compositor_and_xwayland() {
        let own = std::process::id();
        for pid in [None, Some(0), Some(own), Some(u32::MAX)] {
            assert_eq!(pinned(u64::MAX, Some(1), [pid; 2]), None, "{pid:?}");
        }
        let server = Client::start();
        let pid = Some(server.pid());
        assert_eq!(pinned(u64::MAX, pid, [pid; 2]), None);
        // Which process is Xwayland's is unknown, so any might be.
        assert_eq!(pinned(u64::MAX, None, [pid; 2]), None);
    }

    #[test]
    fn x11_client_start_time_is_read_past_a_hostile_process_name() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a) S 1 (b");
        std::os::unix::fs::symlink("/usr/bin/sleep", &path).unwrap();
        let client = Client(Command::new(&path).arg("60").spawn().unwrap());
        let now = boot_ticks().unwrap();
        // The name changes at exec, which spawn has waited for.
        let started = start_ticks(client.pid()).unwrap();
        assert!(started <= now && now - started < 6000, "{started} {now}");
    }

    /// Map a window that claims to be `class` of process 1.
    fn map_claiming(x: &impl Connection, class: &str, override_redirect: bool) -> u32 {
        let screen = &x.setup().roots[0];
        let window = x.generate_id().unwrap();
        x.create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            screen.root,
            0,
            0,
            200,
            100,
            0,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &CreateWindowAux::new().override_redirect(u32::from(override_redirect)),
        )
        .unwrap();
        let pid = x.intern_atom(false, b"_NET_WM_PID").unwrap();
        let pid = pid.reply().unwrap().atom;
        x.change_property32(PropMode::REPLACE, window, pid, AtomEnum::CARDINAL, &[1])
            .unwrap();
        x.change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            format!("{class}\0{class}\0").as_bytes(),
        )
        .unwrap();
        x.map_window(window).unwrap();
        x.flush().unwrap();
        window
    }

    const CLIENT_DISPLAY: &str = "TUNA_TEST_X11_IDENTITY_CLIENT";

    /// On a real Xwayland: this test's binary run again is the application.
    #[test]
    fn x11_window_identity_is_the_process_the_x_server_names() {
        if let Ok(display) = std::env::var(CLIENT_DISPLAY) {
            let (x, _) = x11rb::connect(Some(&display)).unwrap();
            map_claiming(&x, "org.example.Forged", false);
            std::thread::sleep(std::time::Duration::from_secs(60));
            return;
        }
        let mut session = Session::start();
        let server = session.server_pid.unwrap();
        let name = std::fs::read_to_string(format!("/proc/{server}/comm")).unwrap();
        assert_eq!(name.trim(), "Xwayland");
        let mut manager = WindowManager::new(&mut session.state);
        manager.set_xwayland_pid(Some(server));

        let client = Client(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "windows::x11_identity::tests::x11_window_identity_is_the_process_the_x_server_names",
                ])
                .env(CLIENT_DISPLAY, &session.display_name)
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let mut id = None;
        session.until("the application's window", |session| {
            manager.reconcile(&mut session.state);
            id = manager.x11.ids().next();
            id.is_some()
        });
        let id = id.unwrap();
        assert_eq!(manager.x11.pinned_pid(id), Some(client.pid()));
        // The compositor's own process is no application.
        let own = map_claiming(&session.x, "org.example.Own", false);
        session.until("the compositor's own window", |session| {
            manager.reconcile(&mut session.state);
            manager.x11.contains(own)
        });
        let own = manager.x11.id_of(own).unwrap();
        assert!(!manager.x11.has_identity(own));
        // Not sandboxed, whatever it claims.
        assert_eq!(manager.x11_sandboxed_app_id(id), None);

        drop(client);
        session.until("the closed window", |session| {
            manager.reconcile(&mut session.state);
            !manager.x11.has_id(id)
        });
        assert!(!manager.x11.has_identity(id));
    }

    const POINTER_DISPLAY: &str = "TUNA_TEST_X11_POINTER_CLIENT";

    /// `PointerLocator`'s PID, on a real Xwayland, for a managed and an
    /// override-redirect window whose `_NET_WM_PID` says 1.
    #[test]
    fn x11_pointer_locator_pid_is_the_x_servers_not_net_wm_pid() {
        if let Ok(display) = std::env::var(POINTER_DISPLAY) {
            let (x, _) = x11rb::connect(Some(&display)).unwrap();
            map_claiming(&x, "org.example.Managed", false);
            map_claiming(&x, "org.example.Menu", true);
            std::thread::sleep(std::time::Duration::from_secs(60));
            return;
        }
        let mut session = Session::start();
        let mut manager = WindowManager::new(&mut session.state);
        manager.set_xwayland_pid(session.server_pid);
        let client = Client(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "windows::x11_identity::tests::x11_pointer_locator_pid_is_the_x_servers_not_net_wm_pid",
                ])
                .env(POINTER_DISPLAY, &session.display_name)
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let mut surfaces = None;
        session.until("both windows' surfaces", |session| {
            manager.reconcile(&mut session.state);
            let managed = manager
                .windows
                .values()
                .filter_map(|window| window.surface.x11_surface())
                .find(|x11| x11.class() == "org.example.Managed");
            let menu = manager
                .x11_unmanaged
                .iter()
                .find(|x11| x11.class() == "org.example.Menu");
            surfaces = managed.zip(menu).and_then(|(managed, menu)| {
                assert_eq!(managed.pid(), Some(1), "the client's claim");
                Some([managed.wl_surface()?, menu.wl_surface()?])
            });
            surfaces.is_some()
        });
        for surface in surfaces.unwrap() {
            assert_eq!(
                manager.surface_pid(&session.state, &surface),
                Some(client.pid())
            );
        }
    }
}
