//! Input protocols (#60, #89): an IME types into a text field, a
//! locked pointer stays put while relative motion flows, and GNOME's
//! three-finger swipes classify as the shell's.

use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;

use smithay::input::keyboard::xkb;

use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::utils::{Logical, Point, Rectangle};
use tuna_compositor::motion_coalesce::MotionCoalescer;
use tuna_compositor::windows::{ManagerInput, WindowManager};
use tuna_compositor::TestCompositor;
use wayland_client::{
    protocol::{
        wl_compositor::WlCompositor,
        wl_keyboard::{self, WlKeyboard},
        wl_pointer::{self, WlPointer},
        wl_region::WlRegion,
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
        wl_surface::WlSurface,
    },
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_protocols::wp::{
    pointer_constraints::zv1::client::{
        zwp_confined_pointer_v1::{self, ZwpConfinedPointerV1},
        zwp_locked_pointer_v1::{self, ZwpLockedPointerV1},
        zwp_pointer_constraints_v1::{Lifetime, ZwpPointerConstraintsV1},
    },
    pointer_warp::v1::client::wp_pointer_warp_v1::WpPointerWarpV1,
    relative_pointer::zv1::client::{
        zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
        zwp_relative_pointer_v1::{self, ZwpRelativePointerV1},
    },
    tablet::zv2::client::{
        zwp_tablet_manager_v2::ZwpTabletManagerV2,
        zwp_tablet_pad_v2::ZwpTabletPadV2,
        zwp_tablet_seat_v2::{self, ZwpTabletSeatV2},
        zwp_tablet_tool_v2::{self, ZwpTabletToolV2},
        zwp_tablet_v2::ZwpTabletV2,
    },
    text_input::zv3::client::{
        zwp_text_input_manager_v3::ZwpTextInputManagerV3,
        zwp_text_input_v3::{self, ZwpTextInputV3},
    },
};
use wayland_protocols::xdg::shell::client::{
    xdg_popup::XdgPopup,
    xdg_positioner::{self, XdgPositioner},
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::XdgToplevel,
    xdg_wm_base::{self, XdgWmBase},
};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_keyboard_grab_v2::{self, ZwpInputMethodKeyboardGrabV2},
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
    zwp_input_method_v2::{self, ZwpInputMethodV2},
    zwp_input_popup_surface_v2::{self, ZwpInputPopupSurfaceV2},
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};

use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};

const ROUNDS: usize = 20;

#[derive(Default)]
struct Client {
    compositor: Option<WlCompositor>,
    seat: Option<WlSeat>,
    seat_name: Option<u32>,
    wm: Option<XdgWmBase>,
    text_input_manager: Option<ZwpTextInputManagerV3>,
    input_method_manager: Option<ZwpInputMethodManagerV2>,
    input_method_name: Option<u32>,
    vk_manager: Option<ZwpVirtualKeyboardManagerV1>,
    vk_manager_name: Option<u32>,
    vk: Option<ZwpVirtualKeyboardV1>,
    keyboard_keys: Vec<(u32, wl_keyboard::KeyState)>,
    /// `keyboard_keys` with the version of the wl_keyboard that heard each.
    versioned_keys: Vec<(u32, u32, wl_keyboard::KeyState)>,
    /// wl_keyboard.repeat_info per binding version: (version, rate, delay).
    keyboard_repeat_info: Vec<(u32, i32, i32)>,
    relative_manager: Option<ZwpRelativePointerManagerV1>,
    constraints: Option<ZwpPointerConstraintsV1>,
    pointer: Option<WlPointer>,
    /// text-input: entered surface, committed strings.
    text_entered: bool,
    committed: Vec<String>,
    /// input-method: activations and `done` count (the commit serial).
    ime_active: bool,
    ime_done: u32,
    ime_keymap: Option<xkb::Keymap>,
    ime_unavailable: bool,
    preedits: Vec<String>,
    text_leaves: usize,
    text_enters: usize,
    ime_grab_events: usize,
    ime_keys: usize,
    ime_repeat_events: Vec<(i32, i32)>,
    ime_popup_events: usize,
    /// The input popup's text-input rectangles, in arrival order.
    ime_rectangles: Vec<(i32, i32, i32, i32)>,
    /// Relative motion received (dx, dy).
    relative: Vec<(f64, f64)>,
    warp: Option<WpPointerWarpV1>,
    pointer_enter_serial: u32,
    pointer_entered: bool,
    pointer_local: Option<(f64, f64)>,
    layer_shell: Option<ZwlrLayerShellV1>,
    layer_surface: Option<WlSurface>,
    locked_events: usize,
    unlocked_events: usize,
    confined_events: usize,
    unconfined_events: usize,
    relative_raw: Vec<(f64, f64, f64, f64, u64)>,
    tablet_manager: Option<ZwpTabletManagerV2>,
    /// Where a tablet tool last was on its surface.
    tool_local: Option<(f64, f64)>,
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
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => state.compositor = Some(registry.bind(name, 4, qh, ())),
                "zwlr_layer_shell_v1" => state.layer_shell = Some(registry.bind(name, 4, qh, ())),
                "wl_seat" => {
                    state.seat_name = Some(name);
                    state.seat = Some(registry.bind(name, 7, qh, ()))
                }
                "xdg_wm_base" => state.wm = Some(registry.bind(name, 1, qh, ())),
                "zwp_text_input_manager_v3" => {
                    state.text_input_manager = Some(registry.bind(name, 1, qh, ()))
                }
                "zwp_input_method_manager_v2" => {
                    state.input_method_name = Some(name);
                    state.input_method_manager = Some(registry.bind(name, 1, qh, ()))
                }
                "zwp_virtual_keyboard_manager_v1" => {
                    state.vk_manager_name = Some(name);
                    state.vk_manager = Some(registry.bind(name, 1, qh, ()))
                }
                "zwp_relative_pointer_manager_v1" => {
                    state.relative_manager = Some(registry.bind(name, 1, qh, ()))
                }
                "zwp_tablet_manager_v2" => {
                    state.tablet_manager = Some(registry.bind(name, 1, qh, ()))
                }
                "zwp_pointer_constraints_v1" => {
                    state.constraints = Some(registry.bind(name, 1, qh, ()))
                }
                "wp_pointer_warp_v1" => state.warp = Some(registry.bind(name, 1, qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<WlKeyboard, ()> for Client {
    fn event(
        state: &mut Self,
        keyboard: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Key {
                key,
                state: wayland_client::WEnum::Value(key_state),
                ..
            } => {
                state.keyboard_keys.push((key, key_state));
                state
                    .versioned_keys
                    .push((keyboard.version(), key, key_state));
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                state
                    .keyboard_repeat_info
                    .push((keyboard.version(), rate, delay));
            }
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
            capabilities: wayland_client::WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Keyboard) {
                seat.get_keyboard(qh, ());
            }
            if caps.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
        }
    }
}

impl Dispatch<WlPointer, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_enter_serial = serial;
                state.pointer_entered = true;
                state.pointer_local = Some((surface_x, surface_y));
            }
            wl_pointer::Event::Leave { .. } => state.pointer_entered = false,
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => state.pointer_local = Some((surface_x, surface_y)),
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
        _: &mut Self,
        surface: &XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
        }
    }
}

impl Dispatch<ZwpTextInputV3, ()> for Client {
    fn event(
        state: &mut Self,
        text_input: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { .. } => {
                // A focused text field: ask for input.
                state.text_entered = true;
                state.text_enters += 1;
                text_input.enable();
                text_input.commit();
            }
            zwp_text_input_v3::Event::CommitString { text: Some(text) } => {
                state.committed.push(text)
            }
            zwp_text_input_v3::Event::PreeditString {
                text: Some(text), ..
            } => state.preedits.push(text),
            zwp_text_input_v3::Event::Leave { .. } => state.text_leaves += 1,
            _ => {}
        }
    }
}

impl Dispatch<ZwpInputMethodV2, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ZwpInputMethodV2,
        event: zwp_input_method_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_input_method_v2::Event::Activate => state.ime_active = true,
            zwp_input_method_v2::Event::Deactivate => state.ime_active = false,
            zwp_input_method_v2::Event::Done => state.ime_done += 1,
            zwp_input_method_v2::Event::Unavailable => state.ime_unavailable = true,
            _ => {}
        }
    }
}

impl Dispatch<ZwpInputMethodKeyboardGrabV2, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ZwpInputMethodKeyboardGrabV2,
        event: zwp_input_method_keyboard_grab_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.ime_grab_events += 1;
        match event {
            zwp_input_method_keyboard_grab_v2::Event::Key { .. } => state.ime_keys += 1,
            zwp_input_method_keyboard_grab_v2::Event::RepeatInfo { rate, delay } => {
                state.ime_repeat_events.push((rate, delay));
            }
            zwp_input_method_keyboard_grab_v2::Event::Keymap { fd, size, format } => {
                if let (Some(vk), wayland_client::WEnum::Value(format)) = (&state.vk, format) {
                    vk.keymap(format as u32, fd.as_fd(), size);
                }
                // Keymap FDs are shared mappings, not streams at a promised
                // current seek position. Read the protocol buffer at offset 0.
                let mut bytes = vec![0; size as usize];
                std::fs::File::from(fd)
                    .read_exact_at(&mut bytes, 0)
                    .unwrap();
                let mut text = String::from_utf8(bytes).unwrap();
                text.truncate(text.trim_end_matches('\0').len());
                let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
                state.ime_keymap = Some(
                    xkb::Keymap::new_from_string(
                        &context,
                        text,
                        xkb::KEYMAP_FORMAT_TEXT_V1,
                        xkb::KEYMAP_COMPILE_NO_FLAGS,
                    )
                    .expect("usable IM-grab keymap"),
                );
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpInputPopupSurfaceV2, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ZwpInputPopupSurfaceV2,
        event: zwp_input_popup_surface_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.ime_popup_events += 1;
        if let zwp_input_popup_surface_v2::Event::TextInputRectangle {
            x,
            y,
            width,
            height,
        } = event
        {
            state.ime_rectangles.push((x, y, width, height));
        }
    }
}

impl Dispatch<ZwpRelativePointerV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ZwpRelativePointerV1,
        event: zwp_relative_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion {
            dx,
            dy,
            dx_unaccel,
            dy_unaccel,
            utime_hi,
            utime_lo,
        } = event
        {
            state.relative.push((dx, dy));
            state.relative_raw.push((
                dx,
                dy,
                dx_unaccel,
                dy_unaccel,
                (u64::from(utime_hi) << 32) | u64::from(utime_lo),
            ));
        }
    }
}

impl Dispatch<ZwpTabletSeatV2, ()> for Client {
    fn event(
        _: &mut Self,
        _: &ZwpTabletSeatV2,
        _: zwp_tablet_seat_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    wayland_client::event_created_child!(Client, ZwpTabletSeatV2, [
        zwp_tablet_seat_v2::EVT_TABLET_ADDED_OPCODE => (ZwpTabletV2, ()),
        zwp_tablet_seat_v2::EVT_TOOL_ADDED_OPCODE => (ZwpTabletToolV2, ()),
        zwp_tablet_seat_v2::EVT_PAD_ADDED_OPCODE => (ZwpTabletPadV2, ()),
    ]);
}

impl Dispatch<ZwpTabletToolV2, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ZwpTabletToolV2,
        event: zwp_tablet_tool_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_tablet_tool_v2::Event::Motion { x, y } = event {
            state.tool_local = Some((x, y));
        }
    }
}

