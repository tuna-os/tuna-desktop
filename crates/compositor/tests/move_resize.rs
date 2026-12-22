//! Interactive move and resize (#58), as GTK header bars drive them.
//!
//! A CSD client starts a move with xdg_toplevel.move and a resize with
//! xdg_toplevel.resize; the compositor then owns the pointer until the
//! button is released. Super+drag moves any window, and dropping a moved
//! window on the top edge maximizes it (GNOME snapping). A real client
//! drives every case. Conventions follow `windows.rs`.

use std::os::unix::net::UnixStream;

use smithay::utils::{Logical, Point};
use tuna_compositor::focus_policy::FocusPolicy;
use tuna_compositor::windows::{
    ManagerInput, WindowLayout, WindowManager, ALT_LEFT_KEYCODE, MIN_WINDOW_SIZE,
    SUPER_LEFT_KEYCODE,
};
use tuna_compositor::TestCompositor;
use wayland_client::{
    protocol::{
        wl_callback::WlCallback,
        wl_compositor::WlCompositor,
        wl_display::WlDisplay,
        wl_keyboard::{Event as KeyEvent, WlKeyboard},
        wl_pointer::{Event as PointerEvent, WlPointer},
        wl_registry::WlRegistry,
        wl_seat::WlSeat,
        wl_surface::WlSurface,
    },
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_protocols::xdg::shell::client::{
    xdg_popup::{Event as PopupEvent, XdgPopup},
    xdg_positioner::XdgPositioner,
    xdg_surface::XdgSurface,
    xdg_toplevel::{Event as ToplevelEvent, ResizeEdge, XdgToplevel},
    xdg_wm_base::XdgWmBase,
};

const PUMP_ROUNDS: usize = 200;
const BTN_LEFT: u32 = 0x110;

#[derive(Default)]
struct Client {
    compositor: Option<WlCompositor>,
    seat: Option<WlSeat>,
    xdg_base: Option<XdgWmBase>,
    keyboard: Option<WlKeyboard>,
    pointer: Option<WlPointer>,
    synced: bool,
    popup_configure: Option<(i32, i32, i32, i32)>,
    popup_done: bool,
    /// Surface ids the pointer entered, in order.
    pointer_entered: Vec<u32>,
    /// Pointer button presses delivered (any surface).
    presses: u32,
    press_serial: u32,
    releases: u32,
    /// Surface ids keyboard focus entered, in order.
    keyboard_entered: Vec<u32>,
    /// Every toplevel configure size, in order.
    sizes: Vec<(i32, i32)>,
    /// States on the most recent toplevel configure.
    toplevel_states: Vec<u8>,
}

impl Client {
    fn ready(&self) -> bool {
        self.compositor.is_some()
            && self.xdg_base.is_some()
            && self.keyboard.is_some()
            && self.pointer.is_some()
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
                "wl_seat" => {
                    let seat: WlSeat = registry.bind(name, version, qh, ());
                    state.keyboard = Some(seat.get_keyboard(qh, ()));
                    state.pointer = Some(seat.get_pointer(qh, ()));
                    state.seat = Some(seat);
                }
                "xdg_wm_base" => {
                    state.xdg_base = Some(registry.bind(name, version.min(7), qh, ()));
                }
                _ => {}
            }
        }
    }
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
        _: &WlPointer,
        event: <WlPointer as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            PointerEvent::Enter { surface, .. } => {
                state.pointer_entered.push(surface.id().protocol_id())
            }
            PointerEvent::Button {
                serial,
                state: wayland_client::WEnum::Value(s),
                ..
            } => {
                if s == wayland_client::protocol::wl_pointer::ButtonState::Pressed {
                    state.presses += 1;
                    state.press_serial = serial;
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

impl Dispatch<XdgToplevel, ()> for Client {
    fn event(
        state: &mut Self,
        _: &XdgToplevel,
        event: <XdgToplevel as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ToplevelEvent::Configure {
            width,
            height,
            states,
        } = event
        {
            state.sizes.push((width, height));
            state.toplevel_states = states;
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
empty_dispatch!(WlSeat);
empty_dispatch!(XdgPositioner);

struct Fixture {
    comp: TestCompositor,
    manager: WindowManager,
    conn: Connection,
    queue: EventQueue<Client>,
    client: Client,
    _toplevel_surface: WlSurface,
    _toplevel_xdg: XdgSurface,
    toplevel: XdgToplevel,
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
    let mut comp = TestCompositor::new();
    let manager = comp.window_manager();
    let (server, client_stream) = UnixStream::pair().unwrap();
    comp.add_client(server);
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
    // A real output so snapping and work areas have a size.
    comp.state.set_output_size(1280, 800);
    let mut f = Fixture {
        comp,
        manager,
        conn,
        queue,
        client,
        _toplevel_surface: surface,
        _toplevel_xdg: xdg,
        toplevel,
        window_origin: (0, 0).into(),
    };
    sync(&mut f);
    sync(&mut f);
    let (_, geometry) = f.manager.visible_windows()[0].clone();
    f.window_origin = geometry.loc;
    f
}

fn id(f: &Fixture) -> u64 {
    f.manager.model().windows().next().unwrap().id
}

fn geometry(f: &Fixture) -> smithay::utils::Rectangle<i32, Logical> {
    f.manager.geometry(id(f)).unwrap()
}

/// Press inside the window so the client has a serial to start from.
fn press_inside(f: &mut Fixture) -> Point<f64, Logical> {
    let at = (geometry(f).loc + Point::from((40, 10))).to_f64();
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 2);
    sync(f);
    at
}

#[test]
fn header_drag_moves_the_window() {
    let mut f = fixture();
    let start = geometry(&f);
    let at = press_inside(&mut f);
    f.toplevel
        ._move(f.client.seat.as_ref().unwrap(), f.client.press_serial);
    sync(&mut f);
    assert!(f.manager.grab_active(), "move request starts a grab");
    f.manager
        .pointer_motion(&mut f.comp.state, at + Point::from((100.0, 50.0)), 3);
    assert_eq!(geometry(&f).loc, start.loc + Point::from((100, 50)));
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 4);
    assert!(!f.manager.grab_active(), "release ends the grab");
    sync(&mut f);
    // The client's press opened smithay's implicit click grab; only the
    // matching release closes it (#97).
    assert_eq!(
        f.client.releases, 1,
        "the grab's release reaches the client"
    );
}

#[test]
fn bottom_right_resize_grows_and_configures() {
    let mut f = fixture();
    let start = geometry(&f);
    let at = press_inside(&mut f);
    f.toplevel.resize(
        f.client.seat.as_ref().unwrap(),
        f.client.press_serial,
        ResizeEdge::BottomRight,
    );
    sync(&mut f);
    f.manager
        .pointer_motion(&mut f.comp.state, at + Point::from((60.0, 40.0)), 3);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 4);
    sync(&mut f);
    let now = geometry(&f);
    assert_eq!(now.loc, start.loc, "the top-left corner stays");
    assert_eq!(now.size.w, start.size.w + 60);
    assert_eq!(now.size.h, start.size.h + 40);
    assert_eq!(
        f.client.sizes.last().copied(),
        Some((now.size.w, now.size.h)),
        "client was told the new size"
    );
}

#[test]
fn top_left_resize_moves_the_origin_and_respects_the_minimum() {
    let mut f = fixture();
    let start = geometry(&f);
    let at = press_inside(&mut f);
    f.toplevel.resize(
        f.client.seat.as_ref().unwrap(),
        f.client.press_serial,
        ResizeEdge::TopLeft,
    );
    sync(&mut f);
    // Drag far past the bottom-right: clamps at the minimum size.
    f.manager
        .pointer_motion(&mut f.comp.state, at + Point::from((5000.0, 5000.0)), 3);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 4);
    let now = geometry(&f);
    assert_eq!((now.size.w, now.size.h), MIN_WINDOW_SIZE);
    assert_eq!(
        now.loc + Point::from((now.size.w, now.size.h)),
        start.loc + Point::from((start.size.w, start.size.h)),
        "the bottom-right corner stays"
    );
}

#[test]
fn super_drag_moves_without_a_client_request() {
    let mut f = fixture();
    let start = geometry(&f);
    let at = (start.loc + Point::from((200, 200))).to_f64();
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    f.manager.on_input(
        &mut f.comp.state,
        ManagerInput::Key {
            keycode: SUPER_LEFT_KEYCODE,
            pressed: true,
            time: 2,
        },
    );
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 3);
    sync(&mut f);
    assert_eq!(f.client.presses, 0, "Super+press is the compositor's");
    f.manager
        .pointer_motion(&mut f.comp.state, at + Point::from((-30.0, 70.0)), 4);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 5);
    assert_eq!(geometry(&f).loc, start.loc + Point::from((-30, 70)));
    sync(&mut f);
    assert_eq!(f.client.releases, 0, "a swallowed press has no release");
}

