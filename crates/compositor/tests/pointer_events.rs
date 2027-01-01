//! Pointer event framing and scrolling, as GTK4 clients need them.
//!
//! wl_seat v5+ clients act on pointer events only at a frame boundary:
//! without wl_pointer.frame, GTK4 silently drops clicks (found while
//! bringing up the GTK shell, ADR 0006). And outside scroll mode the
//! wheel must scroll the client under the pointer, as in GNOME. A real
//! client asserts both. Conventions follow `windows.rs`.

use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::time::Instant;

use smithay::input::pointer::CursorIcon;
use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};
use smithay::utils::{Logical, Point};
use tuna_compositor::a11y_keyboard::Under;
use tuna_compositor::cursor::Pointer;
use tuna_compositor::motion_coalesce::MotionCoalescer;
use tuna_compositor::windows::{
    AxisStop, ManagerInput, ScrollSource, WindowManager, WHEEL_STEP_PX,
};
use tuna_compositor::TestCompositor;
use wayland_client::{
    protocol::{
        wl_buffer::WlBuffer,
        wl_callback::WlCallback,
        wl_compositor::WlCompositor,
        wl_data_device::WlDataDevice,
        wl_data_device_manager::WlDataDeviceManager,
        wl_data_offer::WlDataOffer,
        wl_display::WlDisplay,
        wl_keyboard::{Event as KeyEvent, WlKeyboard},
        wl_output::WlOutput,
        wl_pointer::{Event as PointerEvent, WlPointer},
        wl_registry::WlRegistry,
        wl_seat::WlSeat,
        wl_shm::WlShm,
        wl_shm_pool::WlShmPool,
        wl_subcompositor::WlSubcompositor,
        wl_subsurface::WlSubsurface,
        wl_surface::WlSurface,
    },
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1::ExtSessionLockManagerV1,
    ext_session_lock_surface_v1::ExtSessionLockSurfaceV1, ext_session_lock_v1::ExtSessionLockV1,
};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use wayland_protocols::xdg::shell::client::{
    xdg_popup::{Event as PopupEvent, XdgPopup},
    xdg_positioner::XdgPositioner,
    xdg_surface::XdgSurface,
    xdg_toplevel::XdgToplevel,
    xdg_wm_base::XdgWmBase,
};

const PUMP_ROUNDS: usize = 200;
const BTN_LEFT: u32 = 0x110;

/// One wl_pointer event as the client saw it, in arrival order.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Wire {
    Enter(f64, f64),
    Motion(f64, f64),
    Button(bool),
    Frame,
}

#[derive(Default)]
struct Client {
    compositor: Option<WlCompositor>,
    seat: Option<WlSeat>,
    xdg_base: Option<XdgWmBase>,
    shm: Option<WlShm>,
    subcompositor: Option<WlSubcompositor>,
    cursor_shape_manager: Option<WpCursorShapeManagerV1>,
    data_device_manager: Option<WlDataDeviceManager>,
    /// Only the shell's connection is offered it.
    lock_manager: Option<ExtSessionLockManagerV1>,
    output: Option<WlOutput>,
    /// Serial of the latest button press.
    press_serial: u32,
    keyboard: Option<WlKeyboard>,
    pointer: Option<WlPointer>,
    synced: bool,
    popup_configure: Option<(i32, i32, i32, i32)>,
    popup_done: bool,
    /// Surface ids the pointer entered, in order.
    pointer_entered: Vec<u32>,
    /// Serial of the latest wl_pointer.enter.
    enter_serial: u32,
    /// Pointer button presses delivered (any surface).
    presses: u32,
    releases: u32,
    restore_cursor_on_input: Option<CursorRestore>,
    restored_cursor_serial: Option<u32>,
    /// Surface ids keyboard focus entered, in order.
    keyboard_entered: Vec<u32>,
    /// wl_pointer.frame events received.
    frames: u32,
    /// (axis, value) for every wl_pointer.axis, vertical = 0.
    axes: Vec<(u32, f64)>,
    /// v120 values for every wl_pointer.axis_value120.
    v120: Vec<i32>,
    /// The axis of every wl_pointer.axis_stop, vertical = 0.
    stops: Vec<u32>,
    /// Every wl_pointer.axis_source, wheel = 0, finger = 1, continuous = 2.
    sources: Vec<u32>,
    /// (axis, direction) for every wl_pointer.axis_relative_direction,
    /// identical = 0, inverted = 1.
    directions: Vec<(u32, u32)>,
    /// Motion, button and frame events, in order.
    wire: Vec<Wire>,
    /// The timestamp of every wl_pointer.motion, in order.
    motion_times: Vec<u32>,
}

enum CursorRestore {
    Surface(WlSurface),
    Shape(WpCursorShapeDeviceV1, Shape),
}

impl Client {
    fn ready(&self) -> bool {
        self.compositor.is_some()
            && self.xdg_base.is_some()
            && self.shm.is_some()
            && self.subcompositor.is_some()
            && self.cursor_shape_manager.is_some()
            && self.keyboard.is_some()
            && self.pointer.is_some()
    }

