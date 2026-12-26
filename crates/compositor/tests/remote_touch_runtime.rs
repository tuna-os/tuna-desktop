//! The actual runtime loop retiring a remote grant's touchscreen: the
//! lock takes the held contact back, the grant ends, and the client must
//! get `wl_touch.cancel` while it still has its `wl_touch`. The seat's
//! touch capability then goes after `TOUCH_RETIRE_GRACE`, though nothing
//! else wakes the loop.
//!
//! winit wants the main thread, so this target has no libtest harness:
//! the compositor runs here and the Wayland client on a second thread.
//! Requests arrive as from the D-Bus thread, through the Rust-only probe.
//! Needs an X display (CI: `xvfb-run`);
//! `TUNA_REQUIRE_REMOTE_TOUCH_RUNTIME=1` makes a missing one a failure.

use std::os::fd::AsFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tuna_compositor::mutter::{RemoteInput, ToLoop};
use tuna_compositor::runtime::{run_auth_owner_probe, NestedSession};
use tuna_compositor::windows::TOUCH_RETIRE_GRACE;
use wayland_client::protocol::{
    wl_buffer::WlBuffer,
    wl_compositor::WlCompositor,
    wl_registry::{self, WlRegistry},
    wl_seat::{self, Capability, WlSeat},
    wl_shm::{self, WlShm},
    wl_shm_pool::WlShmPool,
    wl_surface::WlSurface,
    wl_touch::{self, WlTouch},
};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::XdgToplevel,
    xdg_wm_base::{self, XdgWmBase},
};

const NAME: &str = "a_revoked_remote_contact_is_cancelled_before_touch_goes";
const SOCKET: &str = "tuna-remote-touch-runtime";
const SIZE: (i32, i32) = (800, 600);
const SESSION: u64 = 1;

include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/support/write_executable.rs"
));

/// How far the client has got; the probe acts on each step.
const MAPPED: u8 = 1;
const HAS_TOUCH: u8 = 2;
const HELD: u8 = 3;

#[derive(Default)]
struct Client {
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    seat: Option<WlSeat>,
    wm_base: Option<XdgWmBase>,
    touch: Option<WlTouch>,
    configured: bool,
    down: bool,
    cancelled: Option<Instant>,
    /// When the capability went, and whether a cancel had arrived.
    retired: Option<(Instant, bool)>,
}

impl Dispatch<WlRegistry, ()> for Client {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        match interface.as_str() {
            "wl_compositor" => state.compositor = Some(registry.bind(name, version.min(6), qh, ())),
            "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
            "wl_seat" => state.seat = Some(registry.bind(name, version.min(7), qh, ())),
            "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 1, qh, ())),
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for Client {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        else {
            return;
        };
        if capabilities.contains(Capability::Touch) {
            if state.touch.is_none() {
                state.touch = Some(seat.get_touch(qh, ()));
            }
        } else if state.touch.take().is_some() {
            state.retired = Some((Instant::now(), state.cancelled.is_some()));
        }
    }
}

impl Dispatch<WlTouch, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WlTouch,
        event: wl_touch::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_touch::Event::Down { .. } => state.down = true,
            wl_touch::Event::Cancel => state.cancelled = Some(Instant::now()),
            _ => {}
        }
    }
}

impl Dispatch<XdgSurface, ()> for Client {
    fn event(
        state: &mut Self,
        surface: &XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            state.configured = true;
        }
    }
}

