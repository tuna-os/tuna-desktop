//! xdg popups (#88): configure, placement, hit-testing, grab dismissal.
//!
//! A real protocol client maps a toplevel, opens an xdg_popup anchored
//! inside it, and the test checks what a GTK menu needs: the popup is
//! configured where the positioner asked, the pointer finds it there
//! ahead of the window, and a press outside a grabbed popup sends
//! popup_done and is not delivered to the window beneath. Conventions
//! follow `windows.rs`: bounded pump, no sleeps.

use std::os::unix::io::AsFd;
use std::os::unix::net::UnixStream;
use std::time::Instant;

use smithay::utils::{Logical, Point};
use tuna_compositor::popup_focus::PANEL_LEAVE_DELAY;
use tuna_compositor::windows::WindowManager;
use tuna_compositor::TestCompositor;
use wayland_client::{
    protocol::{
        wl_buffer::WlBuffer,
        wl_callback::WlCallback,
        wl_compositor::WlCompositor,
        wl_display::WlDisplay,
        wl_keyboard::{Event as KeyEvent, WlKeyboard},
        wl_pointer::{Event as PointerEvent, WlPointer},
        wl_region::WlRegion,
        wl_registry::WlRegistry,
        wl_seat::WlSeat,
        wl_shm::{Format, WlShm},
        wl_shm_pool::WlShmPool,
        wl_subcompositor::WlSubcompositor,
        wl_subsurface::WlSubsurface,
        wl_surface::WlSurface,
    },
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_protocols::xdg::shell::client::{
    xdg_popup::{Event as PopupEvent, XdgPopup},
    xdg_positioner::{Anchor, Gravity, XdgPositioner},
    xdg_surface::XdgSurface,
    xdg_toplevel::{Event as ToplevelEvent, State as ToplevelState, XdgToplevel},
    xdg_wm_base::XdgWmBase,
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer as ClientLayer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{
        Anchor as ClientAnchor, Event as LayerEvent, KeyboardInteractivity as ClientKeyboard,
        ZwlrLayerSurfaceV1,
    },
};

const PUMP_ROUNDS: usize = 200;
const BTN_LEFT: u32 = 0x110;

#[derive(Default)]
struct Client {
    compositor: Option<WlCompositor>,
    subcompositor: Option<WlSubcompositor>,
    shm: Option<WlShm>,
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
    releases: u32,
    /// Serial of the latest press delivered.
    press_serial: Option<u32>,
    /// Surface ids keyboard focus entered, in order.
    keyboard_entered: Vec<u32>,
    /// Every keyboard focus change, in order: (entered, surface id).
    keyboard_focus: Vec<(bool, u32)>,
    layer_shell: Option<ZwlrLayerShellV1>,
    /// Mapped Exclusive layer surface, committed on configure ack.
    layer_wl: Option<WlSurface>,
    layer_configured: bool,
    /// Whether the toplevel's latest configure carried `activated`.
    toplevel_activated: Option<bool>,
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
                "wl_subcompositor" => {
                    state.subcompositor = Some(registry.bind(name, 1, qh, ()));
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind(name, 1, qh, ()));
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
                "zwlr_layer_shell_v1" => {
                    state.layer_shell =
                        Some(registry.bind::<ZwlrLayerShellV1, _, _>(name, version.min(5), qh, ()));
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
                    state.press_serial = Some(serial);
                } else {
                    state.releases += 1;
                }
            }
            _ => {}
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
        if let ToplevelEvent::Configure { states, .. } = event {
            let activated = ToplevelState::Activated as u32;
            state.toplevel_activated = Some(
                states
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|s| u32::from_ne_bytes(*s) == activated),
            );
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
        match event {
            KeyEvent::Enter { surface, .. } => {
                let id = surface.id().protocol_id();
                state.keyboard_entered.push(id);
                state.keyboard_focus.push((true, id));
            }
            KeyEvent::Leave { surface, .. } => {
                let id = surface.id().protocol_id();
                state.keyboard_focus.push((false, id));
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for Client {
    fn event(
        state: &mut Self,
        proxy: &ZwlrLayerSurfaceV1,
        event: <ZwlrLayerSurfaceV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let LayerEvent::Configure { serial, .. } = event {
            proxy.ack_configure(serial);
            if let Some(surface) = &state.layer_wl {
                surface.commit();
            }
            state.layer_configured = true;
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
empty_dispatch!(WlSubcompositor);
empty_dispatch!(WlSubsurface);
empty_dispatch!(WlShm);
empty_dispatch!(WlShmPool);
empty_dispatch!(WlBuffer);
empty_dispatch!(WlRegion);
empty_dispatch!(WlSeat);
empty_dispatch!(XdgPositioner);
empty_dispatch!(ZwlrLayerShellV1);

struct Fixture {
    comp: TestCompositor,
    manager: WindowManager,
    conn: Connection,
    queue: EventQueue<Client>,
    client: Client,
    toplevel_surface: WlSurface,
    toplevel_xdg: XdgSurface,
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
    fixture_with(TestCompositor::add_client)
}

/// The fixture on the supervised shell's connection: the only client
/// offered layer-shell (#1048), as the GTK shell's panel is.
fn shell_fixture() -> Fixture {
    fixture_with(TestCompositor::add_shell_client)
}

fn fixture_with(admit: fn(&mut TestCompositor, UnixStream) -> wayland_server::Client) -> Fixture {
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
        toplevel_surface: surface,
        toplevel_xdg: xdg,
        toplevel,
        window_origin: (0, 0).into(),
    };
    sync(&mut f);
    sync(&mut f);
    let (_, geometry) = f.manager.visible_windows()[0].clone();
    f.window_origin = geometry.loc;
    f
}

/// Open a 100x50 popup whose top-left sits at (10, 10) in the parent's
/// window geometry, optionally grabbing.
fn open_popup(f: &mut Fixture, grab: bool) -> (WlSurface, XdgPopup) {
    open_popup_on(f, None, grab)
}

/// [`open_popup`] on the window, or on `layer`.
fn open_popup_on(
    f: &mut Fixture,
    layer: Option<&ZwlrLayerSurfaceV1>,
    grab: bool,
) -> (WlSurface, XdgPopup) {
    let qh = f.queue.handle();
    let base = f.client.xdg_base.clone().unwrap();
    let positioner = base.create_positioner(&qh, ());
    positioner.set_size(100, 50);
    positioner.set_anchor_rect(10, 10, 1, 1);
    positioner.set_anchor(Anchor::TopLeft);
    positioner.set_gravity(Gravity::BottomRight);
    let surface = f
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let xdg = base.get_xdg_surface(&surface, &qh, surface.clone());
    let parent = layer.is_none().then_some(&f.toplevel_xdg);
    let popup = xdg.get_popup(parent, &positioner, &qh, ());
    if let Some(layer) = layer {
        layer.get_popup(&popup);
    }
    if grab {
        popup.grab(f.client.seat.as_ref().unwrap(), 1);
    }
    surface.commit();
    pump(f, |c| c.popup_configure.is_some());
    sync(f);
    (surface, popup)
}

#[test]
fn popup_is_configured_where_the_positioner_asked() {
    let mut f = fixture();
    let _ = open_popup(&mut f, false);
    assert_eq!(f.client.popup_configure, Some((10, 10, 100, 50)));
}

#[test]
fn pointer_finds_the_popup_ahead_of_its_window() {
    let mut f = fixture();
    let (popup_surface, _popup) = open_popup(&mut f, false);
    let inside = f.window_origin + Point::from((20, 20));
    let placed = f
        .manager
        .popup_at(&f.comp.state, inside.to_f64())
        .expect("popup under the pointer");
    assert_eq!(placed.rect.loc, f.window_origin + Point::from((10, 10)));
    // Pointer motion enters the popup surface, not the toplevel.
    f.manager
        .pointer_motion(&mut f.comp.state, inside.to_f64(), 1);
    sync(&mut f);
    assert_eq!(
        f.client.pointer_entered.last().copied(),
        Some(popup_surface.id().protocol_id())
    );
    // Just outside the popup rect: no popup.
    let outside = f.window_origin + Point::from((200, 200));
    assert!(f
        .manager
        .popup_at(&f.comp.state, outside.to_f64())
        .is_none());
}

/// A second client with its own mapped toplevel; returns where to
/// click so the press lands on that client's window only.
struct Other {
    _conn: Connection,
    queue: EventQueue<Client>,
    client: Client,
}

fn other_client(f: &mut Fixture) -> (Other, Point<f64, Logical>) {
    let (server, stream) = UnixStream::pair().unwrap();
    f.comp.add_client(server);
    let conn = Connection::from_socket(stream).unwrap();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut client = Client::default();
    conn.display().get_registry(&qh, ());
    let step = |f: &mut Fixture, q: &mut EventQueue<Client>, c: &mut Client| {
        q.flush().unwrap();
        f.comp.pump();
        f.manager.reconcile(&mut f.comp.state);
        f.comp.pump();
        if let Some(guard) = q.prepare_read() {
            guard.read().unwrap();
        }
        q.dispatch_pending(c).unwrap();
    };
    for _ in 0..PUMP_ROUNDS {
        step(f, &mut queue, &mut client);
        if client.ready() {
            break;
        }
    }
    let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
    let xdg = client
        .xdg_base
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, surface.clone());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_title("other".into());
    surface.commit();
    for _ in 0..20 {
        step(f, &mut queue, &mut client);
    }
    // Keep the original popup client in sync too.
    sync(f);
    assert_eq!(f.manager.visible_windows().len(), 2);
    let (_, host) = f
        .manager
        .visible_windows()
        .into_iter()
        .find(|(_, g)| g.loc == f.window_origin)
        .unwrap();
    let (_, other) = f
        .manager
        .visible_windows()
        .into_iter()
        .find(|(_, g)| g.loc != f.window_origin)
        .unwrap();
    let probe = Point::<i32, Logical>::from((
        other.loc.x + other.size.w - 5,
        other.loc.y + other.size.h - 5,
    ));
    assert!(!host.contains(probe), "probe must miss the menu host");
    (
        Other {
            _conn: conn,
            queue,
            client,
        },
        probe.to_f64(),
    )
}

#[test]
fn press_on_another_client_dismisses_the_grab_and_is_consumed() {
    let mut f = fixture();
    let (_popup_surface, _popup) = open_popup(&mut f, true);
    assert!(f.comp.state.popup_grab_active());
    let (mut other, probe) = other_client(&mut f);
    f.manager.pointer_motion(&mut f.comp.state, probe, 2);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 3);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 4);
    pump(&mut f, |c| c.popup_done);
    for _ in 0..10 {
        other.queue.flush().unwrap();
        f.comp.pump();
        if let Some(guard) = other.queue.prepare_read() {
            guard.read().unwrap();
        }
        other.queue.dispatch_pending(&mut other.client).unwrap();
    }
    assert!(!f.comp.state.popup_grab_active());
    assert_eq!(other.client.presses, 0, "dismissing press consumed");
    assert_eq!(other.client.releases, 0, "its release is swallowed too");
}

#[test]
fn focus_moving_to_another_window_ends_the_grab() {
    // Alt+Tab (or a strip key) away from an open popover: the popover's
    // window loses focus and the grab ends with it, so the next click
    // reaches the window it lands on (#1677). Reasserting focus on the
    // popover's own window, or a window mapping under it, keeps it.
    let mut f = fixture();
    let host = f.manager.window_ids().next().expect("the menu host");
    let (_popup_surface, _popup) = open_popup(&mut f, true);
    let (mut other, probe) = other_client(&mut f);
    assert!(
        f.comp.state.popup_grab_active(),
        "a window mapping under the menu leaves it open"
    );
    assert!(f.manager.focus(&mut f.comp.state, Some(host)));
    sync(&mut f);
    assert!(f.comp.state.popup_grab_active(), "refocusing the host");
    assert!(!f.client.popup_done);
    let other_id = f
        .manager
        .window_ids()
        .find(|id| *id != host)
        .expect("the other window");
    assert!(f.manager.focus(&mut f.comp.state, Some(other_id)));
    pump(&mut f, |c| c.popup_done);
    assert!(!f.comp.state.popup_grab_active());
    f.manager.pointer_motion(&mut f.comp.state, probe, 2);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 3);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 4);
    for _ in 0..10 {
        other.queue.flush().unwrap();
        f.comp.pump();
        if let Some(guard) = other.queue.prepare_read() {
            guard.read().unwrap();
        }
        other.queue.dispatch_pending(&mut other.client).unwrap();
    }
    assert_eq!(other.client.presses, 1, "the first click lands");
}