wayland_client::delegate_noop!(Client: ignore ZwpTabletManagerV2);
wayland_client::delegate_noop!(Client: ignore ZwpTabletV2);
wayland_client::delegate_noop!(Client: ignore ZwpTabletPadV2);
wayland_client::delegate_noop!(Client: ignore WlCompositor);
wayland_client::delegate_noop!(Client: ignore WlSurface);
wayland_client::delegate_noop!(Client: ignore XdgToplevel);
wayland_client::delegate_noop!(Client: ignore XdgPopup);
wayland_client::delegate_noop!(Client: ignore XdgPositioner);
wayland_client::delegate_noop!(Client: ignore ZwpTextInputManagerV3);
wayland_client::delegate_noop!(Client: ignore ZwpInputMethodManagerV2);
wayland_client::delegate_noop!(Client: ignore ZwpVirtualKeyboardManagerV1);
wayland_client::delegate_noop!(Client: ignore ZwpVirtualKeyboardV1);
wayland_client::delegate_noop!(Client: ignore ZwpRelativePointerManagerV1);
wayland_client::delegate_noop!(Client: ignore ZwpPointerConstraintsV1);
wayland_client::delegate_noop!(Client: ignore WpPointerWarpV1);
wayland_client::delegate_noop!(Client: ignore WlRegion);
wayland_client::delegate_noop!(Client: ignore ZwlrLayerShellV1);
impl Dispatch<ZwpLockedPointerV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ZwpLockedPointerV1,
        event: zwp_locked_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_locked_pointer_v1::Event::Locked => state.locked_events += 1,
            zwp_locked_pointer_v1::Event::Unlocked => state.unlocked_events += 1,
            _ => {}
        }
    }
}
impl Dispatch<ZwpConfinedPointerV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ZwpConfinedPointerV1,
        event: zwp_confined_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_confined_pointer_v1::Event::Confined => state.confined_events += 1,
            zwp_confined_pointer_v1::Event::Unconfined => state.unconfined_events += 1,
            _ => {}
        }
    }
}
impl Dispatch<ZwlrLayerSurfaceV1, ()> for Client {
    fn event(
        state: &mut Self,
        layer: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure { serial, .. } = event {
            layer.ack_configure(serial);
            state.layer_surface.as_ref().unwrap().commit();
        }
    }
}

struct Peer {
    _conn: Connection,
    server: wayland_server::Client,
    registry: WlRegistry,
    queue: EventQueue<Client>,
    client: Client,
}

fn connect(comp: &mut TestCompositor) -> Peer {
    connect_with_admission(comp, TestCompositor::add_client)
}

fn connect_ime_bridge(comp: &mut TestCompositor) -> Peer {
    connect_with_admission(comp, TestCompositor::add_ime_bridge_client)
}

/// The supervised shell's connection: the only client offered layer-shell.
fn connect_shell(comp: &mut TestCompositor) -> Peer {
    connect_with_admission(comp, TestCompositor::add_shell_client)
}

fn connect_with_admission(
    comp: &mut TestCompositor,
    admit: fn(&mut TestCompositor, UnixStream) -> wayland_server::Client,
) -> Peer {
    let (server, stream) = UnixStream::pair().unwrap();
    let server = admit(comp, server);
    let conn = Connection::from_socket(stream).unwrap();
    let queue = conn.new_event_queue();
    let registry = conn.display().get_registry(&queue.handle(), ());
    Peer {
        _conn: conn,
        server,
        registry,
        queue,
        client: Client::default(),
    }
}

fn pump(comp: &mut TestCompositor, manager: &mut WindowManager, peers: &mut [&mut Peer]) {
    for _ in 0..ROUNDS {
        for p in peers.iter_mut() {
            p.queue.flush().unwrap();
        }
        comp.pump();
        manager.reconcile(&mut comp.state);
        comp.pump();
        for p in peers.iter_mut() {
            if let Some(guard) = p.queue.prepare_read() {
                let _ = guard.read();
            }
            p.queue.dispatch_pending(&mut p.client).unwrap();
        }
    }
}

fn window(peer: &mut Peer) -> WlSurface {
    let qh = peer.queue.handle();
    let surface = peer
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let xdg = peer
        .client
        .wm
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_title("text field".into());
    surface.commit();
    std::mem::forget((xdg, toplevel));
    surface
}

#[test]
fn an_input_method_types_into_the_focused_text_field() {
    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let mut manager = comp.window_manager();
    let mut app = connect(&mut comp);
    let mut ime = connect_ime_bridge(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut ime]);

    // The server-owned bridge binds first, before an application maps.
    let qh = ime.queue.handle();
    let im = ime
        .client
        .input_method_manager
        .as_ref()
        .expect("input-method-v2 advertised")
        .get_input_method(ime.client.seat.as_ref().unwrap(), &qh, ());

    // The app maps a window (focused on map) with a text input.
    let qh = app.queue.handle();
    let _ti = app
        .client
        .text_input_manager
        .as_ref()
        .expect("text-input-v3 advertised")
        .get_text_input(app.client.seat.as_ref().unwrap(), &qh, ());
    let _surface = window(&mut app);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut ime]);
    assert!(
        app.client.text_entered,
        "text-input entered the focused window"
    );
    assert!(ime.client.ime_active, "the input method was activated");

    im.commit_string("é".into());
    im.commit(ime.client.ime_done);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut ime]);
    assert_eq!(app.client.committed, ["é"]);
}

/// GTK 4 draws a GtkPopover's entry in an xdg popup and reports its
/// caret in that popup's surface coordinates (gtkimcontextwayland.c
/// after_layout_cb); Mutter maps it through that surface's own actor
/// (meta-wayland-text-input.c, meta_wayland_surface_get_absolute_coordinates).
/// Run 46309595052: Weather's city-search candidates landed by the
/// window's origin instead, the popover's offset away from the caret,
/// over the preedit.
fn popover_caret_reaches_the_bridge_globally(scale: f64) {
    let mut comp = TestCompositor::new();
    let output = Output::new(
        "fixture".into(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Tuna Desktop".into(),
            model: "Test".into(),
        },
    );
    output.change_current_state(
        Some(Mode {
            size: ((1280.0 * scale) as i32, (800.0 * scale) as i32).into(),
            refresh: 60_000,
        }),
        None,
        Some(Scale::Fractional(scale)),
        Some((0, 0).into()),
    );
    output.create_global::<tuna_compositor::State>(&comp.display.handle());
    comp.state.add_output("fixture", Some(output), 1280, 800);
    let mut manager = comp.window_manager();
    let mut app = connect(&mut comp);
    let mut ime = connect_ime_bridge(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut ime]);
    let qh = ime.queue.handle();
    let im = ime
        .client
        .input_method_manager
        .as_ref()
        .unwrap()
        .get_input_method(ime.client.seat.as_ref().unwrap(), &qh, ());
    let bridge_surface = ime
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let _input_popup = im.get_input_popup_surface(&bridge_surface, &qh, ());
    let qh = app.queue.handle();
    let text = app
        .client
        .text_input_manager
        .as_ref()
        .unwrap()
        .get_text_input(app.client.seat.as_ref().unwrap(), &qh, ());
    let surface = app
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let wm = app.client.wm.clone().unwrap();
    let xdg = wm.get_xdg_surface(&surface, &qh, ());
    let _toplevel = xdg.get_toplevel(&qh, ());
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut app, &mut ime]);
    let window = manager.visible_windows()[0].1.loc;
    // A 100x50 popover whose top-left sits at (40, 30) in the window's
    // geometry, grabbing the keyboard as an autohide GtkPopover does.
    let positioner = wm.create_positioner(&qh, ());
    positioner.set_size(100, 50);
    positioner.set_anchor_rect(40, 30, 1, 1);
    positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
    positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
    let popover = app
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let popover_xdg = wm.get_xdg_surface(&popover, &qh, ());
    let popup = popover_xdg.get_popup(Some(&xdg), &positioner, &qh, ());
    popup.grab(app.client.seat.as_ref().unwrap(), 1);
    popover.commit();
    pump(&mut comp, &mut manager, &mut [&mut app, &mut ime]);
    // Acked its configure: the next commit maps it into the popup tree.
    popover.commit();
    pump(&mut comp, &mut manager, &mut [&mut app, &mut ime]);
    let origin = manager
        .popup_at(&comp.state, (window + Point::from((45, 35))).to_f64())
        .expect("the popover is mapped")
        .origin;
    assert_eq!(origin, window + Point::from((40, 30)));
    text.enable();
    text.set_cursor_rectangle(5, 6, 1, 15);
    text.commit();
    pump(&mut comp, &mut manager, &mut [&mut app, &mut ime]);
    assert_eq!(
        ime.client.ime_rectangles.last().copied(),
        Some((origin.x + 5, origin.y + 6, 1, 15)),
        "the caret is the popover's origin plus its surface-local rectangle"
    );
    // The bridge's candidate popup is tracked there too but shows nothing:
    // the state report lists only the popover.
    let (toplevel, _) = manager.visible_windows().remove(0);
    let root = toplevel.toplevel().unwrap().wl_surface().clone();
    let placed = tuna_compositor::popup::placed_popups(&root, window, true);
    assert!(placed.iter().any(|p| p.rect.is_empty()));
    let reported = tuna_compositor::popup::reported_popups(&root, window, true);
    assert_eq!(
        reported.iter().map(|p| p.rect).collect::<Vec<_>>(),
        [Rectangle::new(origin, (100, 50).into())]
    );
}

#[test]
fn the_bridge_hears_a_popover_fields_caret_in_global_coordinates() {
    popover_caret_reaches_the_bridge_globally(1.0);
}

#[test]
fn the_bridge_hears_a_popover_fields_caret_globally_at_fractional_scale() {
    popover_caret_reaches_the_bridge_globally(1.25);
}

