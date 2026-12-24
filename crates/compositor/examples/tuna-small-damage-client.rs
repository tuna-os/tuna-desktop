// SPDX-License-Identifier: GPL-3.0-or-later
//! drm-smoke's D-SMALL-DAMAGE client: a window that animates a small square,
//! as a terminal spinner does.
//!
//! Usage: tuna-small-damage-client
//!
//! Prints `READY` once its window is mapped. After SIGUSR1 it commits
//! [`COMMITS`] frames, one every [`PERIOD`], each damaging only a
//! [`SQUARE`]-pixel square, prints `FRAMES <n>` every 10 and `DONE <n>` at
//! the end, then commits nothing more on its own.
//!
//! Each SIGUSR2, before SIGUSR1 or after `DONE`, makes one commit with no
//! damage, which lets the compositor report its redraw stats.
use std::collections::HashMap;
use std::io::Write;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use wayland_client::protocol::{
    wl_buffer::{self, WlBuffer},
    wl_compositor::WlCompositor,
    wl_registry::{self, WlRegistry},
    wl_shm::{Format, WlShm},
    wl_shm_pool::WlShmPool,
    wl_surface::WlSurface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};

const WIDTH: i32 = 320;
const HEIGHT: i32 = 240;
const SQUARE: i32 = 16;
const COMMITS: u32 = 80;
const PERIOD: Duration = Duration::from_millis(100);

static START: AtomicBool = AtomicBool::new(false);
static POKE: AtomicBool = AtomicBool::new(false);

extern "C" fn start(_: libc::c_int) {
    START.store(true, Ordering::Relaxed);
}

extern "C" fn poke(_: libc::c_int) {
    POKE.store(true, Ordering::Relaxed);
}

/// Waits a moment, answering the compositor and a pending SIGUSR2.
fn tick(queue: &mut EventQueue<Client>, client: &mut Client, surface: &WlSurface) {
    std::thread::sleep(Duration::from_millis(50));
    if POKE.swap(false, Ordering::Relaxed) {
        surface.commit();
    }
    queue.roundtrip(client).expect("wait for a signal");
}

#[derive(Default)]
struct Client {
    globals: HashMap<String, (u32, u32)>,
    configured: bool,
    /// By buffer index: the compositor holds it.
    busy: [bool; 2],
}

impl Client {
    fn bind<I: Proxy + 'static>(&self, registry: &WlRegistry, qh: &QueueHandle<Self>, v: u32) -> I
    where
        Self: Dispatch<I, ()>,
    {
        let name = I::interface().name;
        let (global, offered) = self.globals.get(name).copied().unwrap_or((0, 0));
        assert!(offered >= v, "{name} version {v} required");
        registry.bind(global, v, qh, ())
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
        _: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Close = event {
            std::process::exit(0);
        }
    }
}

impl Dispatch<WlBuffer, usize> for Client {
    fn event(
        state: &mut Self,
        _: &WlBuffer,
        event: wl_buffer::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            state.busy[*index] = false;
        }
    }
}

delegate_noop!(Client: WlCompositor);
delegate_noop!(Client: ignore WlSurface);
delegate_noop!(Client: ignore WlShm);
delegate_noop!(Client: WlShmPool);

/// An anonymous file of `len` bytes.
fn memory(len: u64) -> std::fs::File {
    // SAFETY: the name is a NUL-terminated literal; the result is checked.
    let fd = unsafe { libc::memfd_create(c"tuna-small-damage".as_ptr(), libc::MFD_CLOEXEC) };
    assert!(fd >= 0, "memfd_create: {}", std::io::Error::last_os_error());
    // SAFETY: the kernel just returned this descriptor to us.
    let file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    file.set_len(len).expect("size the pool");
    file
}

fn say(line: &str) {
    println!("{line}");
    std::io::stdout().flush().expect("stdout");
}

fn main() {
    let handler: extern "C" fn(libc::c_int) = start;
    // SAFETY: the handler only stores to an atomic.
    unsafe { libc::signal(libc::SIGUSR1, handler as libc::sighandler_t) };
    let handler: extern "C" fn(libc::c_int) = poke;
    // SAFETY: as above.
    unsafe { libc::signal(libc::SIGUSR2, handler as libc::sighandler_t) };

    let connection = Connection::connect_to_env().expect("WAYLAND_DISPLAY");
    let mut queue = connection.new_event_queue();
    let qh = queue.handle();
    let registry = connection.display().get_registry(&qh, ());
    let mut client = Client::default();
    queue.roundtrip(&mut client).expect("globals");
    let compositor: WlCompositor = client.bind(&registry, &qh, 4);
    let wm: XdgWmBase = client.bind(&registry, &qh, 1);
    let shm: WlShm = client.bind(&registry, &qh, 1);
    let surface = compositor.create_surface(&qh, ());
    let xdg_surface = wm.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surface.get_toplevel(&qh, ());
    toplevel.set_title("Tuna small damage".into());
    toplevel.set_app_id("org.tunaos.SmallDamage".into());
    surface.commit();
    while !client.configured {
        queue.blocking_dispatch(&mut client).expect("configure");
    }

    let stride = WIDTH * 4;
    let size = stride * HEIGHT;
    let file = memory(2 * size as u64);
    let grey = 0xff40_4040_u32.to_ne_bytes().repeat((size / 4) as usize);
    let pool = shm.create_pool(file.as_fd(), 2 * size, &qh, ());
    let buffers: Vec<WlBuffer> = (0..2)
        .map(|index| {
            let offset = index as i32 * size;
            file.write_all_at(&grey, offset as u64).expect("fill");
            pool.create_buffer(offset, WIDTH, HEIGHT, stride, Format::Xrgb8888, &qh, index)
        })
        .collect();
    surface.attach(Some(&buffers[0]), 0, 0);
    surface.damage_buffer(0, 0, WIDTH, HEIGHT);
    surface.commit();
    client.busy[0] = true;
    queue.roundtrip(&mut client).expect("map");
    say("READY");
    while !START.load(Ordering::Relaxed) {
        tick(&mut queue, &mut client, &surface);
    }

    let mut next = Instant::now();
    for commit in 1..=COMMITS {
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        next += PERIOD;
        queue.roundtrip(&mut client).expect("releases");
        let index = loop {
            if let Some(index) = client.busy.iter().position(|busy| !busy) {
                break index;
            }
            queue.blocking_dispatch(&mut client).expect("release");
        };
        let shade: u32 = if commit % 2 == 0 {
            0xffff_ffff
        } else {
            0xff00_0000
        };
        let row = shade.to_ne_bytes().repeat(SQUARE as usize);
        for y in 0..SQUARE {
            let offset = index as i32 * size + y * stride;
            file.write_all_at(&row, offset as u64).expect("draw");
        }
        surface.attach(Some(&buffers[index]), 0, 0);
        surface.damage_buffer(0, 0, SQUARE, SQUARE);
        surface.commit();
        client.busy[index] = true;
        queue.roundtrip(&mut client).expect("commit");
        if commit % 10 == 0 {
            say(&format!("FRAMES {commit}"));
        }
    }
    say(&format!("DONE {COMMITS}"));
    loop {
        tick(&mut queue, &mut client, &surface);
    }
}