#[test]
fn press_on_the_grab_owners_own_surface_is_delivered() {
    let mut f = fixture();
    let (_popup_surface, _popup) = open_popup(&mut f, true);
    // Inside the menu host window, outside the popup rect.
    let own = (f.window_origin + Point::from((300, 200))).to_f64();
    assert!(f.manager.popup_at(&f.comp.state, own).is_none());
    f.manager.pointer_motion(&mut f.comp.state, own, 2);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 3);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 4);
    sync(&mut f);
    assert!(
        !f.client.popup_done,
        "the owner decides, not the compositor"
    );
    assert_eq!(f.client.presses, 1);
    assert_eq!(f.client.releases, 1);
}

#[test]
fn a_window_whose_grabbed_popup_holds_the_keyboard_stays_focused() {
    // A GtkPopover's entry (Weather's city search) grabs the keyboard in
    // its xdg popup. Mutter steers the keyboard to the topmost grabbed
    // popup (meta-wayland-popup.c popup_grab_get_focus_surface) while
    // the window keeps focus (meta_window_has_focus) and stays
    // activated; a press on that window leaves the keyboard on the
    // popup until the client closes it.
    let mut f = fixture();
    let id = f.manager.window_ids().next().expect("the menu host");
    let (popup_surface, _popup) = open_popup(&mut f, true);
    let popup_id = popup_surface.id().protocol_id();
    assert_eq!(f.client.keyboard_entered.last().copied(), Some(popup_id));
    assert_eq!(f.manager.model().focused(), Some(id));
    assert_eq!(f.client.toplevel_activated, Some(true));
    let entered = f.client.keyboard_entered.len();
    let own = (f.window_origin + Point::from((300, 200))).to_f64();
    f.manager.pointer_motion(&mut f.comp.state, own, 2);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 3);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 4);
    sync(&mut f);
    sync(&mut f);
    assert_eq!(f.client.presses, 1, "the owner hears its press");
    assert_eq!(
        f.client.keyboard_entered.len(),
        entered,
        "the press leaves the keyboard on the grabbed popup"
    );
    assert_eq!(f.manager.model().focused(), Some(id));
    assert_eq!(f.client.toplevel_activated, Some(true));
}

