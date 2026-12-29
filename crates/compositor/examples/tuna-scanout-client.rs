// SPDX-License-Identifier: GPL-3.0-or-later
//! drm-smoke's D-DIRECT-SCANOUT and D-SCANOUT-TRANCHE client (#1045): a
//! fullscreen window whose buffers the display hardware can read directly.
//!
//! Usage: tuna-scanout-client /dev/dri/cardN [windowed]
//!
//! With `windowed` it is a 400x300 window that never asks for fullscreen:
//! D-OVERLAY-PLANES' client (#3503), whose buffers an overlay plane can read.
//!
//! Its three XRGB8888 LINEAR buffers are dumb buffers of the card itself,
//! passed through linux-dmabuf. Each row is [`PADDING`] pixels longer than
//! it shows, so the kernel's framebuffer pitch tells them from the
//! compositor's own. It hides the pointer, draws a frame for every frame
//! callback and only into buffers the compositor released. SIGUSR1 takes the
//! window out of fullscreen. Where wp_tearing_control_v1 is offered (#2660)
//! it asks for async page flips. Prints `TEARING offered` or `TEARING absent`, `PITCH <bytes>` once its first frame is
//! committed and `FRAMES <n>` every 30 frames.
//!
//! Prints `DMABUF <version>`, the version the compositor offers. From version
//! 4 it asks for its surface's feedback and prints `SCANOUT_TRANCHE on` for
//! every one with a scanout tranche that lists its own buffers' layout, and
//! `SCANOUT_TRANCHE off` for every other.
use std::collections::{HashMap, HashSet};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicBool, Ordering};

use smithay::backend::allocator::Fourcc;
use wayland_client::protocol::{
    wl_buffer::{self, WlBuffer},
    wl_callback::{self, WlCallback},
    wl_compositor::WlCompositor,
    wl_pointer::{self, WlPointer},
    wl_registry::{self, WlRegistry},
    wl_seat::{self, WlSeat},
    wl_surface::WlSurface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{Flags, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_feedback_v1::{
        self as dmabuf_feedback, TrancheFlags, ZwpLinuxDmabufFeedbackV1,
    },
    zwp_linux_dmabuf_v1::{self as linux_dmabuf, ZwpLinuxDmabufV1},
};
use wayland_protocols::wp::tearing_control::v1::client::{
    wp_tearing_control_manager_v1::WpTearingControlManagerV1,
    wp_tearing_control_v1::{PresentationHint, WpTearingControlV1},
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};

/// Pixels at the end of each row that are not shown.
const PADDING: u32 = 64;

/// The buffers' format and modifier.
const LAYOUT: (u32, u64) = (Fourcc::Xrgb8888 as u32, 0);

static WINDOWED: AtomicBool = AtomicBool::new(false);

extern "C" fn leave_fullscreen(_: libc::c_int) {
    WINDOWED.store(true, Ordering::Relaxed);
}

#[derive(Default)]
struct Client {
    globals: HashMap<String, (u32, u32)>,
    formats: HashSet<(u32, u64)>,
    size: Option<(i32, i32)>,
    configured: bool,
    /// The last frame callback arrived.
    frame_done: bool,
    /// By buffer index: the compositor holds it.
    busy: [bool; 3],
    pointer: Option<WlPointer>,
    /// The feedback's format table: 16-byte (format, padding, modifier)
    /// entries.
    format_table: Vec<u8>,
    /// The tranche arriving now is for scanout.
    scanout: bool,
    /// The feedback arriving now has a scanout tranche with [`LAYOUT`].
    scans_out: bool,
}

impl Client {
    fn bind<I: Proxy + 'static>(
        &self,
        registry: &WlRegistry,
        qh: &QueueHandle<Self>,
        version: u32,
    ) -> I
    where
        Self: Dispatch<I, ()>,
    {
        let name = I::interface().name;
        let (global, offered) = self.globals.get(name).copied().unwrap_or((0, 0));
        assert!(offered >= version, "{name} version {version} required");
        registry.bind(global, version, qh, ())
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

impl Dispatch<ZwpLinuxDmabufV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ZwpLinuxDmabufV1,
        event: linux_dmabuf::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let linux_dmabuf::Event::Modifier {
            format,
            modifier_hi,
            modifier_lo,
        } = event
        {
            let modifier = (u64::from(modifier_hi) << 32) | u64::from(modifier_lo);
            state.formats.insert((format, modifier));
        }
    }
}