#[test]
fn input_method_grab_receives_live_repeat_settings_and_usable_keymaps() {
    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let mut manager = comp.window_manager();
    let mut ime = connect_ime_bridge(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut ime]);
    let qh = ime.queue.handle();
    let im = ime
        .client
        .input_method_manager
        .as_ref()
        .unwrap()
        .get_input_method(ime.client.seat.as_ref().unwrap(), &qh, ());
    let grab = im.grab_keyboard(&qh, ());
    pump(&mut comp, &mut manager, &mut [&mut ime]);
    let mut settings = tuna_shell_control::InputSettings {
        repeat: true,
        repeat_interval_ms: 50,
        repeat_delay_ms: 350,
        ..Default::default()
    };
    manager.apply_keyboard_repeat(&settings);
    pump(&mut comp, &mut manager, &mut [&mut ime]);
    assert_eq!(ime.client.ime_repeat_events.last(), Some(&(20, 350)));
    settings.repeat = false;
    manager.apply_keyboard_repeat(&settings);
    pump(&mut comp, &mut manager, &mut [&mut ime]);
    assert_eq!(
        ime.client.ime_repeat_events.last(),
        Some(&(0, 350)),
        "disabling repeat reaches the existing grab"
    );
    settings.xkb_layout = "de".into();
    manager.apply_keyboard_settings(&mut comp.state, &settings);
    pump(&mut comp, &mut manager, &mut [&mut ime]);
    assert_eq!(
        ime.client
            .ime_keymap
            .as_ref()
            .unwrap()
            .key_get_syms_by_level(xkb::Keycode::new(29), 0, 0)[0]
            .raw(),
        u32::from('z'),
        "the grab must interpret keys using the replacement keymap"
    );
    grab.release();
    pump(&mut comp, &mut manager, &mut [&mut ime]);
    settings.repeat = true;
    settings.repeat_interval_ms = 33;
    settings.repeat_delay_ms = 90;
    manager.apply_keyboard_repeat(&settings);
    let _replacement = im.grab_keyboard(&qh, ());
    pump(&mut comp, &mut manager, &mut [&mut ime]);
    assert_eq!(ime.client.ime_repeat_events.last(), Some(&(30, 90)));
}

/// GNOME's repeat keys, at values the rate rounds exactly.
fn repeat_settings(repeat: bool) -> tuna_shell_control::InputSettings {
    tuna_shell_control::InputSettings {
        repeat,
        repeat_interval_ms: 50,
        repeat_delay_ms: 350,
        ..Default::default()
    }
}

fn press(
    comp: &mut TestCompositor,
    manager: &mut WindowManager,
    keycode: u32,
    pressed: bool,
    time: u32,
) {
    manager.on_input(
        &mut comp.state,
        ManagerInput::Key {
            keycode,
            pressed,
            time,
        },
    );
}

const KEY_A: u32 = 30;
const KEY_S: u32 = 31;
const KEY_LEFTSHIFT: u32 = 42;

/// Mutter 51 (meta-wayland-keyboard.c): a version 10 keyboard is told rate
/// 0 and hears the seat's own repeats as `repeated`; an older one keeps
/// repeating by itself and hears none of them.
#[test]
fn a_version_10_keyboard_hears_the_seat_repeat_a_held_key() {
    use wl_keyboard::KeyState::{Pressed, Released, Repeated};
    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let mut manager = comp.window_manager();
    manager.apply_keyboard_repeat(&repeat_settings(true));
    let mut app = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut app]);
    let _seat: WlSeat =
        app.registry
            .bind(app.client.seat_name.unwrap(), 10, &app.queue.handle(), ());
    window(&mut app);
    pump(&mut comp, &mut manager, &mut [&mut app]);
    let mut info = app.client.keyboard_repeat_info.clone();
    info.sort_unstable();
    assert_eq!(info, [(7, 20, 350), (10, 0, 0)]);
    let keyboard = comp.test_seat().get_keyboard().unwrap();
    assert_eq!(keyboard.next_key_repeat(), None);

    let before = std::time::Instant::now();
    press(&mut comp, &mut manager, KEY_A, true, 1000);
    let first = keyboard.next_key_repeat().expect("the held key repeats");
    assert!(first >= before + std::time::Duration::from_millis(350));
    assert!(!keyboard.repeat_key_if_due(first - std::time::Duration::from_millis(1)));
    assert!(keyboard.repeat_key_if_due(first));
    let second = keyboard.next_key_repeat().unwrap();
    assert_eq!(second - first, std::time::Duration::from_millis(50));
    // Shift does not repeat, so it leaves the held key repeating.
    press(&mut comp, &mut manager, KEY_LEFTSHIFT, true, 1360);
    press(&mut comp, &mut manager, KEY_LEFTSHIFT, false, 1370);
    assert_eq!(keyboard.next_key_repeat(), Some(second));
    // A stalled loop sends one repeat, never a burst.
    let late = second + std::time::Duration::from_secs(5);
    assert!(keyboard.repeat_key_if_due(late));
    assert!(!keyboard.repeat_key_if_due(late));
    pump(&mut comp, &mut manager, &mut [&mut app]);
    let heard = |app: &Peer, version: u32| -> Vec<_> {
        app.client
            .versioned_keys
            .iter()
            .filter(|(v, key, _)| *v == version && *key != KEY_LEFTSHIFT)
            .map(|(_, key, state)| (*key, *state))
            .collect()
    };
    assert_eq!(
        heard(&app, 10),
        [(KEY_A, Pressed), (KEY_A, Repeated), (KEY_A, Repeated)]
    );
    assert_eq!(heard(&app, 7), [(KEY_A, Pressed)]);

    // The last repeating key pressed is the one that repeats, until it is
    // released.
    press(&mut comp, &mut manager, KEY_S, true, 7000);
    press(&mut comp, &mut manager, KEY_A, false, 7010);
    assert!(keyboard.repeat_key_if_due(keyboard.next_key_repeat().unwrap()));
    press(&mut comp, &mut manager, KEY_S, false, 7400);
    assert_eq!(keyboard.next_key_repeat(), None);
    pump(&mut comp, &mut manager, &mut [&mut app]);
    assert_eq!(
        heard(&app, 10)[3..],
        [
            (KEY_S, Pressed),
            (KEY_A, Released),
            (KEY_S, Repeated),
            (KEY_S, Released)
        ]
    );

    // Turning repeat off stops a held key; on again, a new press repeats.
    press(&mut comp, &mut manager, KEY_A, true, 8000);
    assert!(keyboard.next_key_repeat().is_some());
    manager.apply_keyboard_repeat(&repeat_settings(false));
    assert_eq!(keyboard.next_key_repeat(), None);
    press(&mut comp, &mut manager, KEY_A, false, 8100);
    press(&mut comp, &mut manager, KEY_A, true, 8200);
    assert_eq!(keyboard.next_key_repeat(), None);
    press(&mut comp, &mut manager, KEY_A, false, 8300);
    manager.apply_keyboard_repeat(&repeat_settings(true));
    pump(&mut comp, &mut manager, &mut [&mut app]);
    assert_eq!(
        app.client
            .keyboard_repeat_info
            .iter()
            .filter(|(version, ..)| *version == 10)
            .collect::<Vec<_>>(),
        [&(10, 0, 0); 3],
        "a version 10 keyboard is never told to repeat by itself"
    );

    // Another window taking the focus ends the repeat with the leave.
    press(&mut comp, &mut manager, KEY_A, true, 9000);
    assert!(keyboard.next_key_repeat().is_some());
    let mut other = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut other]);
    window(&mut other);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut other]);
    assert_eq!(keyboard.next_key_repeat(), None);
}

#[test]
fn older_keyboards_never_arm_the_seat_repeat() {
    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let mut manager = comp.window_manager();
    manager.apply_keyboard_repeat(&repeat_settings(true));
    let mut app = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut app]);
    window(&mut app);
    pump(&mut comp, &mut manager, &mut [&mut app]);
    press(&mut comp, &mut manager, KEY_A, true, 1000);
    pump(&mut comp, &mut manager, &mut [&mut app]);
    assert_eq!(
        app.client.keyboard_keys,
        [(KEY_A, wl_keyboard::KeyState::Pressed)]
    );
    let keyboard = comp.test_seat().get_keyboard().unwrap();
    assert_eq!(keyboard.next_key_repeat(), None, "no wakeups for nobody");
}

/// The input method repeats what it keeps; the seat repeats only a key it
/// hands back, and only while that key is physically down.
#[test]
fn a_key_the_input_method_hands_back_repeats_while_it_is_held() {
    use wl_keyboard::KeyState::{Pressed, Repeated};
    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let mut manager = comp.window_manager();
    manager.apply_keyboard_repeat(&repeat_settings(true));
    let mut app = connect(&mut comp);
    let mut ime = connect_ime_bridge(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut ime]);
    let _seat: WlSeat =
        app.registry
            .bind(app.client.seat_name.unwrap(), 10, &app.queue.handle(), ());
    window(&mut app);
    let qh = ime.queue.handle();
    let seat = ime.client.seat.clone().unwrap();
    let im = ime
        .client
        .input_method_manager
        .as_ref()
        .unwrap()
        .get_input_method(&seat, &qh, ());
    let _grab = im.grab_keyboard(&qh, ());
    let vk = ime
        .client
        .vk_manager
        .as_ref()
        .unwrap()
        .create_virtual_keyboard(&seat, &qh, ());
    pump(&mut comp, &mut manager, &mut [&mut app, &mut ime]);
    let keyboard = comp.test_seat().get_keyboard().unwrap();

    press(&mut comp, &mut manager, KEY_A, true, 1000);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut ime]);
    assert_eq!(keyboard.next_key_repeat(), None, "the input method has it");
    vk.key(1000, KEY_A, 1);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut ime]);
    assert!(keyboard.repeat_key_if_due(keyboard.next_key_repeat().expect("handed back")));

    // Released, but the input method never hands the release back.
    press(&mut comp, &mut manager, KEY_A, false, 1500);
    if let Some(due) = keyboard.next_key_repeat() {
        assert!(!keyboard.repeat_key_if_due(due), "the key is up");
    }
    assert_eq!(keyboard.next_key_repeat(), None);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut ime]);
    assert_eq!(
        app.client
            .versioned_keys
            .iter()
            .filter(|(version, ..)| *version == 10)
            .map(|(_, key, state)| (*key, *state))
            .collect::<Vec<_>>(),
        [(KEY_A, Pressed), (KEY_A, Repeated)]
    );
}

#[test]
fn a_locked_pointer_stays_put_while_relative_motion_flows() {
    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let mut manager = comp.window_manager();
    let mut game = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut game]);
    let surface = window(&mut game);
    pump(&mut comp, &mut manager, &mut [&mut game]);
    let (_, geometry) = manager.visible_windows()[0].clone();
    let inside: Point<f64, Logical> = (geometry.loc + Point::from((50, 50))).to_f64();
    manager.on_input(
        &mut comp.state,
        ManagerInput::Motion {
            pos: inside,
            time: 1,
        },
    );
    pump(&mut comp, &mut manager, &mut [&mut game]);
    assert!(game.client.pointer_entered);

    let qh = game.queue.handle();
    let pointer = game.client.pointer.clone().unwrap();
    let _relative = game
        .client
        .relative_manager
        .as_ref()
        .expect("relative-pointer advertised")
        .get_relative_pointer(&pointer, &qh, ());
    let _lock = game
        .client
        .constraints
        .as_ref()
        .expect("pointer-constraints advertised")
        .lock_pointer(&surface, &pointer, None, Lifetime::Persistent, &qh, ());
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut game]);

    manager.on_input(
        &mut comp.state,
        ManagerInput::Motion {
            pos: inside + Point::from((300.0, 200.0)),
            time: 2,
        },
    );
    manager.on_input(
        &mut comp.state,
        ManagerInput::RelativeMotion {
            delta: (12.0, -5.0).into(),
            delta_unaccel: (10.0, -4.0).into(),
            utime: 3000,
        },
    );
    pump(&mut comp, &mut manager, &mut [&mut game]);
    assert_eq!(
        manager.pointer_pos(),
        inside,
        "the locked pointer did not move"
    );
    assert_eq!(game.client.relative, [(12.0, -5.0)]);
}