    fn restore_cursor(&mut self, pointer: &WlPointer) {
        if let Some(restore) = self.restore_cursor_on_input.take() {
            // Model a player restoring its idle-hidden cursor on input.
            let serial = self.enter_serial;
            match restore {
                CursorRestore::Surface(surface) => pointer.set_cursor(serial, Some(&surface), 0, 0),
                CursorRestore::Shape(device, shape) => device.set_shape(serial, shape),
            }
            self.restored_cursor_serial = Some(serial);
        }
    }
}

impl Dispatch<WlRegistry, ()> for Client {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: <WlRegistry as Proxy>::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wayland_client::protocol::wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind(name, version.min(6), qh, ()));
                }
                "wl_shm" => state.shm = Some(registry.bind(name, version.min(1), qh, ())),
                "wl_subcompositor" => {
                    state.subcompositor = Some(registry.bind(name, 1, qh, ()));
                }
                "wl_seat" => {
                    let seat: WlSeat = registry.bind(name, version, qh, ());
                    state.keyboard = Some(seat.get_keyboard(qh, ()));
                    state.pointer = Some(seat.get_pointer(qh, ()));
                    state.seat = Some(seat);
                }
                "xdg_wm_base" => {
                    state.xdg_base = Some(registry.bind(name, version.min(7), qh, ()));
                }
                "wp_cursor_shape_manager_v1" => {
                    state.cursor_shape_manager = Some(registry.bind(name, version.min(2), qh, ()));
                }
                "wl_data_device_manager" => {
                    state.data_device_manager = Some(registry.bind(name, version.min(3), qh, ()));
                }
                "ext_session_lock_manager_v1" => {
                    state.lock_manager = Some(registry.bind(name, 1, qh, ()));
                }
                "wl_output" => state.output = Some(registry.bind(name, version.min(4), qh, ())),
                _ => {}
            }
        }
    }
}

wayland_client::delegate_noop!(Client: ignore WlDataDeviceManager);
wayland_client::delegate_noop!(Client: ignore WlDataOffer);
wayland_client::delegate_noop!(Client: ignore WlOutput);
wayland_client::delegate_noop!(Client: ignore ExtSessionLockManagerV1);
wayland_client::delegate_noop!(Client: ignore ExtSessionLockV1);
wayland_client::delegate_noop!(Client: ignore ExtSessionLockSurfaceV1);