#[test]
fn a_popover_fields_cursor_belongs_to_its_window_for_the_keyboard_slide() {
    // gnome-shell's keyboard slides `global.display.focus_window`, the
    // popover's toplevel, by the caret mutter reports through the
    // popover's own actor.
    let mut f = fixture();
    let id = f.manager.window_ids().next().expect("the menu host");
    let _ = open_popup(&mut f, true);
    let placed = f
        .manager
        .popup_at(
            &f.comp.state,
            (f.window_origin + Point::from((20, 20))).to_f64(),
        )
        .expect("the popover is mapped");
    assert_eq!(placed.origin, f.window_origin + Point::from((10, 10)));
    let cursor = f.manager.field_cursor(&placed.surface, (5, 6, 1, 15));
    assert_eq!(
        cursor.map(|c| (c.window, c.y, c.height)),
        Some((id, placed.origin.y + 6, 15))
    );
}

#[test]
fn keyboard_focus_returns_to_the_window_after_the_grab() {
    let mut f = fixture();
    let (_popup_surface, popup) = open_popup(&mut f, true);
    popup.destroy();
    sync(&mut f);
    sync(&mut f);
    assert_eq!(
        f.client.keyboard_entered.last().copied(),
        Some(f.toplevel_surface.id().protocol_id())
    );
}

#[test]
fn a_new_grab_keeps_focus_when_the_old_popup_closed_in_the_same_tick() {
    // A panel closing one menu and opening the next sends both in one
    // flush: the old grab's "hand focus back" must not land on the new
    // popup's keyboard focus, or Escape never reaches the new menu.
    let mut f = fixture();
    let (_first_surface, first) = open_popup(&mut f, true);
    first.destroy();
    f.client.popup_configure = None;
    let (second_surface, _second) = open_popup(&mut f, true);
    sync(&mut f);
    assert_eq!(
        f.client.keyboard_entered.last().copied(),
        Some(second_surface.id().protocol_id()),
        "keyboard focus stays on the newly grabbed popup"
    );
}

#[test]
fn locking_dismisses_the_grab_and_unlock_never_returns_to_the_menu() {
    // beta.3: Super+V then Super+L left the date menu's grab alive
    // behind the lock, and the shell's toolkit grab kept the lock
    // screen from hearing a key until Escape closed the hidden menu.
    // GNOME's lock closes its own shell menu and its grab.
    let mut f = shell_fixture();
    let (popup_surface, popup) = open_popup(&mut f, true);
    assert!(f.comp.state.popup_grab_active());
    assert_eq!(
        f.client.keyboard_entered.last().copied(),
        Some(popup_surface.id().protocol_id())
    );
    let entered = f.client.keyboard_entered.len();
    assert!(f.comp.state.dismiss_shell_popup_grab_for_lock());
    // No lock surface up yet: the keyboard belongs to nobody.
    f.manager.hold_lock_focus(&mut f.comp.state, None);
    pump(&mut f, |c| c.popup_done);
    assert!(!f.comp.state.popup_grab_active(), "the lock ended the grab");
    // The menu closes as GTK closes it on popup_done; nothing behind
    // the lock takes the keyboard back meanwhile.
    popup.destroy();
    popup_surface.destroy();
    sync(&mut f);
    sync(&mut f);
    assert_eq!(
        f.client.keyboard_entered.len(),
        entered,
        "the session got the keyboard back while locked"
    );
    f.manager.unlock_input(&mut f.comp.state);
    sync(&mut f);
    assert_eq!(
        f.client.keyboard_entered.last().copied(),
        Some(f.toplevel_surface.id().protocol_id()),
        "unlock hands the keyboard to the window, not the dismissed menu"
    );
}

#[test]
fn an_app_popup_grab_outlives_the_lock_and_gets_the_keyboard_back() {
    // S-LOCK-GRAB: GNOME 51 locks with a modal stage grab that revokes
    // an application's Wayland popup grab without dismissing it. The
    // lock holds the keyboard meanwhile; the popup has it again after.
    let mut f = fixture();
    let (popup_surface, _popup) = open_popup(&mut f, true);
    let entered = f.client.keyboard_entered.len();
    assert!(
        !f.comp.state.dismiss_shell_popup_grab_for_lock(),
        "an application's grab is not the shell's to dismiss"
    );
    f.manager.hold_lock_focus(&mut f.comp.state, None);
    sync(&mut f);
    sync(&mut f);
    assert!(!f.client.popup_done, "the app's menu survives the lock");
    assert!(f.comp.state.popup_grab_active(), "its grab survives too");
    assert_eq!(
        f.client.keyboard_entered.len(),
        entered,
        "the kept grab did not take the keyboard while locked"
    );
    f.manager.unlock_input(&mut f.comp.state);
    sync(&mut f);
    assert_eq!(
        f.client.keyboard_entered.last().copied(),
        Some(popup_surface.id().protocol_id()),
        "unlock hands the keyboard back to the grabbing popup"
    );
    assert!(!f.client.popup_done);
}

#[test]
fn a_background_client_grab_never_takes_the_keyboard() {
    // A client with neither input focus nor a press delivered to it
    // cannot take the keyboard with a made-up serial, as in Mutter
    // (`meta_wayland_seat_can_popup`): the popup is dismissed and the
    // keyboard stays where it was.
    let mut f = fixture();
    let host = f.manager.window_ids().next().expect("the menu host");
    let (_other, probe) = other_client(&mut f);
    let other_id = f
        .manager
        .window_ids()
        .find(|id| *id != host)
        .expect("the other window");
    assert!(f.manager.focus(&mut f.comp.state, Some(other_id)));
    f.manager.pointer_motion(&mut f.comp.state, probe, 2);
    sync(&mut f);
    let entered = f.client.keyboard_entered.len();
    let (_popup_surface, _popup) = open_popup(&mut f, true);
    pump(&mut f, |c| c.popup_done);
    assert!(!f.comp.state.popup_grab_active());
    assert_eq!(
        f.client.keyboard_entered.len(),
        entered,
        "the background grab took the keyboard"
    );
}