/// A window sprung by another opening below it, which pushes it up: both
/// clients, the window and its surface.
fn springing_mosaic_window(
    comp: &mut TestCompositor,
    manager: &mut WindowManager,
) -> (Peer, Peer, u64, WlSurface) {
    comp.state.set_output_size(1280, 800);
    manager.set_mosaic(true);
    let mut game = connect(comp);
    pump(comp, manager, &mut [&mut game]);
    let surface = window(&mut game);
    pump(comp, manager, &mut [&mut game]);
    let id = manager.model().focused().unwrap();
    assert!(manager.resize_window(id, 300, 200));
    manager.reconcile(&mut comp.state);
    while manager.step_mosaic(1.0 / 60.0) {}
    let mut other = connect(comp);
    pump(comp, manager, &mut [&mut game, &mut other]);
    window(&mut other);
    pump(comp, manager, &mut [&mut game, &mut other]);
    let beside = manager.window_ids().find(|w| *w != id).unwrap();
    assert!(manager.resize_window(beside, 700, 200));
    manager.reconcile(&mut comp.state);
    let drawn = manager.render_geometry(id).unwrap();
    let target = manager.geometry(id).unwrap();
    assert!(target.loc.y < drawn.loc.y, "{drawn:?} to {target:?}");
    (game, other, id, surface)
}

/// A pen held down on a window springing to its place in the mosaic stays
/// on the point of its surface it is over as that moves on (#2035).
#[test]
fn a_pen_held_on_a_springing_mosaic_window_follows_its_surface() {
    use smithay::backend::input::{TabletToolCapabilities, TabletToolDescriptor, TabletToolType};
    use smithay::wayland::tablet_manager::TabletDescriptor;
    use tuna_compositor::tablet::{TabletEvent, ToolAxes};
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let (mut game, mut other, id, _surface) = springing_mosaic_window(&mut comp, &mut manager);
    let qh = game.queue.handle();
    let (tablets, seat) = (&game.client.tablet_manager, &game.client.seat);
    let _seat = tablets
        .as_ref()
        .unwrap()
        .get_tablet_seat(seat.as_ref().unwrap(), &qh, ());
    let tablet = TabletDescriptor {
        name: "tablet".into(),
        usb_id: None,
        syspath: None,
    };
    let tool = TabletToolDescriptor {
        tool_type: TabletToolType::Pen,
        hardware_serial: 1,
        hardware_id_wacom: 0,
        capabilities: TabletToolCapabilities::empty(),
    };
    manager.tablet_input(
        &mut comp.state,
        TabletEvent::TabletAdded(tablet.clone()),
        None,
    );
    pump(&mut comp, &mut manager, &mut [&mut game, &mut other]);
    let drawn = manager.render_geometry(id).unwrap();
    let pos = (drawn.loc + Point::from((30, 40))).to_f64();
    let down = [
        TabletEvent::ProximityIn {
            tablet: tablet.clone(),
            tool: tool.clone(),
            pos,
            axes: ToolAxes::default(),
            time: 1,
        },
        TabletEvent::Tip {
            tablet: tablet.clone(),
            tool: tool.clone(),
            down: true,
            pos,
            time: 2,
        },
    ];
    for event in down {
        manager.tablet_input(&mut comp.state, event, None);
    }
    pump(&mut comp, &mut manager, &mut [&mut game, &mut other]);
    assert_eq!(game.client.tool_local, Some((30.0, 40.0)));

    while manager.step_mosaic(1.0 / 60.0) {}
    let landed = manager.render_geometry(id).unwrap().loc;
    assert_ne!(landed, drawn.loc);
    let pos = pos + Point::from((1.0, 0.0));
    let motion = TabletEvent::Motion {
        tablet,
        tool,
        pos,
        axes: ToolAxes::default(),
        time: 3,
    };
    manager.tablet_input(&mut comp.state, motion, None);
    pump(&mut comp, &mut manager, &mut [&mut game, &mut other]);
    let at = pos - landed.to_f64();
    assert_eq!(game.client.tool_local, Some((at.x, at.y)));
}

/// A constraint on a window springing to its place in the mosaic holds
/// where the window is drawn: there the pointer is on it (#2035).
#[test]
fn a_lock_holds_on_a_springing_mosaic_window_where_it_is_drawn() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let (mut game, _other, id, surface) = springing_mosaic_window(&mut comp, &mut manager);
    let drawn = manager.render_geometry(id).unwrap();
    let target = manager.geometry(id).unwrap();
    // On the window as drawn, off the place it is going to.
    let at: Point<f64, Logical> =
        (drawn.loc + Point::from((drawn.size.w - 5, drawn.size.h - 5))).to_f64();
    assert!(!target.to_f64().contains(at));
    assert!(manager.focus(&mut comp.state, Some(id)));
    let motion = |pos, time| ManagerInput::Motion { pos, time };
    manager.on_input(&mut comp.state, motion(at, 1));
    pump(&mut comp, &mut manager, &mut [&mut game]);
    assert_eq!(
        game.client.pointer_local,
        Some((f64::from(drawn.size.w - 5), f64::from(drawn.size.h - 5)))
    );
    let qh = game.queue.handle();
    let pointer = game.client.pointer.clone().unwrap();
    let constraints = game.client.constraints.as_ref().unwrap();
    let _lock = constraints.lock_pointer(&surface, &pointer, None, Lifetime::Persistent, &qh, ());
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut game]);
    assert!(manager.pointer_constraint_owns_motion(&comp.state));
    manager.on_input(&mut comp.state, motion(at + Point::from((-50.0, 0.0)), 2));
    assert_eq!(manager.pointer_pos(), at, "the locked pointer did not move");
}

/// Mutter folds a frame's motions and sums their relative deltas
/// (clutter-stage.c, clutter_stage_compress_motion): a locked pointer's
/// client gets one relative event carrying every delta exactly, with
/// the newest timestamp, and the pointer still stays put.
#[test]
fn coalesced_relative_motion_sums_every_delta_for_a_locked_pointer() {
    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let mut manager = comp.window_manager();
    let mut game = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut game]);
    let surface = window(&mut game);
    pump(&mut comp, &mut manager, &mut [&mut game]);
    let (_, geometry) = manager.visible_windows()[0].clone();
    let inside: Point<f64, Logical> = (geometry.loc + Point::from((50, 50))).to_f64();
    manager.on_input(
        &mut comp.state,
        ManagerInput::Motion {
            pos: inside,
            time: 1,
        },
    );
    pump(&mut comp, &mut manager, &mut [&mut game]);
    let qh = game.queue.handle();
    let pointer = game.client.pointer.clone().unwrap();
    let _relative = game
        .client
        .relative_manager
        .as_ref()
        .expect("relative-pointer advertised")
        .get_relative_pointer(&pointer, &qh, ());
    let _lock = game
        .client
        .constraints
        .as_ref()
        .expect("pointer-constraints advertised")
        .lock_pointer(&surface, &pointer, None, Lifetime::Persistent, &qh, ());
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut game]);

    // Each backend event is an absolute position plus its raw delta,
    // as the libinput backend reports them.
    let deltas = [
        (1.5, -2.25, 1.25, -2.0),
        (0.125, 0.5, 0.0, 0.375),
        (-3.0, 4.75, -2.5, 4.0),
        (7.0, 0.0, 6.5, -0.125),
    ];
    let mut queue = MotionCoalescer::new();
    let mut target = inside;
    for (i, (dx, dy, ux, uy)) in deltas.into_iter().enumerate() {
        target += Point::from((dx, dy));
        for input in [
            ManagerInput::Motion {
                pos: target,
                time: 2 + i as u32,
            },
            ManagerInput::RelativeMotion {
                delta: (dx, dy).into(),
                delta_unaccel: (ux, uy).into(),
                utime: 3_000 + 1_000 * i as u64,
            },
        ] {
            assert_eq!(queue.absorb(input), None, "motion waits for the frame");
        }
    }
    for input in queue.take(std::time::Instant::now()).into_iter().flatten() {
        manager.on_input(&mut comp.state, input);
    }
    pump(&mut comp, &mut manager, &mut [&mut game]);
    assert_eq!(
        manager.pointer_pos(),
        inside,
        "the locked pointer did not move"
    );
    assert_eq!(
        game.client.relative_raw,
        [(5.625, 3.0, 5.25, 2.25, 6_000)],
        "one relative event, every delta summed exactly"
    );
}

#[test]
fn focused_real_constraints_own_motion_before_native_pressure_accumulates() {
    for locked in [true, false] {
        let mut comp = TestCompositor::new();
        comp.state.set_output_size(1280, 800);
        let mut manager = comp.window_manager();
        let mut app = connect(&mut comp);
        pump(&mut comp, &mut manager, &mut [&mut app]);
        let surface = window(&mut app);
        pump(&mut comp, &mut manager, &mut [&mut app]);
        let (_, geometry) = manager.visible_windows()[0].clone();
        let inside: Point<f64, Logical> = (geometry.loc + Point::from((50, 50))).to_f64();
        manager.on_input(
            &mut comp.state,
            ManagerInput::Motion {
                pos: inside,
                time: 1,
            },
        );
        pump(&mut comp, &mut manager, &mut [&mut app]);
        assert!(app.client.pointer_entered);
        assert!(!manager.pointer_constraint_owns_motion(&comp.state));
        let qh = app.queue.handle();
        let pointer = app.client.pointer.clone().unwrap();
        let _relative = app
            .client
            .relative_manager
            .as_ref()
            .unwrap()
            .get_relative_pointer(&pointer, &qh, ());
        let constraints = app.client.constraints.as_ref().unwrap();
        let lock = locked.then(|| {
            constraints.lock_pointer(&surface, &pointer, None, Lifetime::Persistent, &qh, ())
        });
        let confinement = (!locked).then(|| {
            constraints.confine_pointer(&surface, &pointer, None, Lifetime::Persistent, &qh, ())
        });
        surface.commit();
        pump(&mut comp, &mut manager, &mut [&mut app]);
        assert!(
            manager.pointer_constraint_owns_motion(&comp.state),
            "pending focused constraint must already gate backend barriers"
        );

        let mut pressure = tuna_compositor::corner_pressure::CornerPressure::default();
        let layout = comp.state.hot_corner_outputs();
        // Start with real partial pressure, then the protocol owner's gate
        // disables interception and discards it before a large native hit.
        for time in 0..6 {
            assert!(pressure
                .motion(
                    (0.0, 10.0).into(),
                    (-15.0, 0.0).into(),
                    time,
                    &layout,
                    false,
                    true
                )
                .1
                .is_none());
        }
        let (position, trigger) = pressure.motion(
            (0.0, 10.0).into(),
            (-1000.0, 0.0).into(),
            7,
            &layout,
            false,
            !manager.pointer_constraint_owns_motion(&comp.state),
        );
        assert_eq!(
            position,
            (-1000.0, 10.0).into(),
            "barrier must not trap the constraint owner's motion"
        );
        assert!(
            trigger.is_none(),
            "no pressure action is allowed behind a real constraint"
        );
        manager.on_input(
            &mut comp.state,
            ManagerInput::Motion {
                pos: inside + Point::from((-1000.0, -1000.0)),
                time: 8,
            },
        );
        manager.on_input(
            &mut comp.state,
            ManagerInput::RelativeMotion {
                delta: (-1000.0, -1000.0).into(),
                delta_unaccel: (-900.0, -900.0).into(),
                utime: 9000,
            },
        );
        pump(&mut comp, &mut manager, &mut [&mut app]);
        assert!(manager.pointer_constraint_owns_motion(&comp.state));
        if locked {
            assert_eq!(manager.pointer_pos(), inside);
        } else {
            assert!(geometry.to_f64().contains(manager.pointer_pos()));
        }
        assert_eq!(
            app.client.relative,
            [(-1000.0, -1000.0)],
            "original relative client payload must still arrive"
        );
        if let Some(lock) = lock {
            lock.destroy();
        }
        if let Some(confinement) = confinement {
            confinement.destroy();
        }
        pump(&mut comp, &mut manager, &mut [&mut app]);
        assert!(
            !manager.pointer_constraint_owns_motion(&comp.state),
            "destroying the owner restores native barrier eligibility"
        );
        assert!(
            pressure
                .motion(
                    (0.0, 10.0).into(),
                    (-15.0, 0.0).into(),
                    10,
                    &layout,
                    false,
                    !manager.pointer_constraint_owns_motion(&comp.state)
                )
                .1
                .is_none(),
            "old pressure must not survive constraint ownership"
        );
        assert!(pressure
            .motion(
                (0.0, 10.0).into(),
                (-100.0, 0.0).into(),
                11,
                &layout,
                false,
                !manager.pointer_constraint_owns_motion(&comp.state)
            )
            .1
            .is_some());
    }
}