fn key(f: &mut Fixture, keycode: u32, pressed: bool, time: u32) {
    f.manager.on_input(
        &mut f.comp.state,
        ManagerInput::Key {
            keycode,
            pressed,
            time,
        },
    );
}

const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;

#[test]
fn mouse_button_modifier_moves_the_drag_to_its_key() {
    // org.gnome.desktop.wm.preferences mouse-button-modifier '<Alt>'.
    let mut f = fixture();
    f.manager.set_focus_policy(FocusPolicy {
        modifier: tuna_shell_control::MOD_ALT,
        ..FocusPolicy::default()
    });
    let start = geometry(&f);
    let at = (start.loc + Point::from((200, 200))).to_f64();
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    // Super is now an ordinary click: delivered, nothing moves.
    key(&mut f, SUPER_LEFT_KEYCODE, true, 2);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 3);
    f.manager
        .pointer_motion(&mut f.comp.state, at + Point::from((40.0, 0.0)), 4);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 5);
    key(&mut f, SUPER_LEFT_KEYCODE, false, 6);
    sync(&mut f);
    assert_eq!(f.client.presses, 1, "Super+press reaches the client");
    assert_eq!(geometry(&f).loc, start.loc);
    // Alt+drag moves without a client request.
    let at = at + Point::from((40.0, 0.0));
    key(&mut f, ALT_LEFT_KEYCODE, true, 7);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 8);
    f.manager
        .pointer_motion(&mut f.comp.state, at + Point::from((-30.0, 70.0)), 9);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 10);
    key(&mut f, ALT_LEFT_KEYCODE, false, 11);
    sync(&mut f);
    assert_eq!(f.client.presses, 1, "Alt+press is the compositor's");
    assert_eq!(geometry(&f).loc, start.loc + Point::from((-30, 70)));
}

