// SPDX-License-Identifier: GPL-3.0-or-later
//! drm-smoke's D-CURSOR-CONSTRAINED client (#1931): a fullscreen window that
//! locks the pointer.
//!
//! When the pointer enters, it asks for the `default` cursor shape, a still
//! theme image that the KMS cursor plane can show, and for a persistent
//! zwp_locked_pointer_v1. The compositor activates that on the next motion.
//! Prints `LOCKED` when it does. SIGUSR1 destroys the lock for good; it then
//! prints `UNLOCKED` once the compositor has seen that. Runs until killed.
use std::collections::HashMap;
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd};

use wayland_client::backend::WaylandError;
use wayland_client::protocol::{
    wl_buffer::WlBuffer,
    wl_compositor::WlCompositor,
    wl_pointer::{self, WlPointer},
    wl_registry::{self, WlRegistry},
    wl_seat::{self, WlSeat},
    wl_shm::{self, WlShm},
    wl_shm_pool::WlShmPool,
    wl_surface::WlSurface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use wayland_protocols::wp::pointer_constraints::zv1::client::{
    zwp_locked_pointer_v1::{self, ZwpLockedPointerV1},
    zwp_pointer_constraints_v1::{Lifetime, ZwpPointerConstraintsV1},
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};

#[derive(Default)]
struct Client {
    globals: HashMap<String, (u32, u32)>,
    size: Option<(i32, i32)>,
    configured: bool,
    pointer: Option<WlPointer>,
    /// What an enter needs: the window, its lock's factory and its cursor's.
    surface: Option<WlSurface>,
    constraints: Option<ZwpPointerConstraintsV1>,
    shapes: Option<WpCursorShapeManagerV1>,
    lock: Option<ZwpLockedPointerV1>,
    /// SIGUSR1 came: no lock from now on.
    released: bool,
}

impl Client {
    fn bind<I: Proxy + 'static>(&self, registry: &WlRegistry, qh: &QueueHandle<Self>) -> I
    where
        Self: Dispatch<I, ()>,
    {
        let name = I::interface().name;
        let (global, _) = *self
            .globals
            .get(name)
            .unwrap_or_else(|| panic!("{name} required"));
        registry.bind(global, 1, qh, ())
    }
}

impl Dispatch<WlRegistry, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            state.globals.insert(interface, (name, version));
        }
    }
}

impl Dispatch<XdgWmBase, ()> for Client {
    fn event(
        _: &mut Self,
        wm: &XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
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

impl Dispatch<XdgToplevel, ()> for Client {
    fn event(
        state: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } if width > 0 && height > 0 => {
                state.size = Some((width, height));
            }
            xdg_toplevel::Event::Close => std::process::exit(0),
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
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        {
            if capabilities.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
        }
    }
}

impl Dispatch<WlPointer, ()> for Client {
    fn event(
        state: &mut Self,
        pointer: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_pointer::Event::Enter { serial, .. } = event else {
            return;
        };
        let shapes = state.shapes.as_ref().expect("bound before the window");
        let device = shapes.get_pointer(pointer, qh, ());
        device.set_shape(serial, Shape::Default);
        device.destroy();
        if state.lock.is_none() && !state.released {
            let constraints = state.constraints.as_ref().expect("bound before the window");
            let surface = state.surface.as_ref().expect("the window entered");
            state.lock = Some(constraints.lock_pointer(
                surface,
                pointer,
                None,
                Lifetime::Persistent,
                qh,
                (),
            ));
        }
    }
}

impl Dispatch<ZwpLockedPointerV1, ()> for Client {
    fn event(
        _: &mut Self,
        _: &ZwpLockedPointerV1,
        event: zwp_locked_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_locked_pointer_v1::Event::Locked = event {
            println!("LOCKED");
        }
    }
}

delegate_noop!(Client: WlCompositor);
delegate_noop!(Client: ignore WlSurface);
delegate_noop!(Client: ignore WlShm);
delegate_noop!(Client: WlShmPool);
delegate_noop!(Client: ignore WlBuffer);
delegate_noop!(Client: ZwpPointerConstraintsV1);
delegate_noop!(Client: WpCursorShapeManagerV1);
delegate_noop!(Client: WpCursorShapeDeviceV1);

/// SIGUSR1 as a readable descriptor: nothing else would wake an idle client.
fn sigusr1() -> File {
    // SAFETY: `set` is initialised by sigemptyset before any other use, and
    // the descriptor signalfd returns is ours alone.
    unsafe {
        let mut set = std::mem::zeroed::<libc::sigset_t>();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGUSR1);
        assert_eq!(
            libc::sigprocmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()),
            0
        );
        let fd = libc::signalfd(-1, &set, libc::SFD_CLOEXEC);
        assert!(fd >= 0, "signalfd: {}", std::io::Error::last_os_error());
        File::from_raw_fd(fd)
    }
}