/// Two fixed 1300x700 windows of one client on a 1280x800 output with
/// Mosaic on: `(front, stashed)`, each its id and surface.
#[allow(clippy::type_complexity)]
fn mosaic_pair(
    comp: &mut TestCompositor,
    manager: &mut WindowManager,
    app: &mut Peer,
) -> ((u64, WlSurface), (u64, WlSurface)) {
    let mut windows = Vec::new();
    for _ in 0..2 {
        let qh = app.queue.handle();
        let compositor = app.client.compositor.as_ref().unwrap();
        let surface = compositor.create_surface(&qh, ());
        let wm = app.client.wm.as_ref().unwrap();
        let xdg = wm.get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg.get_toplevel(&qh, ());
        toplevel.set_min_size(1300, 700);
        toplevel.set_max_size(1300, 700);
        surface.commit();
        std::mem::forget((xdg, toplevel));
        pump(comp, manager, &mut [app]);
        let id = manager.model().focused().expect("a new window has focus");
        assert!(manager.resize_window(id, 1300, 700));
        windows.push((id, surface));
    }
    manager.set_mosaic(true);
    pump(comp, manager, &mut [app]);
    let front = windows.pop().unwrap();
    let stashed = windows.pop().unwrap();
    assert!(manager.mosaic_stash(front.0).is_none());
    assert!(manager.mosaic_stash(stashed.0).is_some());
    (front, stashed)
}

/// Mosaic (#1722): a miniature in the stash cannot lock or confine the
/// pointer, a constraint held in front ends when its window is stashed,
/// and relative motion leaves the pointer's place in the client alone.
#[test]
fn mosaic_miniatures_hold_no_pointer_constraint() {
    for locked in [true, false] {
        let mut comp = TestCompositor::new();
        comp.state.set_output_size(1280, 800);
        let mut manager = comp.window_manager();
        let mut app = connect(&mut comp);
        pump(&mut comp, &mut manager, &mut [&mut app]);
        let ((front, _), (stashed, surface)) = mosaic_pair(&mut comp, &mut manager, &mut app);
        let qh = app.queue.handle();
        let pointer = app.client.pointer.clone().unwrap();
        let constraints = app.client.constraints.clone().unwrap();
        let _lock = locked.then(|| {
            constraints.lock_pointer(&surface, &pointer, None, Lifetime::Persistent, &qh, ())
        });
        let _confinement = (!locked).then(|| {
            constraints.confine_pointer(&surface, &pointer, None, Lifetime::Persistent, &qh, ())
        });
        let _relative = app
            .client
            .relative_manager
            .as_ref()
            .unwrap()
            .get_relative_pointer(&pointer, &qh, ());
        surface.commit();
        let (slot, scale) = manager.mosaic_stash(stashed).unwrap();
        let at = slot.loc.to_f64() + Point::from((100.0, 60.0));
        let motion = |comp: &mut TestCompositor, manager: &mut WindowManager, pos, time| {
            manager.on_input(&mut comp.state, ManagerInput::Motion { pos, time });
        };
        motion(&mut comp, &mut manager, at, 1);
        pump(&mut comp, &mut manager, &mut [&mut app]);
        let local = app.client.pointer_local.expect("the miniature is entered");
        assert!((local.0 - 100.0 / scale).abs() < 0.01, "{local:?}");
        assert!((local.1 - 60.0 / scale).abs() < 0.01, "{local:?}");
        assert!(!manager.pointer_constraint_owns_motion(&comp.state));

        let next = at + Point::from((10.0, 0.0));
        motion(&mut comp, &mut manager, next, 2);
        manager.on_input(
            &mut comp.state,
            ManagerInput::RelativeMotion {
                delta: (10.0, 0.0).into(),
                delta_unaccel: (10.0, 0.0).into(),
                utime: 2000,
            },
        );
        pump(&mut comp, &mut manager, &mut [&mut app]);
        assert_eq!(manager.pointer_pos(), next, "nothing holds the pointer");
        assert_eq!(app.client.locked_events + app.client.confined_events, 0);
        assert_eq!(app.client.relative, [(10.0, 0.0)]);
        let local = app.client.pointer_local.unwrap();
        assert!((local.0 - 110.0 / scale).abs() < 0.01, "{local:?}");

        // In front, once it has sprung there from its miniature, the same
        // constraint works; stashed again it ends.
        assert!(manager.focus(&mut comp.state, Some(stashed)));
        manager.reconcile(&mut comp.state);
        while manager.step_mosaic(1.0 / 60.0) {}
        manager.repick_pointer_window(&mut comp.state);
        pump(&mut comp, &mut manager, &mut [&mut app]);
        let middle: Point<f64, Logical> = (640.0, 300.0).into();
        for time in 3..6 {
            motion(&mut comp, &mut manager, middle, time);
        }
        pump(&mut comp, &mut manager, &mut [&mut app]);
        assert_eq!(app.client.locked_events + app.client.confined_events, 1);
        assert!(manager.pointer_constraint_owns_motion(&comp.state));
        assert!(manager.focus(&mut comp.state, Some(front)));
        manager.reconcile(&mut comp.state);
        assert!(manager.mosaic_stash(stashed).is_some());
        assert!(!manager.pointer_constraint_owns_motion(&comp.state));
        let away = middle + Point::from((50.0, 50.0));
        motion(&mut comp, &mut manager, away, 7);
        pump(&mut comp, &mut manager, &mut [&mut app]);
        assert_eq!(manager.pointer_pos(), away);
        assert!(app.client.unlocked_events + app.client.unconfined_events > 0);
    }
}

/// Mosaic (#1722): a pointer warp names a point of the client's surface;
/// for a miniature that is the matching point of its slot.
#[test]
fn mosaic_pointer_warp_lands_on_the_miniature() {
    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let mut manager = comp.window_manager();
    let mut app = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut app]);
    let (_, (stashed, surface)) = mosaic_pair(&mut comp, &mut manager, &mut app);
    let (slot, scale) = manager.mosaic_stash(stashed).unwrap();
    let pos = slot.loc.to_f64() + Point::from((20.0, 20.0));
    manager.on_input(&mut comp.state, ManagerInput::Motion { pos, time: 1 });
    pump(&mut comp, &mut manager, &mut [&mut app]);
    assert!(app.client.pointer_entered);

    let pointer = app.client.pointer.clone().unwrap();
    app.client.warp.as_ref().unwrap().warp_pointer(
        &surface,
        &pointer,
        650.0,
        350.0,
        app.client.pointer_enter_serial,
    );
    pump(&mut comp, &mut manager, &mut [&mut app]);
    let at = manager.pointer_pos() - slot.loc.to_f64();
    assert!((at.x - 650.0 * scale).abs() < 0.01, "{at:?}");
    assert!((at.y - 350.0 * scale).abs() < 0.01, "{at:?}");
    let local = app.client.pointer_local.unwrap();
    assert!((local.0 - 650.0).abs() < 0.01, "{local:?}");
    assert!((local.1 - 350.0).abs() < 0.01, "{local:?}");
}