#[test]
fn modifier_resize_and_menu_buttons_follow_resize_with_right_button() {
    let mut f = fixture();
    let start = geometry(&f);
    // The bottom-right third grabs the right and bottom edges.
    let corner = (start.loc + Point::from((start.size.w - 20, start.size.h - 20))).to_f64();
    f.manager.pointer_motion(&mut f.comp.state, corner, 1);
    key(&mut f, SUPER_LEFT_KEYCODE, true, 2);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_MIDDLE, true, 3);
    assert!(f.manager.grab_active(), "Super+middle resizes");
    f.manager
        .pointer_motion(&mut f.comp.state, corner + Point::from((40.0, 30.0)), 4);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_MIDDLE, false, 5);
    let grown = geometry(&f);
    assert_eq!(grown.loc, start.loc);
    assert_eq!(
        (grown.size.w, grown.size.h),
        (start.size.w + 40, start.size.h + 30)
    );
    // Super+right shows GNOME's window menu at the pointer.
    let corner = corner + Point::from((40.0, 30.0));
    f.manager
        .pointer_button(&mut f.comp.state, BTN_RIGHT, true, 6);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_RIGHT, false, 7);
    assert_eq!(
        f.manager.take_menu_requests(),
        vec![(id(&f), corner.x as i32, corner.y as i32)]
    );
    // The centre third: the resize button is an ordinary press.
    let centre = (grown.loc + Point::from((grown.size.w / 2, grown.size.h / 2))).to_f64();
    f.manager.pointer_motion(&mut f.comp.state, centre, 8);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_MIDDLE, true, 9);
    assert!(!f.manager.grab_active());
    f.manager
        .pointer_button(&mut f.comp.state, BTN_MIDDLE, false, 10);
    // Swapped: right resizes, middle shows the menu.
    f.manager.set_focus_policy(FocusPolicy {
        resize_with_right_button: true,
        ..FocusPolicy::default()
    });
    f.manager.pointer_motion(&mut f.comp.state, corner, 11);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_RIGHT, true, 12);
    assert!(f.manager.grab_active(), "Super+right resizes when swapped");
    f.manager
        .pointer_button(&mut f.comp.state, BTN_RIGHT, false, 13);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_MIDDLE, true, 14);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_MIDDLE, false, 15);
    assert_eq!(
        f.manager.take_menu_requests(),
        vec![(id(&f), corner.x as i32, corner.y as i32)]
    );
    key(&mut f, SUPER_LEFT_KEYCODE, false, 16);
    sync(&mut f);
    assert_eq!(
        f.client.presses, 1,
        "only the centre press reached the client"
    );
}

#[test]
fn dropping_on_the_top_edge_maximizes() {
    let mut f = fixture();
    let at = press_inside(&mut f);
    f.toplevel
        ._move(f.client.seat.as_ref().unwrap(), f.client.press_serial);
    sync(&mut f);
    f.manager
        .pointer_motion(&mut f.comp.state, (at.x, 0.0).into(), 3);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 4);
    assert_eq!(
        f.manager.window_layout(id(&f)),
        Some(WindowLayout::Maximized)
    );
}