impl Dispatch<XdgWmBase, ()> for Client {
    fn event(
        _: &mut Self,
        base: &XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

wayland_client::delegate_noop!(Client: WlCompositor);
wayland_client::delegate_noop!(Client: ignore WlShm);
wayland_client::delegate_noop!(Client: WlShmPool);
wayland_client::delegate_noop!(Client: ignore WlBuffer);
wayland_client::delegate_noop!(Client: ignore WlSurface);
wayland_client::delegate_noop!(Client: ignore XdgToplevel);

/// Map a maximized window, hold a finger on it and watch it being taken
/// back. After the hold it sends nothing that would wake the compositor.
fn client(socket: PathBuf, step: &AtomicU8) -> (Instant, Instant, bool) {
    let stream = UnixStream::connect(socket).expect("connect");
    let conn = Connection::from_socket(stream).expect("Wayland connection");
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    let mut state = Client::default();
    queue.roundtrip(&mut state).expect("globals");

    let surface = state.compositor.as_ref().unwrap().create_surface(&qh, ());
    let base = state.wm_base.as_ref().unwrap();
    let xdg = base.get_xdg_surface(&surface, &qh, ());
    xdg.get_toplevel(&qh, ()).set_maximized();
    surface.commit();
    while !state.configured {
        queue.blocking_dispatch(&mut state).expect("configure");
    }
    let bytes = SIZE.0 * SIZE.1 * 4;
    let file = tempfile::tempfile().expect("shm file");
    file.set_len(bytes as u64).expect("shm size");
    let shm = state.shm.as_ref().unwrap();
    let pool = shm.create_pool(file.as_fd(), bytes, &qh, ());
    let format = wl_shm::Format::Xrgb8888;
    let buffer = pool.create_buffer(0, SIZE.0, SIZE.1, SIZE.0 * 4, format, &qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(&mut state).expect("mapped");
    step.store(MAPPED, Ordering::SeqCst);

    while state.touch.is_none() {
        queue.blocking_dispatch(&mut state).expect("touch");
    }
    queue.roundtrip(&mut state).expect("wl_touch bound");
    step.store(HAS_TOUCH, Ordering::SeqCst);
    while !state.down {
        queue.blocking_dispatch(&mut state).expect("touch down");
    }
    step.store(HELD, Ordering::SeqCst);
    while state.retired.is_none() {
        queue.blocking_dispatch(&mut state).expect("retirement");
    }
    let (retired, cancel_first) = state.retired.unwrap();
    (state.cancelled.unwrap_or(retired), retired, cancel_first)
}

fn proof() {
    let root = tempfile::tempdir().expect("private root");
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    for key in [
        "HOME",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_RUNTIME_DIR",
    ] {
        std::env::set_var(key, root.path());
    }
    std::env::remove_var("WAYLAND_DISPLAY");
    std::env::remove_var("WAYLAND_SOCKET");
    std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent");
    std::env::set_var("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent");

    let socket = root.path().join(SOCKET);
    let step = Arc::new(AtomicU8::new(0));
    let grant = Arc::new(AtomicBool::new(false));
    let mut client_thread = None;
    let mut outcome = None;
    let mut sent = 0;
    let mut stopped = false;
    let mut asleep = false;
    let started = Instant::now();
    // A shell that only stays alive: without one the recovery overlay
    // takes the input.
    let shell = root.path().join("shell");
    write_executable(&shell, "#!/bin/sh\nexec sleep 60\n");
    let mut session = NestedSession::new(SOCKET.into(), SIZE.0, SIZE.1);
    session.shell_bin = Some(shell);
    run_auth_owner_probe(&session, |probe| {
        let thread = client_thread.get_or_insert_with(|| {
            let (socket, step) = (socket.clone(), Arc::clone(&step));
            Some(std::thread::spawn(move || client(socket, &step)))
        });
        if thread.as_ref().is_some_and(|thread| thread.is_finished()) {
            outcome = thread.take().map(|thread| thread.join());
            probe.request_exit();
            return None;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the client is stuck at step {}",
            step.load(Ordering::SeqCst)
        );
        let reached = step.load(Ordering::SeqCst);
        if reached == MAPPED && sent < MAPPED {
            sent = MAPPED;
            probe.remote_request(ToLoop::RemoteTouchscreen {
                session_id: SESSION,
                grant: Arc::clone(&grant),
            });
        } else if reached == HAS_TOUCH && sent < HAS_TOUCH {
            sent = HAS_TOUCH;
            probe.remote_request(ToLoop::RemoteInput {
                session_id: SESSION,
                grant: Arc::clone(&grant),
                pending: Arc::new(AtomicU32::new(1)),
                input: RemoteInput::TouchDown {
                    slot: 0,
                    x: f64::from(SIZE.0 / 2),
                    y: f64::from(SIZE.1 / 2),
                },
            });
        } else if reached == HELD && !stopped {
            stopped = true;
            // The lock takes the contact back and revokes the grant.
            probe.prepare_for_sleep(true);
            probe.remote_request(ToLoop::RemoteStop {
                session_id: SESSION,
            });
            // As a key release right after the lock would on hardware.
            probe.sync_touch_seat();
            // One more tick sends all that to the client.
            return Some(Duration::from_millis(1));
        } else if stopped && !asleep {
            asleep = true;
            probe.sleep_as_long_idle_hardware();
            // Only so that a loop which never wakes fails, not hangs.
            let socket = socket.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(8));
                let _wake = UnixStream::connect(socket);
                std::thread::sleep(Duration::from_secs(1));
            });
            return None;
        }
        if let Some((sleep, due)) = probe.touch_retirement_sleep() {
            // A wake by chance may be earlier than the deadline; a sleep
            // past it means the loop was not told about it.
            assert!(
                !asleep || sleep <= due + Duration::from_millis(50),
                "the loop would sleep {sleep:?} with the retirement due in {due:?}"
            );
        }
        // Keep the nested loop polled until it is put to sleep.
        (!asleep).then_some(Duration::from_millis(5))
    })
    .expect("compositor");

    let (cancelled, retired, cancel_first) = outcome
        .expect("the client finished")
        .expect("the client succeeded");
    assert!(cancel_first, "the capability went before wl_touch.cancel");
    let held = retired.duration_since(cancelled);
    assert!(
        held >= TOUCH_RETIRE_GRACE - Duration::from_millis(100),
        "the capability went {held:?} after the cancel, inside the grace period"
    );
    assert!(
        held < Duration::from_secs(5),
        "nothing woke the loop for the retirement: {held:?}"
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--list") {
        if !args.iter().any(|arg| arg == "--ignored") {
            println!("{NAME}: test");
        }
        return;
    }
    let mut filters = args.iter().filter(|arg| !arg.starts_with('-')).peekable();
    let exact = args.iter().any(|arg| arg == "--exact");
    if args.iter().any(|arg| arg == "--ignored")
        || (filters.peek().is_some()
            && !filters.any(|filter| {
                if exact {
                    filter == NAME
                } else {
                    NAME.contains(filter.as_str())
                }
            }))
    {
        return;
    }
    if std::env::var_os("DISPLAY").is_none() {
        assert!(
            std::env::var_os("TUNA_REQUIRE_REMOTE_TOUCH_RUNTIME").is_none(),
            "Xvfb runtime proof required"
        );
        println!("test {NAME} ... skipped (no X display)");
        return;
    }
    proof();
    println!("test {NAME} ... ok");
    // libtest's summary: scripts/tuna-prebuilt-test counts passes by it.
    println!("test result: ok. 1 passed; 0 failed; 0 ignored;");
}