/// Real layer protocol, nonzero global origin, committed constraint
/// regions, activation events and unchanged raw relative payload.
#[test]
fn layer_constraints_use_actual_origin_and_commit_regions_before_activation() {
    for locked in [true, false] {
        for lifetime in [Lifetime::Persistent, Lifetime::Oneshot] {
            let mut comp = TestCompositor::new();
            comp.state.set_output_size(1280, 800);
            comp.state.set_output_location("tuna-0", (-400, 100));
            let mut manager = comp.window_manager();
            // Layer-shell is the supervised shell's alone (#1048).
            let mut app = connect_shell(&mut comp);
            pump(&mut comp, &mut manager, &mut [&mut app]);
            let qh = app.queue.handle();
            let surface = app
                .client
                .compositor
                .as_ref()
                .unwrap()
                .create_surface(&qh, ());
            app.client.layer_surface = Some(surface.clone());
            let layer = app.client.layer_shell.as_ref().unwrap().get_layer_surface(
                &surface,
                None,
                Layer::Overlay,
                "constraint-test".into(),
                &qh,
                (),
            );
            layer.set_size(128, 128);
            layer.set_anchor(Anchor::Top | Anchor::Left);
            layer.set_exclusive_zone(0);
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            surface.commit();
            pump(&mut comp, &mut manager, &mut [&mut app]);
            let inside: Point<f64, Logical> = (-390.0, 110.0).into();
            manager.on_input(
                &mut comp.state,
                ManagerInput::Motion {
                    pos: inside,
                    time: 1,
                },
            );
            pump(&mut comp, &mut manager, &mut [&mut app]);
            assert_eq!(app.client.pointer_local, Some((10.0, 10.0)));
            let region = app
                .client
                .compositor
                .as_ref()
                .unwrap()
                .create_region(&qh, ());
            region.add(20, 20, 40, 40);
            let pointer = app.client.pointer.as_ref().unwrap();
            let _relative = app
                .client
                .relative_manager
                .as_ref()
                .unwrap()
                .get_relative_pointer(pointer, &qh, ());
            let constraints = app.client.constraints.as_ref().unwrap();
            let lock = locked.then(|| {
                constraints.lock_pointer(&surface, pointer, Some(&region), lifetime, &qh, ())
            });
            let confinement = (!locked).then(|| {
                constraints.confine_pointer(&surface, pointer, Some(&region), lifetime, &qh, ())
            });
            surface.commit();
            pump(&mut comp, &mut manager, &mut [&mut app]);
            assert!(
                !manager.pointer_constraint_owns_motion(&comp.state),
                "outside-region registration cannot own motion"
            );
            manager.on_input(
                &mut comp.state,
                ManagerInput::Motion {
                    pos: (-370.0, 130.0).into(),
                    time: 2,
                },
            );
            pump(&mut comp, &mut manager, &mut [&mut app]);
            assert_eq!(app.client.locked_events + app.client.confined_events, 0);
            assert!(
                manager.pointer_constraint_owns_motion(&comp.state),
                "eligible pending constraint gates the next native motion"
            );
            // The actual committed input region is narrower than the layer.
            surface.set_input_region(Some(&region));
            surface.commit();
            pump(&mut comp, &mut manager, &mut [&mut app]);
            manager.on_input(
                &mut comp.state,
                ManagerInput::Motion {
                    pos: (-1000.0, -1000.0).into(),
                    time: 3,
                },
            );
            manager.on_input(
                &mut comp.state,
                ManagerInput::RelativeMotion {
                    delta: (-630.0, -1130.0).into(),
                    delta_unaccel: (-600.0, -1100.0).into(),
                    utime: 0x1_0000_1234,
                },
            );
            pump(&mut comp, &mut manager, &mut [&mut app]);
            assert_eq!(app.client.locked_events + app.client.confined_events, 1);
            if locked {
                assert_eq!(manager.pointer_pos(), (-370.0, 130.0).into());
            } else {
                assert!(manager.pointer_pos().x >= -380.0 && manager.pointer_pos().x < -340.0);
                assert!(manager.pointer_pos().y >= 120.0 && manager.pointer_pos().y < 160.0);
            }
            assert_eq!(
                app.client.relative_raw,
                [(-630.0, -1130.0, -600.0, -1100.0, 0x1_0000_1234)]
            );
            if !locked {
                manager.on_input(
                    &mut comp.state,
                    ManagerInput::Motion {
                        pos: (1000.0, 135.0).into(),
                        time: 4,
                    },
                );
                pump(&mut comp, &mut manager, &mut [&mut app]);
                assert!(manager.pointer_pos().x < -340.0 && manager.pointer_pos().x > -341.0);
                assert!(
                    app.client.pointer_entered,
                    "a valid negative-origin subpixel edge must retain actual layer focus"
                );
                assert!(manager.pointer_constraint_owns_motion(&comp.state));
                manager.on_input(
                    &mut comp.state,
                    ManagerInput::RelativeMotion {
                        delta: (1370.0, 0.0).into(),
                        delta_unaccel: (1300.0, 0.0).into(),
                        utime: 0x1_0000_5678,
                    },
                );
                pump(&mut comp, &mut manager, &mut [&mut app]);
                assert_eq!(
                    app.client.relative_raw.last(),
                    Some(&(1370.0, 0.0, 1300.0, 0.0, 0x1_0000_5678))
                );
            }
            let empty = app
                .client
                .compositor
                .as_ref()
                .unwrap()
                .create_region(&qh, ());
            if let Some(lock) = &lock {
                lock.set_region(Some(&empty));
            }
            if let Some(confinement) = &confinement {
                confinement.set_region(Some(&empty));
            }
            pump(&mut comp, &mut manager, &mut [&mut app]);
            manager.on_input(
                &mut comp.state,
                ManagerInput::Motion {
                    pos: (-365.0, 135.0).into(),
                    time: 4,
                },
            );
            pump(&mut comp, &mut manager, &mut [&mut app]);
            assert_eq!(
                app.client.unlocked_events + app.client.unconfined_events,
                0,
                "pending region update must not apply before surface commit"
            );
            surface.commit();
            pump(&mut comp, &mut manager, &mut [&mut app]);
            manager.on_input(
                &mut comp.state,
                ManagerInput::Motion {
                    pos: (-365.0, 135.0).into(),
                    time: 5,
                },
            );
            pump(&mut comp, &mut manager, &mut [&mut app]);
            assert_eq!(app.client.unlocked_events + app.client.unconfined_events, 1);
            assert!(!manager.pointer_constraint_owns_motion(&comp.state));
            if lifetime == Lifetime::Persistent {
                if let Some(lock) = &lock {
                    lock.set_region(Some(&region));
                }
                if let Some(confinement) = &confinement {
                    confinement.set_region(Some(&region));
                }
                surface.commit();
                pump(&mut comp, &mut manager, &mut [&mut app]);
                manager.on_input(
                    &mut comp.state,
                    ManagerInput::Motion {
                        pos: (-365.0, 135.0).into(),
                        time: 6,
                    },
                );
                pump(&mut comp, &mut manager, &mut [&mut app]);
                assert_eq!(app.client.locked_events + app.client.confined_events, 2);
            } else {
                manager.on_input(
                    &mut comp.state,
                    ManagerInput::Motion {
                        pos: (-365.0, 135.0).into(),
                        time: 6,
                    },
                );
                pump(&mut comp, &mut manager, &mut [&mut app]);
                assert_eq!(
                    app.client.locked_events + app.client.confined_events,
                    1,
                    "oneshot object is defunct after deactivation"
                );
            }
            if let Some(lock) = lock {
                lock.destroy();
            }
            if let Some(confinement) = confinement {
                confinement.destroy();
            }
            layer.destroy();
            surface.destroy();
            pump(&mut comp, &mut manager, &mut [&mut app]);
        }
    }
}

#[test]
fn unavailable_input_methods_cannot_inject_or_retire_the_live_resource() {
    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let mut manager = comp.window_manager();
    let mut owner = connect_ime_bridge(&mut comp);
    let mut app = connect(&mut comp);
    let mut foreign = connect_ime_bridge(&mut comp);
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut app, &mut owner, &mut foreign],
    );
    let im = owner
        .client
        .input_method_manager
        .as_ref()
        .unwrap()
        .get_input_method(
            owner.client.seat.as_ref().unwrap(),
            &owner.queue.handle(),
            (),
        );
    let text = app
        .client
        .text_input_manager
        .as_ref()
        .unwrap()
        .get_text_input(app.client.seat.as_ref().unwrap(), &app.queue.handle(), ());
    let _surface = window(&mut app);
    text.enable();
    text.commit();
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut app, &mut owner, &mut foreign],
    );
    let epoch = owner.client.ime_done;
    assert!(epoch > 0);
    let enters = app.client.text_enters;
    let rejected = foreign
        .client
        .input_method_manager
        .as_ref()
        .unwrap()
        .get_input_method(
            foreign.client.seat.as_ref().unwrap(),
            &foreign.queue.handle(),
            (),
        );
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut app, &mut owner, &mut foreign],
    );
    assert!(
        foreign.client.ime_unavailable,
        "the newcomer, not the live owner, is unavailable"
    );
    assert_eq!(
        app.client.text_enters, enters,
        "unavailable creation must not re-enter the live field"
    );
    assert!(!owner.client.ime_unavailable);
    assert_eq!(
        owner.client.ime_done, epoch,
        "a newcomer cannot reset the live done epoch"
    );
    app.client.committed.clear();
    app.client.preedits.clear();
    let leaves = app.client.text_leaves;
    rejected.commit_string("foreign".into());
    rejected.set_preedit_string("foreign".into(), 0, 0);
    rejected.delete_surrounding_text(1, 1);
    rejected.commit(epoch);
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut app, &mut owner, &mut foreign],
    );
    assert!(app.client.committed.is_empty());
    assert!(app.client.preedits.is_empty());
    rejected.destroy();
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut app, &mut owner, &mut foreign],
    );
    assert_eq!(
        app.client.text_leaves, leaves,
        "foreign destruction cannot retire the live field"
    );
    im.commit_string("owner".into());
    im.commit(epoch);
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut app, &mut owner, &mut foreign],
    );
    assert_eq!(app.client.committed, ["owner"]);

    // Resource identity, not merely connection identity, owns the seat.
    let duplicate = owner
        .client
        .input_method_manager
        .as_ref()
        .unwrap()
        .get_input_method(
            owner.client.seat.as_ref().unwrap(),
            &owner.queue.handle(),
            (),
        );
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    assert!(owner.client.ime_unavailable);
    assert_eq!(
        app.client.text_enters, enters,
        "same-client unavailable creation must not re-enter the field"
    );
    app.client.committed.clear();
    duplicate.commit_string("same-client impostor".into());
    duplicate.commit(epoch);
    duplicate.destroy();
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    assert!(app.client.committed.is_empty());
    assert_eq!(app.client.text_leaves, leaves);
    im.commit_string("still owner".into());
    im.commit(epoch);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    assert_eq!(app.client.committed, ["still owner"]);

    // A real owner's destruction releases the seat for a fresh resource.
    im.destroy();
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    owner.client.ime_unavailable = false;
    owner.client.ime_done = 0;
    let replacement = owner
        .client
        .input_method_manager
        .as_ref()
        .unwrap()
        .get_input_method(
            owner.client.seat.as_ref().unwrap(),
            &owner.queue.handle(),
            (),
        );
    text.enable();
    text.commit();
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    assert!(!owner.client.ime_unavailable);
    app.client.committed.clear();
    replacement.commit_string("replacement".into());
    replacement.commit(owner.client.ime_done);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    assert_eq!(app.client.committed, ["replacement"]);
}