#[test]
fn new_windows_never_open_under_the_top_bar() {
    let f = fixture();
    let g = geometry(&f);
    assert!(
        g.loc.y >= tuna_compositor::windows::WORK_AREA_TOP,
        "first window at {g:?} must start inside the work area"
    );
    // First window on an empty workspace: centered horizontally.
    assert_eq!(g.loc.x + g.size.w / 2, 640);
}

#[test]
fn dragging_to_an_edge_shows_gnomes_tile_preview() {
    let mut f = fixture();
    let window = id(&f);
    let at = press_inside(&mut f);
    f.toplevel
        ._move(f.client.seat.as_ref().unwrap(), f.client.press_serial);
    sync(&mut f);
    assert_eq!(f.manager.tile_preview(&f.comp.state), None, "no edge yet");
    // The left edge: the left half of the work area, below the bar.
    f.manager
        .pointer_motion(&mut f.comp.state, Point::from((1.0, at.y + 100.0)), 3);
    let (dragged, rect) = f.manager.tile_preview(&f.comp.state).expect("left preview");
    assert_eq!(dragged, window);
    let top = tuna_compositor::windows::WORK_AREA_TOP;
    assert_eq!(
        (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h),
        (0, top, 640, 800 - top)
    );
    // The top edge: the whole work area.
    f.manager
        .pointer_motion(&mut f.comp.state, Point::from((640.0, 1.0)), 4);
    let (_, rect) = f.manager.tile_preview(&f.comp.state).expect("top preview");
    assert_eq!((rect.size.w, rect.size.h), (1280, 800 - top));
    // Back to the middle: the preview goes, and release tiles nothing.
    f.manager
        .pointer_motion(&mut f.comp.state, Point::from((640.0, 400.0)), 5);
    assert_eq!(f.manager.tile_preview(&f.comp.state), None);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 6);
    assert_eq!(
        f.manager.tile_preview(&f.comp.state),
        None,
        "the grab ended"
    );
}

#[test]
fn corner_tiling_previews_and_configures_each_quarter() {
    use tuna_compositor::windows::TileSide;
    use wayland_protocols::xdg::shell::client::xdg_toplevel::State;

    let top = tuna_compositor::windows::WORK_AREA_TOP;
    let cases = [
        (
            TileSide::TopLeft,
            1.0,
            f64::from(top + 1),
            [
                State::TiledTop,
                State::TiledLeft,
                State::ConstrainedTop,
                State::ConstrainedLeft,
            ],
            (0, top, 640, 384),
        ),
        (
            TileSide::TopRight,
            1278.0,
            f64::from(top + 1),
            [
                State::TiledTop,
                State::TiledRight,
                State::ConstrainedTop,
                State::ConstrainedRight,
            ],
            (640, top, 640, 384),
        ),
        (
            TileSide::BottomLeft,
            1.0,
            799.0,
            [
                State::TiledBottom,
                State::TiledLeft,
                State::ConstrainedBottom,
                State::ConstrainedLeft,
            ],
            (0, 416, 640, 384),
        ),
        (
            TileSide::BottomRight,
            1278.0,
            799.0,
            [
                State::TiledBottom,
                State::TiledRight,
                State::ConstrainedBottom,
                State::ConstrainedRight,
            ],
            (640, 416, 640, 384),
        ),
    ];

    for (side, x, y, expected_states, expected_rect) in cases {
        let mut f = fixture();
        f.manager.apply_workspace_policy(
            &mut f.comp.state,
            tuna_shell_control::WorkspacePolicy {
                corner_tiling: true,
                ..Default::default()
            },
        );
        press_inside(&mut f);
        f.toplevel
            ._move(f.client.seat.as_ref().unwrap(), f.client.press_serial);
        sync(&mut f);
        f.manager
            .pointer_motion(&mut f.comp.state, Point::from((x, y)), 3);

        let (dragged, preview) = f
            .manager
            .tile_preview(&f.comp.state)
            .expect("corner tile preview");
        assert_eq!(dragged, id(&f));
        assert_eq!(
            (preview.loc.x, preview.loc.y, preview.size.w, preview.size.h),
            expected_rect,
            "preview for {side:?}"
        );

        f.manager
            .pointer_button(&mut f.comp.state, BTN_LEFT, false, 4);
        sync(&mut f);
        assert_eq!(
            f.manager.window_layout(id(&f)),
            Some(WindowLayout::Tiled(side))
        );
        let geometry = geometry(&f);
        assert_eq!(
            (
                geometry.loc.x,
                geometry.loc.y,
                geometry.size.w,
                geometry.size.h
            ),
            expected_rect,
            "final geometry for {side:?}"
        );
        let states = f.client.toplevel_states.as_chunks::<4>().0;
        let edge_states = [
            State::TiledTop as u32,
            State::TiledRight as u32,
            State::TiledBottom as u32,
            State::TiledLeft as u32,
            State::ConstrainedTop as u32,
            State::ConstrainedRight as u32,
            State::ConstrainedBottom as u32,
            State::ConstrainedLeft as u32,
        ];
        let configured_edges = states
            .iter()
            .map(|state| u32::from_ne_bytes(*state))
            .filter(|state| edge_states.contains(state))
            .count();
        for expected in expected_states {
            assert!(
                states
                    .iter()
                    .any(|state| u32::from_ne_bytes(*state) == expected as u32),
                "missing {expected:?} for {side:?}: {states:?}"
            );
        }
        assert_eq!(configured_edges, 4, "unexpected tiled edges for {side:?}");
    }
}