impl Dispatch<ZwpLinuxDmabufFeedbackV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ZwpLinuxDmabufFeedbackV1,
        event: dmabuf_feedback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            dmabuf_feedback::Event::FormatTable { fd, size } => {
                state.format_table = vec![0; size as usize];
                std::fs::File::from(fd)
                    .read_exact_at(&mut state.format_table, 0)
                    .expect("read the format table");
            }
            dmabuf_feedback::Event::TrancheFlags { flags } => {
                state.scanout = matches!(
                    flags,
                    WEnum::Value(flags) if flags.contains(TrancheFlags::Scanout)
                );
            }
            dmabuf_feedback::Event::TrancheFormats { indices } if state.scanout => {
                let (entries, _) = state.format_table.as_chunks::<16>();
                state.scans_out |= indices.as_chunks::<2>().0.iter().any(|index| {
                    let [a, b, c, d, _, _, _, _, modifier @ ..] =
                        entries[usize::from(u16::from_ne_bytes(*index))];
                    (
                        u32::from_ne_bytes([a, b, c, d]),
                        u64::from_ne_bytes(modifier),
                    ) == LAYOUT
                });
            }
            dmabuf_feedback::Event::Done => {
                let on = std::mem::take(&mut state.scans_out);
                println!("SCANOUT_TRANCHE {}", if on { "on" } else { "off" });
            }
            _ => {}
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

impl Dispatch<WlCallback, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.frame_done = true;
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
        _: &mut Self,
        pointer: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Enter { serial, .. } = event {
            pointer.set_cursor(serial, None, 0, 0);
        }
    }
}

delegate_noop!(Client: WlCompositor);
delegate_noop!(Client: ignore WlSurface);
delegate_noop!(Client: WpTearingControlManagerV1);
delegate_noop!(Client: WpTearingControlV1);
delegate_noop!(Client: ignore ZwpLinuxBufferParamsV1);

/// `struct drm_mode_create_dumb`.
#[repr(C)]
#[derive(Default)]
struct CreateDumb {
    height: u32,
    width: u32,
    bpp: u32,
    flags: u32,
    handle: u32,
    pitch: u32,
    size: u64,
}

/// `struct drm_mode_map_dumb`.
#[repr(C)]
#[derive(Default)]
struct MapDumb {
    handle: u32,
    pad: u32,
    offset: u64,
}

/// `struct drm_prime_handle`.
#[repr(C)]
#[derive(Default)]
struct PrimeHandle {
    handle: u32,
    flags: u32,
    fd: i32,
}

const CREATE_DUMB: u32 = 0xc020_64b2;
const MAP_DUMB: u32 = 0xc010_64b3;
const PRIME_HANDLE_TO_FD: u32 = 0xc00c_642d;

fn ioctl<T>(card: &std::fs::File, request: u32, argument: &mut T, what: &str) {
    // SAFETY: each caller passes the kernel's struct for `request`.
    let result = unsafe { libc::ioctl(card.as_raw_fd(), request as _, argument as *mut T) };
    assert_eq!(result, 0, "{what}: {}", std::io::Error::last_os_error());
}