#[test]
fn inert_input_method_new_ids_have_no_role_events_or_grab_side_effects() {
    for (same_client, parent_first) in [(false, false), (false, true), (true, false), (true, true)]
    {
        let mut comp = TestCompositor::new();
        comp.state.set_output_size(1280, 800);
        let mut manager = comp.window_manager();
        let mut owner = connect_ime_bridge(&mut comp);
        let mut app = connect(&mut comp);
        let mut foreign = connect_ime_bridge(&mut comp);
        pump(
            &mut comp,
            &mut manager,
            &mut [&mut app, &mut owner, &mut foreign],
        );
        let im = owner
            .client
            .input_method_manager
            .as_ref()
            .unwrap()
            .get_input_method(
                owner.client.seat.as_ref().unwrap(),
                &owner.queue.handle(),
                (),
            );
        let text = app
            .client
            .text_input_manager
            .as_ref()
            .unwrap()
            .get_text_input(app.client.seat.as_ref().unwrap(), &app.queue.handle(), ());
        let _surface = window(&mut app);
        text.enable();
        text.commit();
        pump(
            &mut comp,
            &mut manager,
            &mut [&mut app, &mut owner, &mut foreign],
        );
        let _owner_grab = im.grab_keyboard(&owner.queue.handle(), ());
        pump(
            &mut comp,
            &mut manager,
            &mut [&mut app, &mut owner, &mut foreign],
        );
        assert!(owner.client.ime_grab_events > 0);
        let grab_events = owner.client.ime_grab_events;
        let leaves = app.client.text_leaves;
        let target = if same_client {
            &mut owner
        } else {
            &mut foreign
        };
        let rejected = target
            .client
            .input_method_manager
            .as_ref()
            .unwrap()
            .get_input_method(
                target.client.seat.as_ref().unwrap(),
                &target.queue.handle(),
                (),
            );
        let surface = target
            .client
            .compositor
            .as_ref()
            .unwrap()
            .create_surface(&target.queue.handle(), ());
        let popup = rejected.get_input_popup_surface(&surface, &target.queue.handle(), ());
        let inert_grab = rejected.grab_keyboard(&target.queue.handle(), ());
        pump(
            &mut comp,
            &mut manager,
            &mut [&mut app, &mut owner, &mut foreign],
        );
        assert_eq!(
            owner.client.ime_grab_events, grab_events,
            "inert children must emit no keymap/repeat/modifiers"
        );
        assert_eq!(foreign.client.ime_grab_events, 0);
        assert_eq!(
            owner.client.ime_popup_events + foreign.client.ime_popup_events,
            0
        );
        assert_eq!(app.client.text_leaves, leaves);
        let backend = wayland_server::Resource::handle(&comp.state.first_toplevel_surface())
            .upgrade()
            .unwrap();
        let client = if same_client {
            owner.server.id()
        } else {
            foreign.server.id()
        };
        let popup_id = backend
            .object_for_protocol_id(
                client.clone(),
                <ZwpInputPopupSurfaceV2 as wayland_client::Proxy>::interface(),
                wayland_client::Proxy::id(&popup).protocol_id(),
            )
            .unwrap();
        let grab_id = backend
            .object_for_protocol_id(
                client,
                <ZwpInputMethodKeyboardGrabV2 as wayland_client::Proxy>::interface(),
                wayland_client::Proxy::id(&inert_grab).protocol_id(),
            )
            .unwrap();
        if !parent_first {
            inert_grab.release();
            popup.destroy();
        }
        rejected.destroy();
        pump(
            &mut comp,
            &mut manager,
            &mut [&mut app, &mut owner, &mut foreign],
        );
        assert!(
            backend.object_info(popup_id).is_err(),
            "inert popup must retire in either destructor order"
        );
        assert!(
            backend.object_info(grab_id).is_err(),
            "inert grab must retire in either destructor order"
        );
        let keys = owner.client.ime_keys;
        manager.keyboard_key(&mut comp.state, 30, true, 1);
        manager.keyboard_key(&mut comp.state, 30, false, 2);
        pump(
            &mut comp,
            &mut manager,
            &mut [&mut app, &mut owner, &mut foreign],
        );
        assert_eq!(
            owner.client.ime_keys,
            keys + 2,
            "inert child destruction must leave the real grab installed"
        );
        assert_eq!(foreign.client.ime_keys, 0);
        assert_eq!(app.client.text_leaves, leaves);
        im.commit_string("still owned".into());
        im.commit(owner.client.ime_done);
        pump(
            &mut comp,
            &mut manager,
            &mut [&mut app, &mut owner, &mut foreign],
        );
        assert_eq!(app.client.committed, ["still owned"]);
        // Ignoring the popup request did not reserve its surface's role.
        let target = if same_client {
            &mut owner
        } else {
            &mut foreign
        };
        let xdg = target.client.wm.as_ref().unwrap().get_xdg_surface(
            &surface,
            &target.queue.handle(),
            (),
        );
        let _top = xdg.get_toplevel(&target.queue.handle(), ());
        surface.commit();
        pump(
            &mut comp,
            &mut manager,
            &mut [&mut app, &mut owner, &mut foreign],
        );
    }
}

#[test]
fn ordinary_and_spoofed_clients_cannot_discover_or_force_bind_privileged_input_managers() {
    for (spoof_identity, force_vk) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut comp = TestCompositor::new();
        let mut manager = comp.window_manager();
        let mut app = connect(&mut comp);
        pump(&mut comp, &mut manager, &mut [&mut app]);
        assert!(app.client.input_method_manager.is_none());
        assert!(app.client.vk_manager.is_none());
        assert!(app.client.vk_manager_name.is_none());
        assert!(
            app.client.input_method_name.is_none(),
            "hidden before any bridge claims the seat"
        );
        if spoof_identity {
            let surface = app
                .client
                .compositor
                .as_ref()
                .unwrap()
                .create_surface(&app.queue.handle(), ());
            let xdg =
                app.client
                    .wm
                    .as_ref()
                    .unwrap()
                    .get_xdg_surface(&surface, &app.queue.handle(), ());
            let top = xdg.get_toplevel(&app.queue.handle(), ());
            top.set_app_id("tuna-ibus-bridge".into());
            top.set_title("tuna-ibus-bridge".into());
            surface.commit();
            pump(&mut comp, &mut manager, &mut [&mut app]);
            assert!(
                app.client.input_method_manager.is_none(),
                "application metadata cannot confer transport authority"
            );
        }
        // Both connections originate from this same executable and PID.
        // Only the server-owned private connection is authorized.
        let mut bridge = connect_ime_bridge(&mut comp);
        pump(&mut comp, &mut manager, &mut [&mut app, &mut bridge]);
        let (_forced_im, _forced_vk) = if force_vk {
            let name = bridge
                .client
                .vk_manager_name
                .expect("authorized bridge sees VK manager");
            (
                None,
                Some(app.registry.bind::<ZwpVirtualKeyboardManagerV1, _, _>(
                    name,
                    1,
                    &app.queue.handle(),
                    (),
                )),
            )
        } else {
            let name = bridge
                .client
                .input_method_name
                .expect("authorized bridge sees IM manager");
            (
                Some(app.registry.bind::<ZwpInputMethodManagerV2, _, _>(
                    name,
                    1,
                    &app.queue.handle(),
                    (),
                )),
                None,
            )
        };
        let mut denied = false;
        for _ in 0..ROUNDS {
            let _ = app.queue.flush();
            comp.pump();
            if let Some(guard) = app.queue.prepare_read() {
                let _ = guard.read();
            }
            let _ = app.queue.dispatch_pending(&mut app.client);
            if app._conn.backend().last_error().is_some() {
                denied = true;
                break;
            }
        }
        assert!(
            denied,
            "knowing the private global name must not bypass forced-bind admission"
        );
        // libwayland can expose wl_display.invalid_object (code zero) as a
        // terminal I/O error. Check connection death, not its error variant.
        assert!(app._conn.backend().last_error().is_some());
        assert!(
            bridge._conn.backend().last_error().is_none(),
            "denial does not retire the admitted connection"
        );
        let _owner = bridge
            .client
            .input_method_manager
            .as_ref()
            .unwrap()
            .get_input_method(
                bridge.client.seat.as_ref().unwrap(),
                &bridge.queue.handle(),
                (),
            );
        pump(&mut comp, &mut manager, &mut [&mut bridge]);
        assert!(
            !bridge.client.ime_unavailable,
            "denied public client never wins first ownership"
        );
    }
}