#[test]
fn corner_tiling_off_keeps_gnomes_top_edge_maximize() {
    use tuna_compositor::windows::{Snap, TileSide};

    let top = tuna_compositor::windows::WORK_AREA_TOP;
    let cases = [
        (
            1.0,
            f64::from(top + 1),
            Snap::Maximize,
            (0, top, 1280, 800 - top),
        ),
        (
            1278.0,
            f64::from(top + 1),
            Snap::Maximize,
            (0, top, 1280, 800 - top),
        ),
        (
            1.0,
            799.0,
            Snap::Tile(TileSide::Left),
            (0, top, 640, 800 - top),
        ),
        (
            1278.0,
            799.0,
            Snap::Tile(TileSide::Right),
            (640, top, 640, 800 - top),
        ),
    ];
    for (x, y, snap, expected_rect) in cases {
        let mut f = fixture();
        assert!(!tuna_shell_control::WorkspacePolicy::default().corner_tiling);
        press_inside(&mut f);
        f.toplevel
            ._move(f.client.seat.as_ref().unwrap(), f.client.press_serial);
        sync(&mut f);
        f.manager
            .pointer_motion(&mut f.comp.state, Point::from((x, y)), 3);
        let (_, preview) = f
            .manager
            .tile_preview(&f.comp.state)
            .expect("legacy preview");
        assert_eq!(
            (preview.loc.x, preview.loc.y, preview.size.w, preview.size.h),
            expected_rect
        );
        f.manager
            .pointer_button(&mut f.comp.state, BTN_LEFT, false, 4);
        sync(&mut f);
        let expected_layout = match snap {
            Snap::Maximize => WindowLayout::Maximized,
            Snap::Tile(side) => WindowLayout::Tiled(side),
        };
        assert_eq!(f.manager.window_layout(id(&f)), Some(expected_layout));
    }
}

/// The optional quarter keys (#1644) toggle each quarter, whether or not
/// `corner-tiling` lets drags do it.
#[test]
fn corner_tiling_shortcuts_toggle_each_quarter() {
    use tuna_compositor::windows::TileSide;
    use tuna_shell_control::WindowAction;

    let top = tuna_compositor::windows::WORK_AREA_TOP;
    let cases = [
        (
            WindowAction::ToggleTiledTopLeft,
            TileSide::TopLeft,
            (0, top, 640, 384),
        ),
        (
            WindowAction::ToggleTiledTopRight,
            TileSide::TopRight,
            (640, top, 640, 384),
        ),
        (
            WindowAction::ToggleTiledBottomLeft,
            TileSide::BottomLeft,
            (0, 416, 640, 384),
        ),
        (
            WindowAction::ToggleTiledBottomRight,
            TileSide::BottomRight,
            (640, 416, 640, 384),
        ),
    ];
    for corner_tiling in [false, true] {
        for (action, side, expected_rect) in cases {
            let mut f = fixture();
            f.manager.apply_workspace_policy(
                &mut f.comp.state,
                tuna_shell_control::WorkspacePolicy {
                    corner_tiling,
                    ..Default::default()
                },
            );
            let window = id(&f);
            let floating = geometry(&f);

            assert!(f.manager.window_action(&mut f.comp.state, window, action));
            sync(&mut f);
            assert_eq!(
                f.manager.window_layout(window),
                Some(WindowLayout::Tiled(side))
            );
            let tiled = geometry(&f);
            assert_eq!(
                (tiled.loc.x, tiled.loc.y, tiled.size.w, tiled.size.h),
                expected_rect,
                "{action:?}"
            );

            assert!(f.manager.window_action(&mut f.comp.state, window, action));
            sync(&mut f);
            assert_eq!(
                f.manager.window_layout(window),
                Some(WindowLayout::Floating)
            );
            assert_eq!(geometry(&f), floating, "{action:?} again restores");
        }
    }
}