#[test]
fn a_grab_requested_while_locked_is_dismissed() {
    // Behind the lock an application's popup grab is answered with
    // popup_done and no keyboard enter, so nothing about the keys
    // held on the lock screen reaches it.
    let mut f = fixture();
    f.comp.state.set_shortcut_inhibition_locked(true);
    f.manager.hold_lock_focus(&mut f.comp.state, None);
    sync(&mut f);
    let entered = f.client.keyboard_entered.len();
    let (_popup_surface, _popup) = open_popup(&mut f, true);
    pump(&mut f, |c| c.popup_done);
    assert!(!f.comp.state.popup_grab_active());
    assert_eq!(
        f.client.keyboard_entered.len(),
        entered,
        "a grab behind the lock took the keyboard"
    );
}

#[test]
fn popup_slides_back_onto_the_output() {
    use wayland_protocols::xdg::shell::client::xdg_positioner::ConstraintAdjustment;
    let mut f = fixture();
    f.comp.state.set_output_size(1280, 800);
    sync(&mut f);
    let qh = f.queue.handle();
    let base = f.client.xdg_base.clone().unwrap();
    let positioner = base.create_positioner(&qh, ());
    // 400 wide, anchored far right of the parent: would overflow any
    // output edge unless slid back.
    positioner.set_size(400, 50);
    positioner.set_anchor_rect(5000, 10, 1, 1);
    positioner.set_anchor(Anchor::TopLeft);
    positioner.set_gravity(Gravity::BottomRight);
    positioner.set_constraint_adjustment(ConstraintAdjustment::SlideX);
    let surface = f
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let xdg = base.get_xdg_surface(&surface, &qh, surface.clone());
    let _popup = xdg.get_popup(Some(&f.toplevel_xdg), &positioner, &qh, ());
    surface.commit();
    pump(&mut f, |c| c.popup_configure.is_some());
    let (x, _, w, _) = f.client.popup_configure.unwrap();
    let output_w = 1280;
    let right_edge = f.window_origin.x + x + w;
    assert!(
        right_edge <= output_w,
        "popup right edge {right_edge} slid inside the {output_w}px output"
    );
    assert_eq!(w, 400, "slide keeps the size");
}

/// Whether the 400x200 menu of a 40x20 button at `y` of the 1280x800
/// output (as GTK asks: below it, flipped above when it does not fit)
/// stands above the button.
fn menu_stands_above_its_button(y: i32) -> bool {
    use wayland_protocols::xdg::shell::client::xdg_positioner::ConstraintAdjustment;
    let mut f = fixture();
    f.comp.state.set_output_size(1280, 800);
    sync(&mut f);
    let qh = f.queue.handle();
    let base = f.client.xdg_base.clone().unwrap();
    let positioner = base.create_positioner(&qh, ());
    let button_y = y - f.window_origin.y;
    positioner.set_size(400, 200);
    positioner.set_anchor_rect(200, button_y, 40, 20);
    positioner.set_anchor(Anchor::Bottom);
    positioner.set_gravity(Gravity::Bottom);
    positioner.set_constraint_adjustment(ConstraintAdjustment::FlipY);
    let surface = f
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let xdg = base.get_xdg_surface(&surface, &qh, surface.clone());
    let _popup = xdg.get_popup(Some(&f.toplevel_xdg), &positioner, &qh, ());
    surface.commit();
    pump(&mut f, |c| c.popup_configure.is_some());
    // The placement counts once the client has acked and committed it.
    surface.commit();
    sync(&mut f);
    let (_, popup_y, _, _) = f.client.popup_configure.unwrap();
    let parent = f.comp.state.toplevels()[0].wl_surface().clone();
    let (popup, _) = smithay::desktop::PopupManager::popups_for_surface(&parent)
        .next()
        .expect("the menu is tracked");
    let above = tuna_compositor::popup::stands_above_anchor(&popup);
    // The premise: the compositor flipped it exactly when it had to.
    assert_eq!(
        popup_y < button_y,
        y + 20 + 200 > 800,
        "placed at {popup_y}"
    );
    above
}

#[test]
fn a_menu_flipped_above_its_button_stands_above_it() {
    // In the lower half of the screen too, a menu with room below its
    // button stands below it.
    assert!(!menu_stands_above_its_button(100));
    assert!(!menu_stands_above_its_button(560));
    assert!(menu_stands_above_its_button(760));
}

/// Map a Top-layer surface with Exclusive keyboard interactivity (the
/// panel holding Ctrl+Alt+Tab focus), pumped until configured.
fn map_exclusive_layer(f: &mut Fixture) -> (WlSurface, ZwlrLayerSurfaceV1) {
    map_layer(f, ClientKeyboard::Exclusive)
}

/// Map the panel's layer surface with `keyboard` interactivity.
fn map_layer(f: &mut Fixture, keyboard: ClientKeyboard) -> (WlSurface, ZwlrLayerSurfaceV1) {
    map_named_layer(f, ClientLayer::Top, "tuna-test-panel", keyboard)
}

/// Map the shell's notification banner, without the keyboard.
fn map_banner(f: &mut Fixture) -> (WlSurface, ZwlrLayerSurfaceV1) {
    map_named_layer(
        f,
        ClientLayer::Overlay,
        tuna_shell_control::GTK_BANNERS_NAMESPACE,
        ClientKeyboard::None,
    )
}

fn map_named_layer(
    f: &mut Fixture,
    layer: ClientLayer,
    namespace: &str,
    keyboard: ClientKeyboard,
) -> (WlSurface, ZwlrLayerSurfaceV1) {
    let qh = f.queue.handle();
    let wl = f
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let role = f.client.layer_shell.as_ref().unwrap().get_layer_surface(
        &wl,
        None,
        layer,
        namespace.into(),
        &qh,
        (),
    );
    role.set_size(1280, 32);
    role.set_anchor(ClientAnchor::Top | ClientAnchor::Left | ClientAnchor::Right);
    role.set_exclusive_zone(32);
    role.set_keyboard_interactivity(keyboard);
    f.client.layer_wl = Some(wl.clone());
    wl.commit();
    pump(f, |c| c.layer_configured);
    sync(f);
    (wl, role)
}