#[test]
fn a_copied_helper_on_a_public_connection_cannot_claim_input_method_authority() {
    if let Some(name) = std::env::var_os("TUNA_TEST_IM_DENIAL_GLOBAL") {
        let connection = Connection::connect_to_env().expect("inherited ordinary socket");
        let mut queue = connection.new_event_queue::<Client>();
        let registry = connection.display().get_registry(&queue.handle(), ());
        let mut client = Client::default();
        queue.roundtrip(&mut client).unwrap();
        assert!(
            client.input_method_manager.is_none(),
            "copy sees no privileged global"
        );
        assert!(client.vk_manager.is_none());
        let name = name.to_str().unwrap().parse::<u32>().unwrap();
        let _forced: ZwpInputMethodManagerV2 = registry.bind(name, 1, &queue.handle(), ());
        assert!(
            queue.roundtrip(&mut client).is_err(),
            "copy cannot force-bind a known private global"
        );
        assert!(connection.backend().last_error().is_some());
        return;
    }
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let mut bridge = connect_ime_bridge(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut bridge]);
    let name = bridge.client.input_method_name.unwrap();
    let directory = tempfile::tempdir().unwrap();
    let copy = directory.path().join("tuna-ibus-bridge");
    // `cp` writes it, so it runs without ETXTBSY (#3276).
    let copied = std::process::Command::new("cp")
        .arg(std::env::current_exe().unwrap())
        .arg(&copy)
        .status();
    assert!(copied.unwrap().success());
    let (server, stream) = UnixStream::pair().unwrap();
    comp.add_client(server);
    // Same executable bytes under a spoofed helper name, in a distinct real
    // process. Only this public connection is passed; no trusted marker is.
    let mut child = std::process::Command::new(copy)
        .args([
            "--exact",
            "a_copied_helper_on_a_public_connection_cannot_claim_input_method_authority",
            "--nocapture",
        ])
        .env("TUNA_TEST_IM_DENIAL_GLOBAL", name.to_string())
        .env("WAYLAND_SOCKET", "0")
        .stdin(std::process::Stdio::from(std::os::fd::OwnedFd::from(
            stream,
        )))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        comp.pump();
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if std::time::Instant::now() >= deadline {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            panic!(
                "copied helper missed its deadline: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "copied helper failed its denial checks:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let _owner = bridge
        .client
        .input_method_manager
        .as_ref()
        .unwrap()
        .get_input_method(
            bridge.client.seat.as_ref().unwrap(),
            &bridge.queue.handle(),
            (),
        );
    pump(&mut comp, &mut manager, &mut [&mut bridge]);
    assert!(!bridge.client.ime_unavailable);
}

struct CompositorKeyboardGrab {
    start: smithay::input::keyboard::GrabStartData<tuna_compositor::State>,
    keys: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    unsets: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl smithay::input::keyboard::KeyboardGrab<tuna_compositor::State> for CompositorKeyboardGrab {
    fn input(
        &mut self,
        _: &mut tuna_compositor::State,
        _: &mut smithay::input::keyboard::KeyboardInnerHandle<'_, tuna_compositor::State>,
        _: smithay::input::keyboard::Keycode,
        _: smithay::backend::input::KeyState,
        _: Option<smithay::input::keyboard::ModifiersState>,
        _: smithay::utils::Serial,
        _: u32,
    ) {
        self.keys.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    fn set_focus(
        &mut self,
        state: &mut tuna_compositor::State,
        handle: &mut smithay::input::keyboard::KeyboardInnerHandle<'_, tuna_compositor::State>,
        focus: Option<wayland_server::protocol::wl_surface::WlSurface>,
        serial: smithay::utils::Serial,
    ) {
        handle.set_focus(state, focus, serial);
    }

    fn start_data(&self) -> &smithay::input::keyboard::GrabStartData<tuna_compositor::State> {
        &self.start
    }

    fn unset(&mut self, _: &mut tuna_compositor::State) {
        self.unsets
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

fn parent_destroy_journey(compositor_replaces_grab: bool) {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let mut manager = comp.window_manager();
    let mut owner = connect_ime_bridge(&mut comp);
    let mut app = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    let im = owner
        .client
        .input_method_manager
        .as_ref()
        .unwrap()
        .get_input_method(
            owner.client.seat.as_ref().unwrap(),
            &owner.queue.handle(),
            (),
        );
    let text = app
        .client
        .text_input_manager
        .as_ref()
        .unwrap()
        .get_text_input(app.client.seat.as_ref().unwrap(), &app.queue.handle(), ());
    let _surface = window(&mut app);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    let popup_surface = owner
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&owner.queue.handle(), ());
    let _popup = im.get_input_popup_surface(&popup_surface, &owner.queue.handle(), ());
    let _grab = im.grab_keyboard(&owner.queue.handle(), ());
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    text.set_cursor_rectangle(10, 20, 2, 15);
    text.commit();
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    assert!(
        owner.client.ime_popup_events > 0,
        "live popup must receive the real cursor rectangle"
    );
    manager.keyboard_key(&mut comp.state, 30, true, 1);
    manager.keyboard_key(&mut comp.state, 30, false, 2);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    assert_eq!(
        owner.client.ime_keys, 2,
        "live grab must receive real keys before retirement"
    );
    let keys = Arc::new(AtomicUsize::new(0));
    let unsets = Arc::new(AtomicUsize::new(0));
    let keyboard = comp.test_seat().get_keyboard().unwrap();
    let compositor_serial = smithay::utils::SERIAL_COUNTER.next_serial();
    if compositor_replaces_grab {
        keyboard.set_grab(
            &mut comp.state,
            CompositorKeyboardGrab {
                start: smithay::input::keyboard::GrabStartData { focus: None },
                keys: keys.clone(),
                unsets: unsets.clone(),
            },
            compositor_serial,
        );
        manager.keyboard_key(&mut comp.state, 48, true, 3);
        manager.keyboard_key(&mut comp.state, 48, false, 4);
        pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
        assert_eq!(keys.load(Ordering::SeqCst), 2);
        assert_eq!(owner.client.ime_keys, 2);
    }
    let popup_events = owner.client.ime_popup_events;
    let backend = wayland_server::Resource::handle(&comp.state.first_toplevel_surface())
        .upgrade()
        .unwrap();
    let popup_id = backend
        .object_for_protocol_id(
            owner.server.id(),
            <ZwpInputPopupSurfaceV2 as wayland_client::Proxy>::interface(),
            wayland_client::Proxy::id(&_popup).protocol_id(),
        )
        .expect("live popup is a real server resource");
    let grab_id = backend
        .object_for_protocol_id(
            owner.server.id(),
            <ZwpInputMethodKeyboardGrabV2 as wayland_client::Proxy>::interface(),
            wayland_client::Proxy::id(&_grab).protocol_id(),
        )
        .expect("live keyboard grab is a real server resource");
    // Deliberately keep both child proxies: the parent's destructor must
    // retire its children without relying on explicit child releases.
    im.destroy();
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    if compositor_replaces_grab {
        assert!(
            keyboard.has_grab(compositor_serial),
            "old IM cannot cancel the compositor's replacement grab"
        );
        assert_eq!(unsets.load(Ordering::SeqCst), 0);
    } else {
        assert!(
            !keyboard.is_grabbed(),
            "destroying the owning IM must release its live keyboard grab"
        );
    }
    assert!(
        backend.object_info(popup_id).is_err(),
        "parent destruction must destroy the real popup resource"
    );
    assert!(
        backend.object_info(grab_id).is_err(),
        "parent destruction must destroy the real grab resource"
    );
    manager.keyboard_key(&mut comp.state, 46, true, 5);
    manager.keyboard_key(&mut comp.state, 46, false, 6);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    assert_eq!(
        owner.client.ime_keys, 2,
        "retired child must receive no more keys"
    );
    if compositor_replaces_grab {
        assert_eq!(
            keys.load(Ordering::SeqCst),
            4,
            "compositor replacement still consumes real keys"
        );
    }
    let replacement = owner
        .client
        .input_method_manager
        .as_ref()
        .unwrap()
        .get_input_method(
            owner.client.seat.as_ref().unwrap(),
            &owner.queue.handle(),
            (),
        );
    text.enable();
    text.set_cursor_rectangle(70, 80, 3, 16);
    text.commit();
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    assert_eq!(
        owner.client.ime_popup_events, popup_events,
        "new IM must not reactivate its predecessor's popup"
    );
    replacement.commit_string("replacement after child retirement".into());
    replacement.commit(owner.client.ime_done);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    assert_eq!(app.client.committed, ["replacement after child retirement"]);
    if compositor_replaces_grab {
        assert!(keyboard.has_grab(compositor_serial));
        assert_eq!(unsets.load(Ordering::SeqCst), 0);
    } else {
        let _replacement_grab = replacement.grab_keyboard(&owner.queue.handle(), ());
        pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
        manager.keyboard_key(&mut comp.state, 32, true, 7);
        manager.keyboard_key(&mut comp.state, 32, false, 8);
        pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
        assert_eq!(
            owner.client.ime_keys, 4,
            "new owner can install and consume its own grab"
        );
    }
    assert!(owner._conn.backend().last_error().is_none());
    assert!(app._conn.backend().last_error().is_none());
}

#[test]
fn input_method_parent_destroy_retires_live_grab_and_popup_before_replacement() {
    parent_destroy_journey(false);
}

#[test]
fn input_method_parent_destroy_preserves_a_compositor_replacement_grab() {
    parent_destroy_journey(true);
}

#[test]
fn authorized_virtual_keyboard_returns_keys_without_retiring_the_input_method_grab() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let mut manager = comp.window_manager();
    let mut owner = connect_ime_bridge(&mut comp);
    let mut app = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    assert!(app.client.vk_manager.is_none());
    let im = owner
        .client
        .input_method_manager
        .as_ref()
        .unwrap()
        .get_input_method(
            owner.client.seat.as_ref().unwrap(),
            &owner.queue.handle(),
            (),
        );
    let _text = app
        .client
        .text_input_manager
        .as_ref()
        .unwrap()
        .get_text_input(app.client.seat.as_ref().unwrap(), &app.queue.handle(), ());
    let _surface = window(&mut app);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    let vk = owner
        .client
        .vk_manager
        .as_ref()
        .unwrap()
        .create_virtual_keyboard(
            owner.client.seat.as_ref().unwrap(),
            &owner.queue.handle(),
            (),
        );
    owner.client.vk = Some(vk.clone());
    let _grab = im.grab_keyboard(&owner.queue.handle(), ());
    // The real IM keymap FD is forwarded into this VK by the client event
    // handler, exactly as the supervised bridge initializes returned keys.
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    let keyboard = comp.test_seat().get_keyboard().unwrap();
    let grab_serial = keyboard.with_grab(|serial, _| serial).unwrap();
    let repeat_events = owner.client.ime_repeat_events.len();
    let live_repeat = *owner
        .client
        .ime_repeat_events
        .last()
        .expect("real live IM repeat info");
    assert!(live_repeat.0 > 0 && live_repeat.1 >= 0);
    let mut physical_events = 0;
    for (key, pressed, time) in [(30, true, 1), (30, false, 2), (48, true, 3), (48, false, 4)] {
        manager.keyboard_key(&mut comp.state, key, pressed, time);
        pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
        physical_events += 1;
        assert_eq!(
            owner.client.ime_keys, physical_events,
            "continued physical input still reaches the live IM grab"
        );
        vk.key(time, key, u32::from(pressed));
        pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
        assert_eq!(
            owner.client.ime_keys, physical_events,
            "returned key must not loop back into the IM"
        );
        assert!(
            keyboard.has_grab(grab_serial),
            "returning one key must not retire or replace the IM grab"
        );
    }
    assert_eq!(
        app.client.keyboard_keys,
        [
            (30, wl_keyboard::KeyState::Pressed),
            (30, wl_keyboard::KeyState::Released),
            (48, wl_keyboard::KeyState::Pressed),
            (48, wl_keyboard::KeyState::Released),
        ]
    );
    im.commit_string("still active after returned keys".into());
    im.commit(owner.client.ime_done);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    assert_eq!(app.client.committed, ["still active after returned keys"]);
    assert_eq!(
        owner.client.ime_repeat_events.len(),
        repeat_events,
        "returned keys must not pause or rearm the IM repeat clock"
    );
    assert_eq!(owner.client.ime_repeat_events.last(), Some(&live_repeat));
    let keys = Arc::new(AtomicUsize::new(0));
    let unsets = Arc::new(AtomicUsize::new(0));
    let serial = smithay::utils::SERIAL_COUNTER.next_serial();
    keyboard.set_grab(
        &mut comp.state,
        CompositorKeyboardGrab {
            start: smithay::input::keyboard::GrabStartData { focus: None },
            keys: keys.clone(),
            unsets: unsets.clone(),
        },
        serial,
    );
    vk.key(5, 46, 1);
    vk.key(6, 46, 0);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    assert_eq!(
        keys.load(Ordering::SeqCst),
        2,
        "returned keys must honor a non-IM compositor grab"
    );
    assert_eq!(unsets.load(Ordering::SeqCst), 0);
    assert!(keyboard.has_grab(serial));
    assert_eq!(owner.client.ime_keys, physical_events);
    assert_eq!(
        app.client.keyboard_keys.len(),
        4,
        "the bridge cannot bypass a compositor grab"
    );
    assert_eq!(
        owner.client.ime_repeat_events.last(),
        Some(&(0, 0)),
        "permanent grab replacement pauses the retired IM repeat owner"
    );
    let retired_repeat_events = owner.client.ime_repeat_events.len();
    keyboard.change_repeat_info(37, 420);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    assert_eq!(
        owner.client.ime_repeat_events.len(),
        retired_repeat_events,
        "settings cannot rearm a retired IM grab"
    );
    assert_eq!(owner.client.ime_repeat_events.last(), Some(&(0, 0)));
    let grab_events = owner.client.ime_grab_events;
    let denied_grab = im.grab_keyboard(&owner.queue.handle(), ());
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    assert!(
        keyboard.has_grab(serial),
        "a late standard GetGrab must not replace the compositor grab"
    );
    assert_eq!(unsets.load(Ordering::SeqCst), 0);
    assert_eq!(
        owner.client.ime_grab_events, grab_events,
        "denied GetGrab must initialize an inert child without metadata"
    );
    denied_grab.release();
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    assert!(
        keyboard.has_grab(serial),
        "releasing a denied child must not unset the compositor grab"
    );
    manager.keyboard_key(&mut comp.state, 50, true, 7);
    manager.keyboard_key(&mut comp.state, 50, false, 8);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    assert_eq!(
        keys.load(Ordering::SeqCst),
        4,
        "compositor grab continues consuming physical keys after denial"
    );
    im.destroy();
    pump(&mut comp, &mut manager, &mut [&mut app, &mut owner]);
    assert!(keyboard.has_grab(serial));
    assert_eq!(unsets.load(Ordering::SeqCst), 0);
    assert!(owner._conn.backend().last_error().is_none());
    assert!(app._conn.backend().last_error().is_none());
}