#[test]
fn delayed_move_keeps_the_initiating_press_coordinates() {
    let mut f = fixture();
    let start = geometry(&f);
    let at = press_inside(&mut f);
    f.manager
        .pointer_motion(&mut f.comp.state, at + Point::from((125.0, 50.0)), 3);
    f.toplevel
        ._move(f.client.seat.as_ref().unwrap(), f.client.press_serial);
    sync(&mut f);
    assert_eq!(geometry(&f).loc, start.loc + Point::from((125, 50)));
    f.manager
        .pointer_motion(&mut f.comp.state, at + Point::from((150.0, 60.0)), 4);
    assert_eq!(geometry(&f).loc, start.loc + Point::from((150, 60)));
}

#[test]
fn invalid_or_released_press_cannot_start_a_move_or_resize() {
    let mut f = fixture();
    let start = geometry(&f);
    press_inside(&mut f);
    let invalid = f.client.press_serial.wrapping_add(1);
    f.toplevel._move(f.client.seat.as_ref().unwrap(), invalid);
    f.toplevel.resize(
        f.client.seat.as_ref().unwrap(),
        invalid,
        ResizeEdge::BottomRight,
    );
    sync(&mut f);
    assert!(!f.manager.grab_active());
    assert_eq!(geometry(&f), start);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 3);
    f.toplevel
        ._move(f.client.seat.as_ref().unwrap(), f.client.press_serial);
    f.toplevel.resize(
        f.client.seat.as_ref().unwrap(),
        f.client.press_serial,
        ResizeEdge::BottomRight,
    );
    sync(&mut f);
    assert!(!f.manager.grab_active());
    assert_eq!(geometry(&f), start);
}

#[test]
fn delayed_resize_keeps_the_initiating_press_coordinates() {
    let mut f = fixture();
    let start = geometry(&f);
    let at = press_inside(&mut f);
    f.manager
        .pointer_motion(&mut f.comp.state, at + Point::from((60.0, 40.0)), 3);
    f.toplevel.resize(
        f.client.seat.as_ref().unwrap(),
        f.client.press_serial,
        ResizeEdge::BottomRight,
    );
    sync(&mut f);
    assert_eq!(
        geometry(&f).size,
        start.size + smithay::utils::Size::from((60, 40))
    );
}

#[test]
fn queued_move_is_rejected_if_the_press_ends_before_reconcile() {
    let mut f = fixture();
    let start = geometry(&f);
    press_inside(&mut f);
    f.toplevel
        ._move(f.client.seat.as_ref().unwrap(), f.client.press_serial);
    f.queue.flush().unwrap();
    f.comp.pump();
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 3);
    sync(&mut f);
    assert!(!f.manager.grab_active());
    assert_eq!(geometry(&f), start);
}

#[test]
fn another_surface_cannot_reuse_a_live_press_to_move_or_resize() {
    let mut f = fixture();
    press_inside(&mut f);
    assert_eq!(
        f.client.pointer_entered.last().copied(),
        Some(f._toplevel_surface.id().protocol_id()),
        "the live press belongs to the original surface"
    );
    let qh = f.queue.handle();
    let surface = f
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let xdg = f
        .client
        .xdg_base
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, surface.clone());
    let other = xdg.get_toplevel(&qh, ());
    other.set_title("other-window".into());
    surface.commit();
    sync(&mut f);
    // Mapping another surface changes keyboard focus, but cannot take
    // ownership of the existing implicit pointer press.
    let before = f.manager.visible_windows();
    other._move(f.client.seat.as_ref().unwrap(), f.client.press_serial);
    other.resize(
        f.client.seat.as_ref().unwrap(),
        f.client.press_serial,
        ResizeEdge::BottomRight,
    );
    sync(&mut f);
    assert!(!f.manager.grab_active());
    assert_eq!(f.manager.visible_windows(), before);
}

#[test]
fn replaying_the_live_press_does_not_restart_an_active_move() {
    let mut f = fixture();
    let start = geometry(&f);
    let at = press_inside(&mut f);
    f.toplevel
        ._move(f.client.seat.as_ref().unwrap(), f.client.press_serial);
    sync(&mut f);
    f.manager
        .pointer_motion(&mut f.comp.state, at + Point::from((100.0, 50.0)), 3);
    f.toplevel
        ._move(f.client.seat.as_ref().unwrap(), f.client.press_serial);
    sync(&mut f);
    assert_eq!(geometry(&f).loc, start.loc + Point::from((100, 50)));
    f.manager
        .pointer_motion(&mut f.comp.state, at + Point::from((125.0, 60.0)), 4);
    assert_eq!(geometry(&f).loc, start.loc + Point::from((125, 60)));
}