#[test]
fn a_shell_menu_keeps_the_keyboard_as_windows_come_and_go_under_it() {
    // The dock's window previews (#1950): closing the focused window
    // from the menu, or a window mapping, moves the focus among the
    // windows but not the keyboard, as under gnome-shell's modal grab.
    // The menu's client seeing it leave would close the menu.
    let mut f = shell_fixture();
    let (_layer, role) = map_exclusive_layer(&mut f);
    let (popup_surface, popup) = open_popup_on(&mut f, Some(&role), true);
    assert!(f.comp.state.popup_grab_active());
    let entered = f.client.keyboard_entered.len();
    assert_eq!(
        f.client.keyboard_entered.last().copied(),
        Some(popup_surface.id().protocol_id())
    );
    let (other, _probe) = other_client(&mut f);
    assert!(other.client.keyboard_entered.is_empty(), "a window mapped");
    assert_eq!(f.client.toplevel_activated, Some(false), "and is focused");
    drop(other);
    for _ in 0..10 {
        sync(&mut f);
    }
    assert_eq!(f.manager.visible_windows().len(), 1);
    assert_eq!(f.client.toplevel_activated, Some(true), "focus moved on");
    assert!(!f.client.popup_done, "the menu stays open");
    assert!(f.comp.state.popup_grab_active());
    assert_eq!(f.client.keyboard_entered.len(), entered);
    // Closed, the menu gives the keyboard to the focused window.
    role.set_keyboard_interactivity(ClientKeyboard::None);
    f.client.layer_wl.as_ref().unwrap().commit();
    popup.destroy();
    sync(&mut f);
    sync(&mut f);
    assert_eq!(
        f.client.keyboard_entered.last().copied(),
        Some(f.toplevel_surface.id().protocol_id())
    );
}

#[test]
fn keyboard_focus_returns_to_the_exclusive_layer_after_the_grab() {
    // G-PANEL-FOCUS: Escape closes the panel menu; the popup grab ends
    // and keyboard focus must return to the Exclusive panel — not to
    // the focused window (or nothing), or the bar goes inactive with
    // GTK focus intact and the unwind assertion fails.
    let mut f = shell_fixture();
    let (layer, _role) = map_exclusive_layer(&mut f);
    assert_eq!(
        f.client.keyboard_entered.last().copied(),
        Some(layer.id().protocol_id()),
        "exclusive layer takes keyboard on map"
    );
    let (_popup_surface, popup) = open_popup(&mut f, true);
    popup.destroy();
    sync(&mut f);
    sync(&mut f);
    assert_eq!(
        f.client.keyboard_entered.last().copied(),
        Some(layer.id().protocol_id()),
        "grab hand-back restores the exclusive layer, not the window"
    );
}

/// Send the leave owed to the panel as if its delay had passed.
fn pass_the_panel_leave_delay(f: &mut Fixture) {
    f.comp
        .state
        .send_panel_leaves(Instant::now() + PANEL_LEAVE_DELAY);
    sync(f);
}

/// The shell with its panel, another client's focused window, and a
/// grabbed menu of the panel: the keyboard events start at its closing.
fn open_panel_menu(f: &mut Fixture) -> (Other, Point<f64, Logical>, [u32; 2], XdgPopup) {
    let (panel, role) = map_layer(f, ClientKeyboard::OnDemand);
    let (other, probe) = other_client(f);
    let (menu, popup) = open_popup_on(f, Some(&role), true);
    let ids = [&menu, &panel].map(|s| s.id().protocol_id());
    assert_eq!(f.client.keyboard_focus.last(), Some(&(true, ids[0])));
    f.client.keyboard_focus.clear();
    (other, probe, ids, popup)
}

#[test]
fn a_closed_panel_menu_is_followed_by_the_panels_own_leave() {
    // GDK drops every event of an unmapped surface, the closed menu's own
    // leave included, so GTK keeps the panel window active (and its AT-SPI
    // frame ACTIVE) until the panel's surface hears a leave (#352).
    for dismissed in [false, true] {
        let mut f = shell_fixture();
        let (mut other, probe, [menu, panel], popup) = open_panel_menu(&mut f);
        if dismissed {
            let state = &mut f.comp.state;
            f.manager.pointer_motion(state, probe, 1);
            f.manager.pointer_button(state, BTN_LEFT, true, 2);
            f.manager.pointer_button(state, BTN_LEFT, false, 3);
            pump(&mut f, |c| c.popup_done);
        } else {
            popup.destroy();
        }
        sync(&mut f);
        sync(&mut f);
        // Orca is still reading the panel button; the keyboard is already
        // the window's.
        assert_eq!(f.client.keyboard_focus, [(false, menu)]);
        pass_the_panel_leave_delay(&mut f);
        let expected = [(false, menu), (true, panel), (false, panel)];
        assert_eq!(
            f.client.keyboard_focus, expected,
            "dismissed by a click: {dismissed}"
        );
        pass_the_panel_leave_delay(&mut f);
        assert_eq!(f.client.keyboard_focus, expected, "owed once");
        // The window had the keyboard back throughout.
        if let Some(guard) = other.queue.prepare_read() {
            guard.read().unwrap();
        }
        other.queue.dispatch_pending(&mut other.client).unwrap();
        let entered = other
            .client
            .keyboard_focus
            .iter()
            .map(|(entered, _)| *entered);
        assert_eq!(entered.collect::<Vec<_>>(), [true, false, true]);
    }
}

#[test]
fn a_panel_that_keeps_or_retakes_the_keyboard_hears_no_extra_leave() {
    // Escape under a Ctrl+Alt+Tab hold: the keyboard returns to the panel,
    // which must stay active (G-PANEL-FOCUS).
    let mut f = shell_fixture();
    let (panel, role) = map_layer(&mut f, ClientKeyboard::Exclusive);
    let (menu, popup) = open_popup_on(&mut f, Some(&role), true);
    let [menu, panel] = [&menu, &panel].map(|s| s.id().protocol_id());
    f.client.keyboard_focus.clear();
    popup.destroy();
    sync(&mut f);
    sync(&mut f);
    pass_the_panel_leave_delay(&mut f);
    assert_eq!(f.client.keyboard_focus, [(false, menu), (true, panel)]);

    // From one panel menu to the next, at once or within the delay: the
    // panel stays active while the second is open.
    for at_once in [true, false] {
        let mut f = shell_fixture();
        let (_panel, role) = map_layer(&mut f, ClientKeyboard::OnDemand);
        let (_other, _) = other_client(&mut f);
        let (first_surface, first) = open_popup_on(&mut f, Some(&role), true);
        f.client.keyboard_focus.clear();
        f.client.popup_configure = None;
        first.destroy();
        if !at_once {
            sync(&mut f);
            sync(&mut f);
        }
        let (second_surface, _second) = open_popup_on(&mut f, Some(&role), true);
        pass_the_panel_leave_delay(&mut f);
        assert_eq!(
            f.client.keyboard_focus,
            [
                (false, first_surface.id().protocol_id()),
                (true, second_surface.id().protocol_id())
            ],
            "at once: {at_once}"
        );
    }
}