/// Wait until a descriptor is readable; which ones are.
fn readable(fds: [i32; 2]) -> [bool; 2] {
    let mut polled = fds.map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    // SAFETY: `polled` is an array of as many entries as passed.
    while unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as libc::nfds_t, -1) } < 0 {
        let error = std::io::Error::last_os_error();
        assert_eq!(error.kind(), ErrorKind::Interrupted, "{error}");
    }
    polled.map(|fd| fd.revents != 0)
}

fn main() {
    let mut signal = sigusr1();
    let connection = Connection::connect_to_env().expect("WAYLAND_DISPLAY");
    let mut queue = connection.new_event_queue();
    let qh = queue.handle();
    let registry = connection.display().get_registry(&qh, ());
    let mut client = Client::default();
    queue.roundtrip(&mut client).expect("globals");
    let compositor: WlCompositor = client.bind(&registry, &qh);
    let shm: WlShm = client.bind(&registry, &qh);
    let wm: XdgWmBase = client.bind(&registry, &qh);
    let _seat: WlSeat = client.bind(&registry, &qh);
    client.constraints = Some(client.bind(&registry, &qh));
    client.shapes = Some(client.bind(&registry, &qh));
    // The wl_pointer comes before the window: one created while the pointer is
    // already over the window would never hear of the enter.
    while client.pointer.is_none() {
        queue.blocking_dispatch(&mut client).expect("a pointer");
    }
    let surface = compositor.create_surface(&qh, ());
    client.surface = Some(surface.clone());
    let xdg_surface = wm.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surface.get_toplevel(&qh, ());
    toplevel.set_title("Tuna pointer lock".into());
    toplevel.set_app_id("org.tunaos.PointerLock".into());
    toplevel.set_fullscreen(None);
    surface.commit();
    while !client.configured || client.size.is_none() {
        queue.blocking_dispatch(&mut client).expect("configure");
    }

    let (width, height) = client.size.expect("configured size");
    let pixels = 0x0020_60c0_u32
        .to_ne_bytes()
        .repeat(width as usize * height as usize);
    let mut file = tempfile::tempfile().expect("a buffer file");
    file.write_all(&pixels).expect("fill the buffer");
    let pool = shm.create_pool(file.as_fd(), pixels.len() as i32, &qh, ());
    let format = wl_shm::Format::Xrgb8888;
    let buffer = pool.create_buffer(0, width, height, width * 4, format, &qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.damage(0, 0, width, height);
    surface.commit();

    loop {
        queue.dispatch_pending(&mut client).expect("dispatch");
        queue.flush().expect("flush");
        let Some(events) = queue.prepare_read() else {
            continue;
        };
        let [wayland, signalled] =
            readable([events.connection_fd().as_raw_fd(), signal.as_raw_fd()]);
        if wayland {
            match events.read() {
                Err(WaylandError::Io(error)) if error.kind() == ErrorKind::WouldBlock => {}
                read => drop(read.expect("read events")),
            }
        } else {
            drop(events);
        }
        if signalled {
            let mut info = [0; std::mem::size_of::<libc::signalfd_siginfo>()];
            signal.read_exact(&mut info).expect("read the signal");
            client.released = true;
            if let Some(lock) = client.lock.take() {
                lock.destroy();
            }
            queue.roundtrip(&mut client).expect("roundtrip");
            println!("UNLOCKED");
        }
    }
}