#[test]
fn stationary_pointer_press_enters_a_newly_mapped_window_before_delivery() {
    let mut f = fixture();
    let at = (geometry(&f).loc + Point::from((100, 100))).to_f64();
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    sync(&mut f);
    assert_eq!(
        f.client.pointer_entered.last().copied(),
        Some(f._toplevel_surface.id().protocol_id())
    );

    let qh = f.queue.handle();
    let surface = f
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let xdg = f
        .client
        .xdg_base
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, surface.clone());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_title("mapped-under-stationary-pointer".into());
    surface.commit();
    sync(&mut f);
    sync(&mut f);
    let new_id = f
        .manager
        .model()
        .windows()
        .map(|window| window.id)
        .max()
        .unwrap();
    assert!(f.manager.geometry(new_id).unwrap().to_f64().contains(at));
    let entered = f.client.pointer_entered.len();
    // No new motion: the unchanged pointer must enter the new topmost surface.
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 2);
    sync(&mut f);
    assert!(f.client.pointer_entered.len() > entered);
    assert_eq!(
        f.client.pointer_entered.last().copied(),
        Some(surface.id().protocol_id())
    );
    assert_eq!(f.client.presses, 1);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 3);
    sync(&mut f);
    assert_eq!(
        f.client.releases, 1,
        "release remains paired with its delivered press"
    );
}

/// #425: Mutter repicks when the scene changes under a stationary
/// pointer, so a freshly mapped window gets `wl_pointer.enter` on its
/// own, before any press, and the first click then lands on it. The
/// runtime runs this repick every tick after dispatching clients.
#[test]
fn window_mapped_under_a_stationary_pointer_is_entered_before_any_press() {
    let mut f = fixture();
    let at = (geometry(&f).loc + Point::from((100, 100))).to_f64();
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    sync(&mut f);
    assert_eq!(
        f.client.pointer_entered.last().copied(),
        Some(f._toplevel_surface.id().protocol_id())
    );
    // Nothing changed under the pointer: the repick sends nothing.
    let entered = f.client.pointer_entered.len();
    f.manager.repick_pointer_window(&mut f.comp.state);
    sync(&mut f);
    assert_eq!(f.client.pointer_entered.len(), entered);

    let qh = f.queue.handle();
    let surface = f
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let xdg = f
        .client
        .xdg_base
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, surface.clone());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_title("repicked-under-stationary-pointer".into());
    surface.commit();
    sync(&mut f);
    sync(&mut f);
    let new_id = f
        .manager
        .model()
        .windows()
        .map(|window| window.id)
        .max()
        .unwrap();
    assert!(f.manager.geometry(new_id).unwrap().to_f64().contains(at));

    // No motion and no press: the scene repick alone enters the new
    // topmost surface.
    f.manager.repick_pointer_window(&mut f.comp.state);
    sync(&mut f);
    assert_eq!(f.client.pointer_entered.len(), entered + 1);
    assert_eq!(
        f.client.pointer_entered.last().copied(),
        Some(surface.id().protocol_id())
    );
    assert_eq!(f.client.presses, 0);

    // The first click lands on the new window without a second enter.
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 2);
    sync(&mut f);
    assert_eq!(f.client.pointer_entered.len(), entered + 1);
    assert_eq!(f.client.presses, 1);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 3);
    sync(&mut f);
    assert_eq!(f.client.releases, 1);

    // The window closes under the still pointer: the window beneath is
    // entered again.
    toplevel.destroy();
    xdg.destroy();
    surface.destroy();
    sync(&mut f);
    sync(&mut f);
    f.manager.repick_pointer_window(&mut f.comp.state);
    sync(&mut f);
    assert_eq!(
        f.client.pointer_entered.last().copied(),
        Some(f._toplevel_surface.id().protocol_id())
    );
}