/// A dumb buffer of `card` filled with `pixel`, and its pitch.
fn dumb_buffer(card: &std::fs::File, width: u32, height: u32, pixel: u32) -> (OwnedFd, u32) {
    let mut create = CreateDumb {
        height,
        width: width + PADDING,
        bpp: 32,
        ..Default::default()
    };
    ioctl(card, CREATE_DUMB, &mut create, "CREATE_DUMB");
    let mut map = MapDumb {
        handle: create.handle,
        ..Default::default()
    };
    ioctl(card, MAP_DUMB, &mut map, "MAP_DUMB");
    let len = create.size as usize;
    // SAFETY: a fresh shared mapping of the buffer just created, unmapped
    // before the function returns; `len` is the kernel's size of it.
    unsafe {
        let mapping = libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            card.as_raw_fd(),
            map.offset as libc::off_t,
        );
        assert_ne!(
            mapping,
            libc::MAP_FAILED,
            "mmap: {}",
            std::io::Error::last_os_error()
        );
        std::slice::from_raw_parts_mut(mapping.cast::<u32>(), len / 4).fill(pixel);
        libc::munmap(mapping, len);
    }
    let mut prime = PrimeHandle {
        handle: create.handle,
        flags: (libc::O_CLOEXEC | libc::O_RDWR) as u32,
        fd: -1,
    };
    ioctl(card, PRIME_HANDLE_TO_FD, &mut prime, "PRIME_HANDLE_TO_FD");
    // SAFETY: the kernel just returned this descriptor to us.
    (unsafe { OwnedFd::from_raw_fd(prime.fd) }, create.pitch)
}

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("the DRM card to allocate on");
    let never_fullscreen = std::env::args().nth(2).as_deref() == Some("windowed");
    let card = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .expect("open the DRM card");
    let handler: extern "C" fn(libc::c_int) = leave_fullscreen;
    // SAFETY: the handler only stores to an atomic.
    unsafe { libc::signal(libc::SIGUSR1, handler as libc::sighandler_t) };

    let connection = Connection::connect_to_env().expect("WAYLAND_DISPLAY");
    let mut queue = connection.new_event_queue();
    let qh = queue.handle();
    let registry = connection.display().get_registry(&qh, ());
    let mut client = Client::default();
    queue.roundtrip(&mut client).expect("globals");
    let compositor: WlCompositor = client.bind(&registry, &qh, 4);
    let wm: XdgWmBase = client.bind(&registry, &qh, 1);
    let dmabuf: ZwpLinuxDmabufV1 = client.bind(&registry, &qh, 3);
    let _seat: WlSeat = client.bind(&registry, &qh, 1);
    let surface = compositor.create_surface(&qh, ());
    // The buffers stay on the version 3 object: later ones list no formats.
    let (_, offered) = client.globals[ZwpLinuxDmabufV1::interface().name];
    println!("DMABUF {offered}");
    if offered >= 4 {
        let feedback: ZwpLinuxDmabufV1 = client.bind(&registry, &qh, 4);
        feedback.get_surface_feedback(&surface, &qh, ());
    }
    let tearing = WpTearingControlManagerV1::interface().name;
    let _tearing = if client.globals.contains_key(tearing) {
        let manager: WpTearingControlManagerV1 = client.bind(&registry, &qh, 1);
        let control = manager.get_tearing_control(&surface, &qh, ());
        control.set_presentation_hint(PresentationHint::Async);
        println!("TEARING offered");
        Some(control)
    } else {
        println!("TEARING absent");
        None
    };
    let xdg_surface = wm.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surface.get_toplevel(&qh, ());
    toplevel.set_title("Tuna direct scanout".into());
    toplevel.set_app_id("org.tunaos.DirectScanout".into());
    if !never_fullscreen {
        toplevel.set_fullscreen(None);
    }
    surface.commit();
    while !client.configured || (!never_fullscreen && client.size.is_none()) {
        queue.blocking_dispatch(&mut client).expect("configure");
    }
    let (format, modifier) = LAYOUT;
    assert!(
        client.formats.contains(&(format, modifier)),
        "XRGB8888 LINEAR is not advertised: {:x?}",
        client.formats
    );

    let (width, height) = if never_fullscreen {
        (400, 300)
    } else {
        client.size.expect("configured size")
    };
    let mut pitch = 0;
    let buffers: Vec<WlBuffer> = [0x00c0_2060, 0x0020_c060, 0x0020_60c0]
        .into_iter()
        .enumerate()
        .map(|(index, pixel)| {
            let (fd, stride) = dumb_buffer(&card, width as u32, height as u32, pixel);
            pitch = stride;
            let params = dmabuf.create_params(&qh, ());
            params.add(
                fd.as_fd(),
                0,
                0,
                stride,
                (modifier >> 32) as u32,
                modifier as u32,
            );
            params.create_immed(width, height, format, Flags::empty(), &qh, index)
        })
        .collect();

    let mut frames = 0u32;
    let mut windowed = false;
    client.frame_done = true;
    loop {
        let free = client.busy.iter().position(|busy| !busy);
        if let Some(index) = free.filter(|_| client.frame_done) {
            if !windowed && WINDOWED.load(Ordering::Relaxed) {
                windowed = true;
                toplevel.unset_fullscreen();
            }
            client.frame_done = false;
            client.busy[index] = true;
            surface.frame(&qh, ());
            surface.attach(Some(&buffers[index]), 0, 0);
            surface.damage_buffer(0, 0, width, height);
            surface.commit();
            frames += 1;
            if frames == 1 {
                println!("PITCH {pitch}");
            }
            if frames.is_multiple_of(30) {
                println!("FRAMES {frames}");
            }
        }
        queue.blocking_dispatch(&mut client).expect("dispatch");
    }
}