impl Dispatch<WlDataDevice, ()> for Client {
    fn event(
        _: &mut Self,
        _: &WlDataDevice,
        _: <WlDataDevice as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    wayland_client::event_created_child!(Client, WlDataDevice, [
        wayland_client::protocol::wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl Dispatch<WlCallback, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: <WlCallback as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_client::protocol::wl_callback::Event::Done { .. } = event {
            state.synced = true;
        }
    }
}

impl Dispatch<XdgWmBase, ()> for Client {
    fn event(
        _: &mut Self,
        base: &XdgWmBase,
        event: <XdgWmBase as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_protocols::xdg::shell::client::xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

/// Each xdg_surface carries its wl_surface so the configure ack can
/// commit the right one.
impl Dispatch<XdgSurface, WlSurface> for Client {
    fn event(
        _: &mut Self,
        xdg_surface: &XdgSurface,
        event: <XdgSurface as Proxy>::Event,
        surface: &WlSurface,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_protocols::xdg::shell::client::xdg_surface::Event::Configure { serial } =
            event
        {
            xdg_surface.ack_configure(serial);
            surface.commit();
        }
    }
}

impl Dispatch<XdgPopup, ()> for Client {
    fn event(
        state: &mut Self,
        _: &XdgPopup,
        event: <XdgPopup as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            PopupEvent::Configure {
                x,
                y,
                width,
                height,
            } => state.popup_configure = Some((x, y, width, height)),
            PopupEvent::PopupDone => state.popup_done = true,
            _ => {}
        }
    }
}

impl Dispatch<WlPointer, ()> for Client {
    fn event(
        state: &mut Self,
        pointer: &WlPointer,
        event: <WlPointer as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            PointerEvent::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
                ..
            } => {
                state.enter_serial = serial;
                state.pointer_entered.push(surface.id().protocol_id());
                state.wire.push(Wire::Enter(surface_x, surface_y));
                state.restore_cursor(pointer);
            }
            PointerEvent::Frame => {
                state.frames += 1;
                state.wire.push(Wire::Frame);
            }
            PointerEvent::Motion {
                time,
                surface_x,
                surface_y,
            } => {
                state.motion_times.push(time);
                state.wire.push(Wire::Motion(surface_x, surface_y));
                state.restore_cursor(pointer);
            }
            PointerEvent::Axis { axis, value, .. } => {
                let axis = match axis {
                    wayland_client::WEnum::Value(a) => a as u32,
                    wayland_client::WEnum::Unknown(a) => a,
                };
                state.axes.push((axis, value));
            }
            PointerEvent::AxisValue120 { value120, .. } => state.v120.push(value120),
            PointerEvent::AxisStop { axis, .. } => state.stops.push(match axis {
                wayland_client::WEnum::Value(a) => a as u32,
                wayland_client::WEnum::Unknown(a) => a,
            }),
            PointerEvent::AxisSource { axis_source } => state.sources.push(match axis_source {
                wayland_client::WEnum::Value(s) => s as u32,
                wayland_client::WEnum::Unknown(s) => s,
            }),
            PointerEvent::AxisRelativeDirection { axis, direction } => {
                let axis = match axis {
                    wayland_client::WEnum::Value(a) => a as u32,
                    wayland_client::WEnum::Unknown(a) => a,
                };
                let direction = match direction {
                    wayland_client::WEnum::Value(d) => d as u32,
                    wayland_client::WEnum::Unknown(d) => d,
                };
                state.directions.push((axis, direction));
            }
            PointerEvent::Button {
                serial,
                state: wayland_client::WEnum::Value(s),
                ..
            } => {
                let pressed = s == wayland_client::protocol::wl_pointer::ButtonState::Pressed;
                state.wire.push(Wire::Button(pressed));
                if pressed {
                    state.press_serial = serial;
                    state.presses += 1;
                } else {
                    state.releases += 1;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlKeyboard, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: <WlKeyboard as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let KeyEvent::Enter { surface, .. } = event {
            state.keyboard_entered.push(surface.id().protocol_id());
        }
    }
}

macro_rules! empty_dispatch {
    ($iface:ty) => {
        impl Dispatch<$iface, ()> for Client {
            fn event(
                _: &mut Self,
                _: &$iface,
                _: <$iface as Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }
    };
}
empty_dispatch!(WlDisplay);
empty_dispatch!(WlCompositor);
empty_dispatch!(WlSurface);
empty_dispatch!(WlShm);
empty_dispatch!(wayland_client::protocol::wl_shm_pool::WlShmPool);
empty_dispatch!(wayland_client::protocol::wl_buffer::WlBuffer);
empty_dispatch!(WlSubcompositor);
empty_dispatch!(WlSubsurface);
empty_dispatch!(WpCursorShapeDeviceV1);
empty_dispatch!(WpCursorShapeManagerV1);
empty_dispatch!(WlSeat);
empty_dispatch!(XdgToplevel);
empty_dispatch!(XdgPositioner);

struct Fixture {
    comp: TestCompositor,
    manager: WindowManager,
    conn: Connection,
    queue: EventQueue<Client>,
    client: Client,
    _toplevel_surface: WlSurface,
    _toplevel_xdg: XdgSurface,
    window_origin: Point<i32, Logical>,
}

fn pump(f: &mut Fixture, done: impl Fn(&Client) -> bool) {
    for _ in 0..PUMP_ROUNDS {
        f.queue.flush().unwrap();
        f.comp.pump();
        f.manager.reconcile(&mut f.comp.state);
        f.comp.pump();
        if let Some(guard) = f.queue.prepare_read() {
            guard.read().unwrap();
        }
        f.queue.dispatch_pending(&mut f.client).unwrap();
        if done(&f.client) {
            return;
        }
    }
    panic!("pump budget exhausted");
}

fn sync(f: &mut Fixture) {
    let qh = f.queue.handle();
    f.client.synced = false;
    f.conn.display().sync(&qh, ());
    pump(f, |c| c.synced);
}

fn fixture() -> Fixture {
    fixture_with(|comp, server| {
        comp.add_client(server);
    })
}

fn fixture_with(admit: fn(&mut TestCompositor, UnixStream)) -> Fixture {
    let mut comp = TestCompositor::new();
    let manager = comp.window_manager();
    let (server, client_stream) = UnixStream::pair().unwrap();
    admit(&mut comp, server);
    let conn = Connection::from_socket(client_stream).unwrap();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut client = Client::default();
    conn.display().get_registry(&qh, ());
    for _ in 0..PUMP_ROUNDS {
        queue.flush().unwrap();
        comp.pump();
        if let Some(guard) = queue.prepare_read() {
            guard.read().unwrap();
        }
        queue.dispatch_pending(&mut client).unwrap();
        if client.ready() {
            break;
        }
    }
    assert!(client.ready());
    let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
    let xdg = client
        .xdg_base
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, surface.clone());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_title("menu-host".into());
    surface.commit();
    let mut f = Fixture {
        comp,
        manager,
        conn,
        queue,
        client,
        _toplevel_surface: surface,
        _toplevel_xdg: xdg,
        window_origin: (0, 0).into(),
    };
    sync(&mut f);
    sync(&mut f);
    let (_, geometry) = f.manager.visible_windows()[0].clone();
    f.window_origin = geometry.loc;
    f
}

fn inside(f: &Fixture) -> Point<f64, Logical> {
    (f.window_origin + Point::from((20, 20))).to_f64()
}

fn cursor_surface(f: &Fixture) -> (WlSurface, WlShmPool, WlBuffer) {
    let qh = f.queue.handle();
    let surface = f
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&[0xff; 16 * 16 * 4]).unwrap();
    let pool = f
        .client
        .shm
        .as_ref()
        .unwrap()
        .create_pool(file.as_fd(), 16 * 16 * 4, &qh, ());
    let buffer = pool.create_buffer(
        0,
        16,
        16,
        16 * 4,
        wayland_client::protocol::wl_shm::Format::Argb8888,
        &qh,
        (),
    );
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    (surface, pool, buffer)
}

fn cursor_shape_device(f: &Fixture) -> WpCursorShapeDeviceV1 {
    f.client.cursor_shape_manager.as_ref().unwrap().get_pointer(
        f.client.pointer.as_ref().unwrap(),
        &f.queue.handle(),
        (),
    )
}

/// Motions the compositor sends by itself share the input events' clock
/// (CLOCK_MONOTONIC, as the backends stamp them), so a client never sees
/// time go backwards on its seat (#3241).
#[test]
fn a_redelivered_pointer_keeps_the_input_clock() {
    fn now(f: &Fixture) -> u32 {
        std::time::Duration::from(f.comp.state.presentation_now()).as_millis() as u32
    }
    let mut f = fixture();
    let at = inside(&f);
    let time = now(&f);
    f.manager.pointer_motion(&mut f.comp.state, at, time);
    sync(&mut f);
    // Unlock hands the pointer back on the next reconcile.
    f.manager.unlock_input(&mut f.comp.state);
    sync(&mut f);
    let time = now(&f);
    f.manager
        .pointer_motion(&mut f.comp.state, at + Point::from((1.0, 0.0)), time);
    sync(&mut f);
    let times = &f.client.motion_times;
    assert!(times.len() >= 2, "the pointer was re-delivered: {times:?}");
    assert!(times.is_sorted(), "time went backwards: {times:?}");
}

/// A client that creates its wl_pointer once the pointer already rests on
/// its window is told so, as Mutter and wlroots do: without the enter, its
/// first clicks landed on no surface until the pointer left and came back.
#[test]
fn a_pointer_created_under_a_resting_pointer_gets_its_enter() {
    let mut f = fixture();
    let seat = f.client.seat.clone().unwrap();
    let qh = f.queue.handle();
    let _before = seat.get_pointer(&qh, ());
    sync(&mut f);
    assert!(f.client.pointer_entered.is_empty(), "nothing is entered");

    let at = inside(&f);
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    sync(&mut f);
    let serial = f.client.enter_serial;
    f.client.pointer_entered.clear();
    f.client.wire.clear();
    let _late = seat.get_pointer(&qh, ());
    sync(&mut f);
    assert_eq!(
        f.client.pointer_entered,
        [f._toplevel_surface.id().protocol_id()]
    );
    assert_eq!(f.client.enter_serial, serial, "the focus did not change");
    assert!(
        matches!(f.client.wire[..], [Wire::Enter(x, y), Wire::Frame] if (x, y) == (20.0, 20.0)),
        "{:?}",
        f.client.wire
    );
}

#[test]
fn motion_and_buttons_end_with_a_pointer_frame() {
    let mut f = fixture();
    let at = inside(&f);
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    sync(&mut f);
    let after_motion = f.client.frames;
    assert!(after_motion >= 1, "motion is framed");
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 2);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 3);
    sync(&mut f);
    assert_eq!(f.client.presses, 1);
    assert_eq!(f.client.releases, 1);
    assert!(
        f.client.frames >= after_motion + 2,
        "press and release each framed"
    );
}

fn scroll(horizontal: f64, vertical: f64, source: ScrollSource, time: u32) -> ManagerInput {
    ManagerInput::Axis {
        horizontal,
        vertical,
        source,
        inverted: false,
        stop: AxisStop::NONE,
        time,
    }
}

/// One detent is value120 120 and Mutter 51's 10 px
/// (`meta_seat_impl_notify_discrete_scroll_in_impl`: v120 / 12), not
/// libinput's 15 degree angle.
#[test]
fn wheel_scrolls_the_client_under_the_pointer() {
    let mut f = fixture();
    let at = inside(&f);
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    // One notch down: v120 = 120.
    f.manager.on_input(
        &mut f.comp.state,
        scroll(0.0, 120.0, ScrollSource::Wheel, 2),
    );
    sync(&mut f);
    assert_eq!(WHEEL_STEP_PX, 10.0, "Mutter's DISCRETE_SCROLL_STEP");
    assert_eq!(f.client.axes, vec![(0, 10.0)], "vertical, one step");
    assert_eq!(f.client.v120, vec![120]);
    assert_eq!(f.client.sources, vec![0], "a wheel");
}

/// A high-resolution wheel's quarter detent is still a wheel: value120
/// 30 and a quarter of Mutter's step, not 30 px of finger scrolling.
#[test]
fn a_high_resolution_wheel_fraction_is_a_wheel_step() {
    let mut f = fixture();
    let at = inside(&f);
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    f.manager
        .on_input(&mut f.comp.state, scroll(0.0, 30.0, ScrollSource::Wheel, 2));
    f.manager.on_input(
        &mut f.comp.state,
        scroll(-15.0, 0.0, ScrollSource::Wheel, 3),
    );
    sync(&mut f);
    assert_eq!(f.client.axes, vec![(0, 2.5), (1, -1.25)]);
    assert_eq!(f.client.v120, vec![30, -15]);
    assert_eq!(f.client.sources, vec![0, 0], "both are wheel scrolls");
    assert!(f.client.stops.is_empty(), "a wheel never stops");
}

/// A finger distance that happens to be a multiple of 120 stays a
/// finger distance: the source, not the value, says what it is.
#[test]
fn a_finger_scroll_of_120_px_is_not_a_wheel_detent() {
    let mut f = fixture();
    let at = inside(&f);
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    f.manager.on_input(
        &mut f.comp.state,
        scroll(0.0, 120.0, ScrollSource::Finger, 2),
    );
    f.manager.on_input(
        &mut f.comp.state,
        scroll(0.0, 4.0, ScrollSource::Continuous, 3),
    );
    sync(&mut f);
    assert_eq!(f.client.axes, vec![(0, 120.0), (0, 4.0)]);
    assert!(f.client.v120.is_empty());
    assert_eq!(f.client.sources, vec![1, 2], "finger, then continuous");
}

/// Natural scrolling is sent as Mutter sends it: the device's inverted
/// direction as `wl_pointer.axis_relative_direction`, which GTK's
/// physical-direction scroll controllers (sliders) read.
#[test]
fn natural_scrolling_is_an_inverted_relative_direction() {
    let mut f = fixture();
    let at = inside(&f);
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    f.manager.on_input(
        &mut f.comp.state,
        ManagerInput::Axis {
            horizontal: 0.0,
            vertical: -6.5,
            source: ScrollSource::Finger,
            inverted: true,
            stop: AxisStop::NONE,
            time: 2,
        },
    );
    f.manager.on_input(
        &mut f.comp.state,
        scroll(0.0, 120.0, ScrollSource::Wheel, 3),
    );
    sync(&mut f);
    assert_eq!(
        f.client.directions,
        vec![(0, 1), (0, 0)],
        "the natural touchpad inverted, the mouse identical"
    );
}

#[test]
fn touchpad_scroll_is_continuous() {
    let mut f = fixture();
    let at = inside(&f);
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    f.manager
        .on_input(&mut f.comp.state, scroll(3.5, 0.0, ScrollSource::Finger, 2));
    sync(&mut f);
    assert_eq!(f.client.axes, vec![(1, 3.5)], "horizontal, pixel distance");
    assert!(f.client.v120.is_empty(), "no discrete steps for touchpads");
    assert!(f.client.stops.is_empty(), "a moving axis has not stopped");
}

/// libinput ends a finger scroll with a zero: Mutter sends it on as
/// `wl_pointer.axis_stop` in its own frame (meta-wayland-pointer.c
/// 927-967), which GTK turns into the stop that ends a touchpad scroll
/// (kinetic scrolling, the unlock dialog's `ScrollGesture`).
#[test]
fn a_finished_finger_scroll_sends_axis_stop() {
    let mut f = fixture();
    let at = inside(&f);
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    f.manager
        .on_input(&mut f.comp.state, scroll(0.0, 7.0, ScrollSource::Finger, 2));
    sync(&mut f);
    let frames = f.client.frames;
    f.manager.on_input(
        &mut f.comp.state,
        ManagerInput::Axis {
            horizontal: 0.0,
            vertical: 0.0,
            source: ScrollSource::Finger,
            inverted: false,
            stop: AxisStop {
                horizontal: false,
                vertical: true,
            },
            time: 3,
        },
    );
    sync(&mut f);
    assert_eq!(f.client.axes, vec![(0, 7.0)], "the stop carries no value");
    assert_eq!(f.client.stops, vec![0], "the vertical axis stopped");
    assert_eq!(
        f.client.sources,
        vec![1, 1],
        "both frames are finger scrolls"
    );
    assert_eq!(f.client.frames, frames + 1, "the stop is its own frame");
    // A zero with no stop (a wheel's idle axis) still sends nothing.
    f.manager
        .on_input(&mut f.comp.state, scroll(0.0, 0.0, ScrollSource::Wheel, 4));
    sync(&mut f);
    assert_eq!(f.client.frames, frames + 1);
    assert_eq!(f.client.stops, vec![0]);
}

/// What the runtime does with backend input (`runtime/motion.rs`):
/// motion waits in the coalescer; anything else first delivers it.
fn feed(f: &mut Fixture, queue: &mut MotionCoalescer, input: ManagerInput) {
    if let Some(input) = queue.absorb(input) {
        frame(f, queue);
        f.manager.on_input(&mut f.comp.state, input);
    }
}

/// The output frame: pending motion reaches the window manager.
fn frame(f: &mut Fixture, queue: &mut MotionCoalescer) {
    for input in queue.take(Instant::now()).into_iter().flatten() {
        f.manager.on_input(&mut f.comp.state, input);
    }
}

/// Focus the window with one delivered motion; returns the pointer's
/// surface-local position there, and clears the wire log.
fn focused(f: &mut Fixture, queue: &mut MotionCoalescer) -> (f64, f64) {
    let at = inside(f);
    feed(f, queue, ManagerInput::Motion { pos: at, time: 1 });
    frame(f, queue);
    sync(f);
    let Some(&(Wire::Enter(x, y) | Wire::Motion(x, y))) = f
        .client
        .wire
        .iter()
        .rev()
        .find(|event| matches!(event, Wire::Enter(..) | Wire::Motion(..)))
    else {
        panic!(
            "the focusing motion reached the client: {:?}",
            f.client.wire
        );
    };
    f.client.wire.clear();
    (x, y)
}

/// Mutter's stage folds a frame's consecutive motions into one
/// (clutter-stage.c, _clutter_stage_process_queued_events): a flood
/// within one frame reaches the client as one motion at the final
/// position and one frame.
#[test]
fn motions_within_one_frame_reach_the_client_once_at_the_final_position() {
    let mut f = fixture();
    let mut queue = MotionCoalescer::new();
    let (x, y) = focused(&mut f, &mut queue);
    let at = inside(&f);
    for i in 1..=200u32 {
        let step = f64::from(i % 37);
        feed(
            &mut f,
            &mut queue,
            ManagerInput::Motion {
                pos: at + Point::from((step, step / 2.0)),
                time: 1 + i,
            },
        );
    }
    let last = f64::from(200 % 37);
    sync(&mut f);
    assert_eq!(f.client.wire, [], "nothing is sent before the frame");
    frame(&mut f, &mut queue);
    sync(&mut f);
    assert_eq!(
        f.client.wire,
        [Wire::Motion(x + last, y + last / 2.0), Wire::Frame]
    );
}

/// A button ends the motion run: the motion before it is delivered
/// first and the press lands where that motion left the pointer; the
/// motion after it waits for the frame.
#[test]
fn a_button_is_delivered_after_the_motion_before_it_and_at_its_position() {
    let mut f = fixture();
    let mut queue = MotionCoalescer::new();
    let (x, y) = focused(&mut f, &mut queue);
    let at = inside(&f);
    let motion = |dx: f64, dy: f64, time| ManagerInput::Motion {
        pos: at + Point::from((dx, dy)),
        time,
    };
    feed(&mut f, &mut queue, motion(3.0, 4.0, 2));
    feed(&mut f, &mut queue, motion(5.0, 6.0, 3));
    feed(
        &mut f,
        &mut queue,
        ManagerInput::Button {
            button: BTN_LEFT,
            pressed: true,
            time: 4,
        },
    );
    feed(&mut f, &mut queue, motion(9.0, 10.0, 5));
    sync(&mut f);
    // The press may refresh the pointer's focus (a re-sent motion at
    // the same spot); what matters is order and position.
    let wire = f.client.wire.clone();
    assert_eq!(
        wire[..2],
        [Wire::Motion(x + 5.0, y + 6.0), Wire::Frame],
        "the motion before the press arrives first: {wire:?}"
    );
    assert_eq!(
        wire[wire.len() - 2..],
        [Wire::Button(true), Wire::Frame],
        "then the press, and nothing of the later motion: {wire:?}"
    );
    assert!(
        wire.iter()
            .all(|event| !matches!(event, Wire::Motion(..)) || *event == wire[0]),
        "every motion before the press is at the press position: {wire:?}"
    );
    assert_eq!(f.manager.pointer_pos(), at + Point::from((5.0, 6.0)));
    frame(&mut f, &mut queue);
    sync(&mut f);
    assert_eq!(
        f.client.wire[wire.len()..],
        [Wire::Motion(x + 9.0, y + 10.0), Wire::Frame],
        "the later motion arrives at the frame"
    );
}

/// A player hides the cursor over its window (#1895).
fn hide_cursor(f: &mut Fixture) {
    f.client
        .pointer
        .as_ref()
        .unwrap()
        .set_cursor(f.client.enter_serial, None, 0, 0);
    sync(f);
}

#[test]
fn a_hidden_cursor_request_is_honoured_while_the_client_has_focus() {
    let mut f = fixture();
    let at = inside(&f);
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    sync(&mut f);
    hide_cursor(&mut f);
    assert_eq!(f.comp.resolved_cursor(), Pointer::Hidden);
}

#[test]
fn a_hidden_cursor_does_not_outlive_leaving_and_reentering_the_window() {
    let mut f = fixture();
    let at = inside(&f);
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    sync(&mut f);
    hide_cursor(&mut f);
    // Out of every window: the focus ends.
    let away: Point<f64, Logical> = (f.window_origin + Point::from((-5, -5))).to_f64();
    f.manager.pointer_motion(&mut f.comp.state, away, 2);
    sync(&mut f);
    assert!(!f.comp.state.pointer_focused(), "pointer left the window");
    // Back in, before the client has answered the new enter.
    f.manager.pointer_motion(&mut f.comp.state, at, 3);
    assert!(f.comp.state.pointer_focused());
    assert!(matches!(
        f.comp.resolved_cursor(),
        Pointer::Named(..) | Pointer::Surface(_)
    ));
}

#[test]
fn a_client_cursor_change_from_hidden_replaces_the_hidden_request() {
    let mut f = fixture();
    let at = inside(&f);
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    sync(&mut f);
    hide_cursor(&mut f);
    assert_eq!(f.comp.resolved_cursor(), Pointer::Hidden);
    // The runtime's tick redraws on any client request (`arrived`), so
    // what the next frame reads must already differ from Hidden.
    let (image, _pool, _buffer) = cursor_surface(&f);
    sync(&mut f);
    f.client
        .pointer
        .as_ref()
        .unwrap()
        .set_cursor(f.client.enter_serial, Some(&image), 0, 0);
    sync(&mut f);
    assert!(matches!(f.comp.resolved_cursor(), Pointer::Surface(_)));
}

#[test]
fn a_hidden_cursor_is_restored_by_same_surface_motion_client_request() {
    let mut f = fixture();
    let (image, _pool, _buffer) = cursor_surface(&f);
    sync(&mut f);
    let at = inside(&f);
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    sync(&mut f);
    hide_cursor(&mut f);
    f.client.restore_cursor_on_input = Some(CursorRestore::Surface(image));
    f.manager
        .pointer_motion(&mut f.comp.state, at + Point::from((1.0, 1.0)), 2);
    sync(&mut f);
    sync(&mut f);

    assert_eq!(f.client.restored_cursor_serial, Some(f.client.enter_serial));
    assert!(matches!(f.comp.resolved_cursor(), Pointer::Surface(_)));
}

#[test]
fn a_hidden_cursor_is_restored_by_motion_with_cursor_shape() {
    let mut f = fixture();
    let at = inside(&f);
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    sync(&mut f);
    hide_cursor(&mut f);
    f.client.restore_cursor_on_input = Some(CursorRestore::Shape(
        cursor_shape_device(&f),
        Shape::Crosshair,
    ));
    f.manager
        .pointer_motion(&mut f.comp.state, at + Point::from((1.0, 1.0)), 2);
    sync(&mut f);
    sync(&mut f);

    assert_eq!(f.client.restored_cursor_serial, Some(f.client.enter_serial));
    assert_eq!(
        f.comp.resolved_cursor(),
        Pointer::Named(CursorIcon::Crosshair, "client")
    );
}

#[test]
fn a_video_subsurface_parent_restores_cursor_from_motion_enter() {
    let mut f = fixture();
    let qh = f.queue.handle();
    let child = f
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let subsurface = f.client.subcompositor.as_ref().unwrap().get_subsurface(
        &child,
        &f._toplevel_surface,
        &qh,
        (),
    );
    subsurface.set_position(20, 20);
    let parent_file = tempfile::tempfile().unwrap();
    parent_file.set_len(320 * 200 * 4).unwrap();
    let parent_pool =
        f.client
            .shm
            .as_ref()
            .unwrap()
            .create_pool(parent_file.as_fd(), 320 * 200 * 4, &qh, ());
    let parent_buffer = parent_pool.create_buffer(
        0,
        320,
        200,
        320 * 4,
        wayland_client::protocol::wl_shm::Format::Argb8888,
        &qh,
        (),
    );
    let file = tempfile::tempfile().unwrap();
    file.set_len(100 * 50 * 4).unwrap();
    let pool = f
        .client
        .shm
        .as_ref()
        .unwrap()
        .create_pool(file.as_fd(), 100 * 50 * 4, &qh, ());
    let buffer = pool.create_buffer(
        0,
        100,
        50,
        100 * 4,
        wayland_client::protocol::wl_shm::Format::Argb8888,
        &qh,
        (),
    );
    child.attach(Some(&buffer), 0, 0);
    child.commit();
    f._toplevel_surface.attach(Some(&parent_buffer), 0, 0);
    f._toplevel_surface.commit();
    sync(&mut f);
    sync(&mut f);

    let child_at = f.window_origin + Point::from((30, 30));
    f.manager
        .pointer_motion(&mut f.comp.state, child_at.to_f64(), 1);
    sync(&mut f);
    assert_eq!(
        f.client.pointer_entered.last().copied(),
        Some(child.id().protocol_id())
    );
    hide_cursor(&mut f);
    assert_eq!(f.comp.resolved_cursor(), Pointer::Hidden);
    let child_enter_serial = f.client.enter_serial;
    f.client.restore_cursor_on_input = Some(CursorRestore::Shape(
        cursor_shape_device(&f),
        Shape::Crosshair,
    ));

    let parent_at = f.window_origin + Point::from((30, 90));
    f.manager
        .pointer_motion(&mut f.comp.state, parent_at.to_f64(), 2);
    sync(&mut f);
    assert_eq!(
        f.client.pointer_entered.last().copied(),
        Some(f._toplevel_surface.id().protocol_id())
    );
    assert_ne!(
        f.client.enter_serial, child_enter_serial,
        "crossing to the parent sends a new enter serial"
    );
    let parent_enter_serial = f.client.enter_serial;
    sync(&mut f);
    sync(&mut f);
    assert_eq!(
        f.client.restored_cursor_serial,
        Some(parent_enter_serial),
        "the client restores with the latest enter serial"
    );
    assert_eq!(
        f.comp.resolved_cursor(),
        Pointer::Named(CursorIcon::Crosshair, "client")
    );
}

/// Mouse review (`PointerLocator`): the client under the pointer with its
/// surface-local point, truncated as Mutter's is, and nothing otherwise.
#[test]
fn pointer_locator_describes_the_client_surface_under_the_pointer() {
    // The shell client is the one fixture whose peer process is pinned.
    let mut f = fixture_with(|comp, server| {
        comp.add_shell_client(server);
    });
    let pos = inside(&f) + Point::from((0.75, 0.5));
    f.manager.pointer_motion(&mut f.comp.state, pos, 1);
    let under = Under::Client {
        pid: Some(std::process::id()),
        x: 20.0,
        y: 20.0,
    };
    assert_eq!(f.manager.pointer_under(&f.comp.state, false), under);
    // Under the lock, a session window beneath is not described.
    assert_eq!(f.manager.pointer_under(&f.comp.state, true), Under::Desktop);
    f.manager
        .pointer_motion(&mut f.comp.state, (5000.0, 5000.0).into(), 2);
    assert_eq!(
        f.manager.pointer_under(&f.comp.state, false),
        Under::Desktop
    );
}

#[test]
fn pointer_locator_has_no_pid_for_an_unidentified_client() {
    let mut f = fixture();
    let pos = inside(&f);
    f.manager.pointer_motion(&mut f.comp.state, pos, 1);
    assert_eq!(
        f.manager.pointer_under(&f.comp.state, false),
        Under::Client {
            pid: None,
            x: 20.0,
            y: 20.0
        }
    );
}

/// A point over the bare desktop: past every window of the fixture.
const EMPTY: (f64, f64) = (5000.0, 5000.0);

/// Mutter's current surface is the one under the pointer; a held button
/// pins only its focus.
#[test]
fn pointer_locator_follows_the_pointer_while_a_button_is_held() {
    let mut f = fixture();
    let pos = inside(&f);
    f.manager.pointer_motion(&mut f.comp.state, pos, 1);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 2);
    f.manager.pointer_motion(&mut f.comp.state, EMPTY.into(), 3);
    assert_eq!(
        f.manager.pointer_under(&f.comp.state, false),
        Under::Desktop
    );
    // Back over the window, still held.
    f.manager.pointer_motion(&mut f.comp.state, pos, 4);
    assert_eq!(
        f.manager.pointer_under(&f.comp.state, false),
        Under::Client {
            pid: None,
            x: 20.0,
            y: 20.0
        }
    );
}