/// `edge-tiling` off (mutter 51 `meta-window-drag.c` only tiles under
/// `meta_prefs_get_edge_tiling`): the left edge shows no preview and the
/// release leaves the window floating where it was dropped; the top edge
/// does not maximize either.
#[test]
fn edge_tiling_off_shows_no_preview_and_drops_floating() {
    let mut f = fixture();
    f.manager.apply_workspace_policy(
        &mut f.comp.state,
        tuna_shell_control::WorkspacePolicy {
            edge_tiling: false,
            ..Default::default()
        },
    );
    let start = geometry(&f);
    let at = press_inside(&mut f);
    f.toplevel
        ._move(f.client.seat.as_ref().unwrap(), f.client.press_serial);
    sync(&mut f);
    f.manager
        .pointer_motion(&mut f.comp.state, Point::from((1.0, at.y + 100.0)), 3);
    assert_eq!(
        f.manager.tile_preview(&f.comp.state),
        None,
        "no left preview"
    );
    f.manager
        .pointer_motion(&mut f.comp.state, Point::from((640.0, 1.0)), 4);
    assert_eq!(
        f.manager.tile_preview(&f.comp.state),
        None,
        "no top preview"
    );
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 5);
    assert_eq!(
        f.manager.window_layout(id(&f)),
        Some(WindowLayout::Floating)
    );
    assert_eq!(
        geometry(&f).size,
        start.size,
        "dropped at its floating size"
    );
}

/// #1192, mutter 51 `edge-resistance.c:330-335`: a pointer move pushing
/// the window's left edge past the screen edge holds there for 32 px,
/// then lets go; Shift (`META_EDGE_RESISTANCE_SNAP`) snaps a move flush
/// to the nearest edge and shows no tile preview.
#[test]
fn moves_resist_screen_edges_and_shift_snaps() {
    let mut f = fixture();
    let start = geometry(&f);
    let at = press_inside(&mut f);
    f.toplevel
        ._move(f.client.seat.as_ref().unwrap(), f.client.press_serial);
    sync(&mut f);
    let to_x = |f: &mut Fixture, x: i32, y: f64, time: u32| {
        let dx = f64::from(x - start.loc.x);
        f.manager
            .pointer_motion(&mut f.comp.state, Point::from((at.x + dx, at.y + y)), time);
        geometry(f).loc
    };
    assert_eq!(to_x(&mut f, -20, 100.0, 3).x, 0, "held at the screen edge");
    assert_eq!(to_x(&mut f, -31, 100.0, 4).x, 0, "still within 32 px");
    assert_eq!(to_x(&mut f, -40, 100.0, 5).x, -40, "pushed through");
    assert_eq!(to_x(&mut f, 10, 100.0, 6).x, 10, "moving away is free");
    key(
        &mut f,
        tuna_compositor::windows::SHIFT_LEFT_KEYCODE,
        true,
        7,
    );
    assert_eq!(to_x(&mut f, 60, 100.0, 8).x, 0, "Shift snaps to the edge");
    f.manager
        .pointer_motion(&mut f.comp.state, Point::from((1.0, at.y + 100.0)), 9);
    assert_eq!(
        f.manager.tile_preview(&f.comp.state),
        None,
        "no tiling while snapping"
    );
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 10);
    key(
        &mut f,
        tuna_compositor::windows::SHIFT_LEFT_KEYCODE,
        false,
        11,
    );
    assert_eq!(
        f.manager.window_layout(id(&f)),
        Some(WindowLayout::Floating)
    );
}

/// #1192, mutter 51 `process_keyboard_move_grab` (meta-window-drag.c:
/// 618-751): a keyboard move (Alt+F7) steps 10 px per arrow and stops at
/// the first edge it crosses; Escape puts the window back.
#[test]
fn keyboard_moves_step_and_stop_at_edges() {
    use tuna_compositor::windows::{ARROW_LEFT_KEYCODE, ESCAPE_KEYCODE};
    let mut f = fixture();
    let start = geometry(&f);
    let window = id(&f);
    assert!(f.manager.window_action(
        &mut f.comp.state,
        window,
        tuna_shell_control::WindowAction::Move
    ));
    key(&mut f, ARROW_LEFT_KEYCODE, true, 2);
    key(&mut f, ARROW_LEFT_KEYCODE, false, 3);
    assert_eq!(geometry(&f).loc.x, start.loc.x - 10);
    let mut time = 4;
    while geometry(&f).loc.x > 0 {
        key(&mut f, ARROW_LEFT_KEYCODE, true, time);
        key(&mut f, ARROW_LEFT_KEYCODE, false, time + 1);
        time += 2;
        assert!(time < 1000);
    }
    assert_eq!(
        geometry(&f).loc.x,
        0,
        "stopped on the screen edge, not past it"
    );
    key(&mut f, ESCAPE_KEYCODE, true, time);
    key(&mut f, ESCAPE_KEYCODE, false, time + 1);
    assert!(!f.manager.grab_active(), "Escape ends the move");
    assert_eq!(geometry(&f).loc, start.loc, "and restores where it began");
}