#[test]
fn the_panels_leave_waits_while_another_shell_surface_has_the_keyboard() {
    // GDK tracks one keyboard focus per client: an enter of the panel now
    // would take it from the shell surface that really has the keyboard.
    let mut f = shell_fixture();
    let shell_window = f.manager.window_ids().next().expect("the shell's window");
    let (_other, _, [menu, panel], popup) = open_panel_menu(&mut f);
    let other_window = f
        .manager
        .window_ids()
        .find(|id| *id != shell_window)
        .expect("the other window");
    popup.destroy();
    sync(&mut f);
    assert!(f.manager.focus(&mut f.comp.state, Some(shell_window)));
    sync(&mut f);
    pass_the_panel_leave_delay(&mut f);
    let window = f.toplevel_surface.id().protocol_id();
    assert_eq!(f.client.keyboard_focus, [(false, menu), (true, window)]);
    assert!(f.manager.focus(&mut f.comp.state, Some(other_window)));
    pass_the_panel_leave_delay(&mut f);
    assert_eq!(
        f.client.keyboard_focus[2..],
        [(false, window), (true, panel), (false, panel)]
    );
}

#[test]
fn a_banner_letting_go_of_the_keyboard_leaves_it_to_the_open_panel_menu() {
    // Super+V while the pointer rests on a notification banner: the date
    // menu opens and the banner, now hidden, gives the keyboard up. Were
    // it handed to the window, the menu would close.
    let mut f = shell_fixture();
    let (surface, banner) = map_banner(&mut f);
    set_keyboard(&mut f, &surface, &banner, ClientKeyboard::Exclusive);
    let (_panel, panel) = map_layer(&mut f, ClientKeyboard::OnDemand);
    let (menu, popup) = open_popup_on(&mut f, Some(&panel), true);
    let menu = menu.id().protocol_id();
    assert_eq!(f.client.keyboard_focus.last(), Some(&(true, menu)));
    f.client.keyboard_focus.clear();
    set_keyboard(&mut f, &surface, &banner, ClientKeyboard::None);
    assert!(f.comp.state.popup_grab_active());
    assert_eq!(f.client.keyboard_focus, [], "the menu keeps the keyboard");
    // Its closing hands the keyboard to the window.
    popup.destroy();
    for _ in 0..3 {
        sync(&mut f);
    }
    let window = f.toplevel_surface.id().protocol_id();
    assert_eq!(f.client.keyboard_focus, [(false, menu), (true, window)]);
}

fn set_keyboard(
    f: &mut Fixture,
    surface: &WlSurface,
    layer: &ZwlrLayerSurfaceV1,
    keyboard: ClientKeyboard,
) {
    layer.set_keyboard_interactivity(keyboard);
    surface.commit();
    for _ in 0..3 {
        sync(f);
    }
}

#[test]
fn a_hovered_banner_leaves_the_keyboard_to_an_open_menu() {
    // The pointer comes onto a notification banner while a menu is open:
    // the panel's quick settings, held on demand or (Ctrl+Alt+Tab)
    // exclusively, or an application's own. GNOME's menus are modal, so
    // arrows and Escape stay theirs; the banner's turn is after them.
    for panel in [
        Some(ClientKeyboard::OnDemand),
        Some(ClientKeyboard::Exclusive),
        None,
    ] {
        let mut f = shell_fixture();
        let (surface, banner) = map_banner(&mut f);
        let root = panel.map(|keyboard| map_layer(&mut f, keyboard));
        let (menu, popup) = open_popup_on(&mut f, root.as_ref().map(|(_, role)| role), true);
        let menu = menu.id().protocol_id();
        assert_eq!(f.client.keyboard_focus.last(), Some(&(true, menu)));
        f.client.keyboard_focus.clear();
        set_keyboard(&mut f, &surface, &banner, ClientKeyboard::Exclusive);
        assert!(f.comp.state.popup_grab_active());
        assert_eq!(f.client.keyboard_focus, [], "{panel:?}: the menu keeps it");
        popup.destroy();
        for _ in 0..3 {
            sync(&mut f);
        }
        let banner = surface.id().protocol_id();
        assert_eq!(
            f.client.keyboard_focus,
            [(false, menu), (true, banner)],
            "{panel:?}"
        );
    }
}

#[test]
fn a_menu_opened_over_a_hovered_banner_keeps_the_keyboard_from_the_panel() {
    // The banner gives way to the menu, and the panel under that menu asks
    // for the keyboard exclusively: the menu, not the bar, is what has it.
    let mut f = shell_fixture();
    let (surface, banner) = map_banner(&mut f);
    let (_panel, panel) = map_layer(&mut f, ClientKeyboard::Exclusive);
    set_keyboard(&mut f, &surface, &banner, ClientKeyboard::Exclusive);
    assert_eq!(
        f.client.keyboard_focus.last(),
        Some(&(true, surface.id().protocol_id()))
    );
    let (menu, _popup) = open_popup_on(&mut f, Some(&panel), true);
    for _ in 0..3 {
        sync(&mut f);
    }
    assert_eq!(
        f.client.keyboard_focus.last(),
        Some(&(true, menu.id().protocol_id()))
    );
}

#[test]
fn an_application_menu_hands_the_keyboard_straight_to_its_window() {
    let mut f = fixture();
    let (menu, popup) = open_popup(&mut f, true);
    f.client.keyboard_focus.clear();
    popup.destroy();
    sync(&mut f);
    sync(&mut f);
    assert_eq!(
        f.client.keyboard_focus,
        [
            (false, menu.id().protocol_id()),
            (true, f.toplevel_surface.id().protocol_id())
        ]
    );
}

/// Abort the test binary if the test it guards is still running after a
/// minute: the regressions below hung the compositor in a loop, which would
/// otherwise stall the whole test run without a verdict.
struct Watchdog(#[allow(dead_code)] std::sync::mpsc::Sender<()>);

fn watchdog(what: &'static str) -> Watchdog {
    let (done, wait) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
            wait.recv_timeout(std::time::Duration::from_secs(60))
        {
            eprintln!("{what}: the compositor was still busy after 60 s");
            std::process::abort();
        }
    });
    Watchdog(done)
}

/// Pump until the client's connection carries a protocol error.
fn protocol_error(f: &mut Fixture) -> wayland_client::backend::protocol::ProtocolError {
    for _ in 0..PUMP_ROUNDS {
        let _ = f.queue.flush();
        f.comp.pump();
        if let Some(guard) = f.queue.prepare_read() {
            let _ = guard.read();
        }
        let _ = f.queue.dispatch_pending(&mut f.client);
        if let Some(error) = f.conn.protocol_error() {
            return error;
        }
    }
    panic!("no protocol error within the pump budget");
}

/// A client connected after the offender still gets its roundtrip answered.
fn another_client_is_served(f: &mut Fixture) {
    let (server, stream) = UnixStream::pair().unwrap();
    f.comp.add_client(server);
    let conn = Connection::from_socket(stream).unwrap();
    let mut queue = conn.new_event_queue();
    let mut client = Client::default();
    conn.display().sync(&queue.handle(), ());
    for _ in 0..PUMP_ROUNDS {
        queue.flush().unwrap();
        f.comp.pump();
        if let Some(guard) = queue.prepare_read() {
            guard.read().unwrap();
        }
        queue.dispatch_pending(&mut client).unwrap();
        if client.synced {
            return;
        }
    }
    panic!("a new client went unanswered");
}