/// A drag-and-drop clears the pointer focus, not what is under the pointer.
#[test]
fn pointer_locator_describes_the_surface_under_a_drag() {
    let mut f = fixture();
    let qh = f.queue.handle();
    let device = f
        .client
        .data_device_manager
        .as_ref()
        .unwrap()
        .get_data_device(f.client.seat.as_ref().unwrap(), &qh, ());
    let pos = inside(&f);
    f.manager.pointer_motion(&mut f.comp.state, pos, 1);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 2);
    sync(&mut f);
    device.start_drag(None, &f._toplevel_surface, None, f.client.press_serial);
    sync(&mut f);
    assert!(f.comp.state.client_dnd_pointer(), "the drag started");
    f.manager.pointer_motion(&mut f.comp.state, pos, 3);
    assert_eq!(
        f.manager.pointer_under(&f.comp.state, false),
        Under::Client {
            pid: None,
            x: 20.0,
            y: 20.0
        }
    );
}

#[test]
fn pointer_locator_describes_the_lock_surface_while_locked() {
    // Only the shell's connection may lock, and it is the one pinned.
    let mut f = fixture_with(|comp, server| {
        comp.add_shell_client(server);
    });
    // Two outputs, the locked one not at the origin.
    f.comp.state.add_output("left", None, 800, 600);
    let output = Output::new(
        "right".into(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Tuna Desktop".into(),
            model: "Test".into(),
        },
    );
    output.change_current_state(
        Some(Mode {
            size: (800, 600).into(),
            refresh: 60_000,
        }),
        None,
        None,
        Some((800, 0).into()),
    );
    output.create_global::<tuna_compositor::State>(&f.comp.display.handle());
    f.comp.state.add_output("right", Some(output), 800, 600);
    sync(&mut f);
    let qh = f.queue.handle();
    let lock = f.client.lock_manager.as_ref().unwrap().lock(&qh, ());
    sync(&mut f);
    let (pending, _) = f.comp.state.take_lock_request().unwrap();
    f.comp.state.resolve_lock_request(pending, true);
    let surface = f
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let _role = lock.get_lock_surface(&surface, f.client.output.as_ref().unwrap(), &qh, ());
    sync(&mut f);
    let locked = f.comp.state.lock_surface_for("right").unwrap();
    let origin = f.comp.state.lock_surface_origin(&locked);
    assert_eq!(origin, (800.0, 0.0).into());
    f.manager.lock_input(
        &mut f.comp.state,
        &locked,
        ManagerInput::Motion {
            pos: (830.5, 40.25).into(),
            time: 1,
        },
    );
    assert_eq!(
        f.manager.pointer_under(&f.comp.state, true),
        Under::Client {
            pid: Some(std::process::id()),
            x: 30.0,
            y: 40.0
        }
    );
}