fn positioner(f: &Fixture) -> XdgPositioner {
    let positioner = f
        .client
        .xdg_base
        .as_ref()
        .unwrap()
        .create_positioner(&f.queue.handle(), ());
    positioner.set_size(100, 50);
    positioner.set_anchor_rect(10, 10, 1, 1);
    positioner
}

fn xdg_surface_for(f: &Fixture, surface: &WlSurface) -> XdgSurface {
    f.client
        .xdg_base
        .as_ref()
        .unwrap()
        .get_xdg_surface(surface, &f.queue.handle(), surface.clone())
}

fn assert_invalid_parent(f: &mut Fixture) {
    let error = protocol_error(f);
    assert_eq!(error.object_interface, "xdg_wm_base", "{error:?}");
    assert_eq!(
        error.code,
        wayland_protocols::xdg::shell::client::xdg_wm_base::Error::InvalidPopupParent as u32,
        "{error:?}"
    );
    another_client_is_served(f);
}

/// #203: the protocol fuzzer parented a popup to its own xdg_surface. The
/// popup became its own ancestor and the walk to its root
/// (find_popup_root_surface) never ended, hanging the session.
#[test]
fn a_popup_parented_to_itself_is_refused_and_the_compositor_keeps_serving() {
    let _watchdog = watchdog("self-parented popup");
    let mut f = fixture();
    let qh = f.queue.handle();
    let positioner = positioner(&f);
    let surface = f
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let xdg = xdg_surface_for(&f, &surface);
    let _popup = xdg.get_popup(Some(&xdg), &positioner, &qh, ());
    surface.commit();
    assert_invalid_parent(&mut f);
}

/// The same cycle through a second xdg_surface on a surface that already
/// is a popup: its new popup would descend from itself.
#[test]
fn a_popup_descending_from_itself_is_refused() {
    let _watchdog = watchdog("popup cycle");
    let mut f = fixture();
    let qh = f.queue.handle();
    let positioner = positioner(&f);
    let surface = f
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let first = xdg_surface_for(&f, &surface);
    let _menu = first.get_popup(Some(&f.toplevel_xdg), &positioner, &qh, ());
    surface.commit();
    sync(&mut f);
    let second = xdg_surface_for(&f, &surface);
    let _cycle = second.get_popup(Some(&first), &positioner, &qh, ());
    surface.commit();
    assert_invalid_parent(&mut f);
}

/// Mutter refuses a parent without an xdg role
/// (xdg_surface_constructor_get_popup, "Invalid popup parent role").
#[test]
fn a_popup_parent_without_a_role_is_refused() {
    let _watchdog = watchdog("roleless popup parent");
    let mut f = fixture();
    let qh = f.queue.handle();
    let positioner = positioner(&f);
    let compositor = f.client.compositor.clone().unwrap();
    let parent_surface = compositor.create_surface(&qh, ());
    let parent = xdg_surface_for(&f, &parent_surface);
    let surface = compositor.create_surface(&qh, ());
    let _popup = xdg_surface_for(&f, &surface).get_popup(Some(&parent), &positioner, &qh, ());
    surface.commit();
    assert_invalid_parent(&mut f);
}

/// #203: a negative minimum or maximum size panicked in `Size::new`.
/// Mutter posts invalid_size (xdg_toplevel_set_max_size).
#[test]
fn a_negative_toplevel_size_limit_is_refused() {
    for max in [true, false] {
        let mut f = fixture();
        let qh = f.queue.handle();
        let surface = f
            .client
            .compositor
            .as_ref()
            .unwrap()
            .create_surface(&qh, ());
        let toplevel = xdg_surface_for(&f, &surface).get_toplevel(&qh, ());
        if max {
            toplevel.set_max_size(-1, 200);
        } else {
            toplevel.set_min_size(200, i32::MIN);
        }
        let error = protocol_error(&mut f);
        assert_eq!(error.object_interface, "xdg_toplevel", "{error:?}");
        assert_eq!(
            error.code,
            wayland_protocols::xdg::shell::client::xdg_toplevel::Error::InvalidSize as u32,
            "{error:?}"
        );
        another_client_is_served(&mut f);
    }
}

/// #203: a negative parent size on a positioner panicked in `Size::new`.
/// Mutter accepts any parent size; the popup still opens.
#[test]
fn a_negative_positioner_parent_size_is_ignored() {
    let mut f = fixture();
    let qh = f.queue.handle();
    let positioner = positioner(&f);
    positioner.set_parent_size(-5, i32::MIN);
    positioner.set_anchor(Anchor::TopLeft);
    positioner.set_gravity(Gravity::BottomRight);
    let surface = f
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let _popup =
        xdg_surface_for(&f, &surface).get_popup(Some(&f.toplevel_xdg), &positioner, &qh, ());
    surface.commit();
    pump(&mut f, |c| c.popup_configure.is_some());
    assert_eq!(f.client.popup_configure, Some((10, 10, 100, 50)));
    assert!(f.conn.protocol_error().is_none());
}

/// Mutter shows the window menu only for the serial of the latest press on
/// the window (xdg_toplevel_show_window_menu): the fuzzer's request with no
/// input at all opened the shell's modal menu and left it over the session.
#[test]
fn the_window_menu_needs_the_latest_press_on_the_window() {
    let mut f = fixture();
    let seat = f.client.seat.clone().unwrap();
    f.toplevel.show_window_menu(&seat, 1, 20, 10);
    sync(&mut f);
    assert!(
        f.manager.take_menu_requests().is_empty(),
        "no press, no menu"
    );
    let inside = (f.window_origin + Point::from((300, 200))).to_f64();
    f.manager.pointer_motion(&mut f.comp.state, inside, 2);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 3);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 4);
    sync(&mut f);
    let serial = f.client.press_serial.expect("the press reached the window");
    f.toplevel
        .show_window_menu(&seat, serial.wrapping_add(1), 20, 10);
    sync(&mut f);
    assert!(
        f.manager.take_menu_requests().is_empty(),
        "another serial, no menu"
    );
    // After the release, as when GTK asks on press and the release is in.
    f.toplevel.show_window_menu(&seat, serial, 20, 10);
    sync(&mut f);
    assert_eq!(f.manager.take_menu_requests().len(), 1);
}

#[test]
fn a_subsurface_cannot_be_placed_above_or_below_itself() {
    for above in [true, false] {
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
            &f.toplevel_surface,
            &qh,
            (),
        );
        sync(&mut f);
        if above {
            subsurface.place_above(&child);
        } else {
            subsurface.place_below(&child);
        }
        let error = protocol_error(&mut f);
        assert_eq!(error.object_interface, "wl_subsurface", "{error:?}");
        assert_eq!(
            error.code,
            wayland_client::protocol::wl_subsurface::Error::BadSurface as u32,
            "{error:?}"
        );
        another_client_is_served(&mut f);
    }
}

/// A `wl_shm` buffer of its own pool, kept alive while attached.
struct ShmBuffer {
    _file: std::fs::File,
    _pool: WlShmPool,
    buffer: WlBuffer,
}

fn shm_buffer(f: &Fixture, width: i32, height: i32) -> ShmBuffer {
    let stride = width * 4;
    let file = tempfile::tempfile().unwrap();
    file.set_len((stride * height) as u64).unwrap();
    let qh = f.queue.handle();
    let pool = f
        .client
        .shm
        .as_ref()
        .unwrap()
        .create_pool(file.as_fd(), stride * height, &qh, ());
    let buffer = pool.create_buffer(0, width, height, stride, Format::Argb8888, &qh, ());
    ShmBuffer {
        _file: file,
        _pool: pool,
        buffer,
    }
}

/// GTK 4 draws some popovers (Connections' address popover) in a
/// subsurface of the toplevel. The pointer enters the topmost surface of
/// the tree whose input region holds it, as Mutter picks it: the
/// subsurface over its own area, the toplevel elsewhere. A subsurface
/// with an empty input region (GTK's graphics offload) leaves the point
/// to the toplevel beneath it.
#[test]
fn pointer_enters_the_subsurface_taking_input_under_it() {
    let mut f = fixture();
    let qh = f.queue.handle();
    let compositor = f.client.compositor.clone().unwrap();
    let subcompositor = f.client.subcompositor.clone().unwrap();
    let parent = shm_buffer(&f, 320, 200);
    let popover = compositor.create_surface(&qh, ());
    let popover_sub = subcompositor.get_subsurface(&popover, &f.toplevel_surface, &qh, ());
    popover_sub.set_position(20, 20);
    let popover_buffer = shm_buffer(&f, 100, 50);
    popover.attach(Some(&popover_buffer.buffer), 0, 0);
    popover.commit();
    let offload = compositor.create_surface(&qh, ());
    let offload_sub = subcompositor.get_subsurface(&offload, &f.toplevel_surface, &qh, ());
    offload_sub.set_position(150, 20);
    let empty = compositor.create_region(&qh, ());
    offload.set_input_region(Some(&empty));
    let offload_buffer = shm_buffer(&f, 100, 50);
    offload.attach(Some(&offload_buffer.buffer), 0, 0);
    offload.commit();
    // Synchronized subsurfaces apply with their parent's commit.
    f.toplevel_surface.attach(Some(&parent.buffer), 0, 0);
    f.toplevel_surface.commit();
    sync(&mut f);
    sync(&mut f);
    let (_, geometry) = f.manager.visible_windows()[0].clone();
    f.window_origin = geometry.loc;

    let enter_at = |f: &mut Fixture, x: i32, y: i32| {
        let at = f.window_origin + Point::from((x, y));
        f.manager.pointer_motion(&mut f.comp.state, at.to_f64(), 1);
        sync(f);
        f.client.pointer_entered.last().copied()
    };
    let toplevel = Some(f.toplevel_surface.id().protocol_id());
    assert_eq!(enter_at(&mut f, 40, 40), Some(popover.id().protocol_id()));
    assert_eq!(
        enter_at(&mut f, 180, 40),
        toplevel,
        "an empty input region took the pointer"
    );
    assert_eq!(enter_at(&mut f, 40, 40), Some(popover.id().protocol_id()));
    assert_eq!(enter_at(&mut f, 40, 150), toplevel);
}

#[test]
fn only_a_menu_lifts_its_shell_surface_above_the_dash() {
    // #3073: an input method's candidate popup or a tooltip takes no
    // grab, and left the app grid stacked over the dash.
    let mut f = shell_fixture();
    let (grid, grid_role) = map_named_layer(
        &mut f,
        ClientLayer::Top,
        tuna_shell_control::APP_GRID_NAMESPACE,
        ClientKeyboard::None,
    );
    let (dash, _dash_role) = map_named_layer(
        &mut f,
        ClientLayer::Top,
        tuna_shell_control::DASH_NAMESPACE,
        ClientKeyboard::None,
    );
    let order = |f: &Fixture| -> Vec<u32> {
        tuna_compositor::layer::layer_layout(&f.comp.state)
            .iter()
            .map(|(surface, _, _)| {
                smithay::reexports::wayland_server::Resource::id(surface).protocol_id()
            })
            .collect()
    };
    let (grid, dash) = (grid.id().protocol_id(), dash.id().protocol_id());

    let (tooltip_surface, tooltip) = open_popup_on(&mut f, Some(&grid_role), false);
    assert_eq!(order(&f), [grid, dash], "a popup without a grab");
    tooltip.destroy();
    tooltip_surface.destroy();
    f.client.popup_configure = None;
    sync(&mut f);

    let (_menu_surface, menu) = open_popup_on(&mut f, Some(&grid_role), true);
    assert_eq!(order(&f), [dash, grid], "a menu draws over the dash");
    menu.destroy();
    sync(&mut f);
    sync(&mut f);
    assert_eq!(order(&f), [grid, dash], "closed again");
}

#[test]
fn a_bar_under_a_fullscreen_window_opens_no_menu() {
    // GNOME's panel is unmapped then: Super+S and Super+V do nothing, and
    // a menu that was open closes. Unseen, it would swallow what is typed.
    for grab in [true, false] {
        let mut f = shell_fixture();
        f.comp.state.set_output_size(1280, 800);
        let (_panel, role) = map_named_layer(
            &mut f,
            ClientLayer::Top,
            tuna_shell_control::GTK_PANEL_NAMESPACE,
            ClientKeyboard::OnDemand,
        );
        let covered = || vec!["tuna-0".to_owned()];

        assert!(f.comp.state.set_fullscreen_outputs(covered()));
        let (_menu, popup) = open_popup_on(&mut f, Some(&role), grab);
        assert!(f.client.popup_done, "refused, grab: {grab}");
        assert!(!f.comp.state.popup_grab_active());
        popup.destroy();
        sync(&mut f);

        // Without the window it opens, until another one covers the bar.
        assert!(f.comp.state.set_fullscreen_outputs(Vec::new()));
        (f.client.popup_done, f.client.popup_configure) = (false, None);
        let _menu = open_popup_on(&mut f, Some(&role), grab);
        assert!(!f.client.popup_done, "opens, grab: {grab}");
        assert_eq!(f.comp.state.popup_grab_active(), grab);
        assert!(f.comp.state.set_fullscreen_outputs(covered()));
        sync(&mut f);
        assert!(f.client.popup_done, "closed, grab: {grab}");
        assert!(!f.comp.state.popup_grab_active());
    }
}
