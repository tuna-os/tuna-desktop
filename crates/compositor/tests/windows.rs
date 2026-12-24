//! T2 window mapping, input routing, and focus-policy tests.
//!
//! Headless end-to-end coverage for `tuna_compositor::windows` with no
//! backend: real protocol clients over a socketpair map xdg_toplevels,
//! then the test drives [`WindowManager`] directly (reconcile, focus,
//! pointer/keyboard delivery, move/resize/workspace) and observes the
//! results model-side and through client listeners.
//!
//! Conventions follow `handshake.rs`: a single-threaded pump loop with a
//! bounded round budget, plain asserts, no sleeps. Every client read is
//! preceded by a server message that guarantees it (configure, sync
//! reply, key/pointer event), so no read can block. All code here is
//! original.

use std::os::unix::net::UnixStream;

use smithay::backend::input::{TabletToolCapabilities, TabletToolDescriptor, TabletToolType};
use smithay::desktop::WindowSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::utils::{IsAlive, Logical, Point, Rectangle};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::tablet_manager::{TabletDescriptor, TabletPadDescriptor};
use tuna_compositor::focus_policy::{FocusMode, FocusPolicy};
use tuna_compositor::layer::OVERVIEW_NAMESPACE;
use tuna_compositor::strip_swipe::SwipeTuning;
use tuna_compositor::tablet::TabletEvent;
use tuna_compositor::window_rules::WindowRules;
use tuna_compositor::windows::{
    AxisStop, CenterFocusedColumn, EdgePreviewSettings, FocusIndicator, FocusRing, LayoutMode,
    ManagerInput, MosaicOverflow, OpenWindowPosition, Scroll, ScrollSource, SessionMode, TileSide,
    WindowLayout, WindowManager, ALT_LEFT_KEYCODE, ARROW_DOWN_KEYCODE, ARROW_LEFT_KEYCODE,
    ARROW_RIGHT_KEYCODE, ARROW_UP_KEYCODE, B_KEYCODE, COMMA_KEYCODE, CTRL_LEFT_KEYCODE, C_KEYCODE,
    DOT_KEYCODE, END_KEYCODE, EQUAL_KEYCODE, ESCAPE_KEYCODE, F4_KEYCODE, F_KEYCODE, GRAVE_KEYCODE,
    HOME_KEYCODE, I_KEYCODE, LEFT_BRACE_KEYCODE, MINUS_KEYCODE, O_KEYCODE, PAGE_DOWN_KEYCODE,
    PAGE_UP_KEYCODE, RIGHT_BRACE_KEYCODE, R_KEYCODE, SHIFT_LEFT_KEYCODE, SUPER_LEFT_KEYCODE,
    TAB_KEYCODE, T_KEYCODE, W_KEYCODE,
};
use tuna_compositor::TestCompositor;
use tuna_shell_control::{SwitcherAction, WELCOME_NAMESPACE};
use wayland_client::{
    protocol::{
        wl_buffer::WlBuffer,
        wl_callback::WlCallback,
        wl_compositor::WlCompositor,
        wl_display::WlDisplay,
        wl_keyboard::{Event as KeyEvent, KeyState as ClientKeyState, WlKeyboard},
        wl_pointer::{ButtonState as ClientButtonState, Event as PointerEvent, WlPointer},
        wl_region::WlRegion,
        wl_registry::WlRegistry,
        wl_seat::WlSeat,
        wl_shm::WlShm,
        wl_shm_pool::WlShmPool,
        wl_subcompositor::WlSubcompositor,
        wl_subsurface::WlSubsurface,
        wl_surface::WlSurface,
    },
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
};
use wayland_protocols::wp::pointer_gestures::zv1::client::{
    zwp_pointer_gesture_hold_v1::{Event as HoldEvent, ZwpPointerGestureHoldV1},
    zwp_pointer_gesture_pinch_v1::{Event as PinchEvent, ZwpPointerGesturePinchV1},
    zwp_pointer_gesture_swipe_v1::{Event as SwipeEvent, ZwpPointerGestureSwipeV1},
    zwp_pointer_gestures_v1::ZwpPointerGesturesV1,
};
use wayland_protocols::xdg::dialog::v1::client::{
    xdg_dialog_v1::XdgDialogV1, xdg_wm_dialog_v1::XdgWmDialogV1,
};
use wayland_protocols::xdg::foreign::zv2::client::{
    zxdg_exported_v2::{self, ZxdgExportedV2},
    zxdg_exporter_v2::ZxdgExporterV2,
    zxdg_imported_v2::ZxdgImportedV2,
    zxdg_importer_v2::ZxdgImporterV2,
};
use wayland_protocols::xdg::shell::client::{
    xdg_popup::XdgPopup, xdg_positioner::XdgPositioner, xdg_surface::XdgSurface,
    xdg_toplevel::XdgToplevel, xdg_wm_base::XdgWmBase,
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{
        Anchor, Event as LayerSurfaceEvent, KeyboardInteractivity, ZwlrLayerSurfaceV1,
    },
};

const PUMP_ROUNDS: usize = 200;
/// Button code for BTN_LEFT, sent in the pointer-button test.
const BTN_LEFT: u32 = 0x110;

/// One protocol client: bound globals plus the mapped surface and every
/// observation the tests assert on.
#[derive(Default)]
struct Client {
    compositor: Option<WlCompositor>,
    /// For the tests that commit a buffer.
    shm: Option<WlShm>,
    seat: Option<WlSeat>,
    xdg_base: Option<XdgWmBase>,
    subcompositor: Option<WlSubcompositor>,
    dialogs: Option<XdgWmDialogV1>,
    exporter: Option<ZxdgExporterV2>,
    importer: Option<ZxdgImporterV2>,
    /// The last xdg-foreign handle this client's exports were given.
    export_handle: Option<String>,
    surface: Option<WlSurface>,
    xdg_surface: Option<XdgSurface>,
    toplevel: Option<XdgToplevel>,
    keyboard: Option<WlKeyboard>,
    pointer: Option<WlPointer>,
    layer_shell: Option<ZwlrLayerShellV1>,
    overview_layer: Option<ZwlrLayerSurfaceV1>,
    synced: bool,
    configured: bool,
    /// (keycode, pressed) in arrival order.
    keys: Vec<(u32, bool)>,
    keyboard_enters: Vec<Vec<u32>>,
    keyboard_enter_surfaces: Vec<WlSurface>,
    popup_done: bool,
    keyboard_leaves: u32,
    keyboard_modifiers: Vec<(u32, u32, u32, u32)>,
    pointer_enters: u32,
    pointer_motions: u32,
    /// Where on its surface the pointer last was.
    pointer_local: Option<(f64, f64)>,
    pointer_axes: u32,
    /// (button, pressed) in arrival order.
    pointer_buttons: Vec<(u32, bool)>,
    pointer_press_serial: Option<u32>,
    /// Pointer events in arrival order: 'e' enter, 'b' button, 'a' axis.
    pointer_order: Vec<char>,
    /// Every advertised toplevel size, in arrival order.
    configure_sizes: Vec<(i32, i32)>,
    /// Every advertised toplevel state array (raw wire bytes), in
    /// arrival order.
    configure_states: Vec<Vec<u8>>,
    /// Whether the server asked this client to close.
    close_requested: bool,
    gestures: Option<ZwpPointerGesturesV1>,
    swipe: Option<ZwpPointerGestureSwipeV1>,
    /// Touchpad swipe events in arrival order: 'b' begin (with its
    /// finger count in `swipe_fingers`), 'u' update, 'e' end, 'c' a
    /// cancelled end.
    swipe_events: Vec<char>,
    swipe_fingers: Vec<u32>,
    pinch: Option<ZwpPointerGesturePinchV1>,
    hold: Option<ZwpPointerGestureHoldV1>,
    /// Touchpad pinch and hold events in arrival order, as for swipes:
    /// 'b' begin, 'u' update (pinch only), 'e' end, 'c' a cancelled end.
    pinch_events: Vec<char>,
    pinch_fingers: Vec<u32>,
    /// (scale, rotation) of every pinch update.
    pinch_updates: Vec<(f64, f64)>,
    hold_events: Vec<char>,
    hold_fingers: Vec<u32>,
    /// The axis of every wl_pointer.axis_stop, vertical = 0.
    axis_stops: Vec<u32>,
    /// Every xdg_wm_base ping serial, in arrival order.
    pings: Vec<u32>,
    /// A hung client: pings are recorded but never answered.
    frozen: bool,
    /// The highest xdg_wm_base version to bind (the server's when unset).
    xdg_max_version: Option<u32>,
}

/// Whether a raw xdg-toplevel state array carries `want` (native-endian
/// uints on the wire: 1=maximized, 2=fullscreen, 4=activated per the
/// xdg-shell protocol enum).
fn has_state(states: &[u8], want: u32) -> bool {
    let (chunks, _) = states.as_chunks::<4>();
    chunks
        .iter()
        .any(|chunk| u32::from_ne_bytes(*chunk) == want)
}

impl Client {
    fn ready(&self) -> bool {
        self.compositor.is_some()
            && self.seat.is_some()
            && self.xdg_base.is_some()
            && self.keyboard.is_some()
            && self.pointer.is_some()
    }

    /// One swipe gesture object per pointer, once both are bound.
    fn ensure_swipe(&mut self, qh: &QueueHandle<Self>) {
        if self.swipe.is_some() {
            return;
        }
        if let (Some(gestures), Some(pointer)) = (&self.gestures, &self.pointer) {
            self.swipe = Some(gestures.get_swipe_gesture(pointer, qh, ()));
            self.pinch = Some(gestures.get_pinch_gesture(pointer, qh, ()));
            // Hold gestures arrived in version 3.
            if wayland_client::Proxy::version(gestures) >= 3 {
                self.hold = Some(gestures.get_hold_gesture(pointer, qh, ()));
            }
        }
    }
}

impl Dispatch<WlRegistry, ()> for Client {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: <WlRegistry as wayland_client::Proxy>::Event,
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
                    state.compositor =
                        Some(registry.bind::<WlCompositor, _, _>(name, version.min(6), qh, ()));
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind::<WlShm, _, _>(name, version.min(1), qh, ()));
                }
                "wl_subcompositor" => {
                    state.subcompositor = Some(registry.bind(name, 1, qh, ()));
                }
                "wl_seat" => {
                    // The test seat always offers keyboard and pointer, so
                    // both are acquired up front rather than on capabilities.
                    let seat = registry.bind::<WlSeat, _, _>(name, version, qh, ());
                    state.keyboard = Some(seat.get_keyboard(qh, ()));
                    state.pointer = Some(seat.get_pointer(qh, ()));
                    state.seat = Some(seat);
                    state.ensure_swipe(qh);
                }
                "zwp_pointer_gestures_v1" => {
                    state.gestures = Some(registry.bind::<ZwpPointerGesturesV1, _, _>(
                        name,
                        version.min(3),
                        qh,
                        (),
                    ));
                    state.ensure_swipe(qh);
                }
                "xdg_wm_base" => {
                    let max = state.xdg_max_version.unwrap_or(7);
                    state.xdg_base =
                        Some(registry.bind::<XdgWmBase, _, _>(name, version.min(max), qh, ()));
                }
                "xdg_wm_dialog_v1" => {
                    state.dialogs = Some(registry.bind::<XdgWmDialogV1, _, _>(name, 1, qh, ()));
                }
                "zxdg_exporter_v2" => {
                    state.exporter = Some(registry.bind::<ZxdgExporterV2, _, _>(name, 1, qh, ()));
                }
                "zxdg_importer_v2" => {
                    state.importer = Some(registry.bind::<ZxdgImporterV2, _, _>(name, 1, qh, ()));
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
        event: <WlCallback as wayland_client::Proxy>::Event,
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
        state: &mut Self,
        base: &XdgWmBase,
        event: <XdgWmBase as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_protocols::xdg::shell::client::xdg_wm_base::Event::Ping { serial } = event {
            state.pings.push(serial);
            if !state.frozen {
                base.pong(serial);
            }
        }
    }
}

impl Dispatch<XdgSurface, ()> for Client {
    fn event(
        state: &mut Self,
        xdg_surface: &XdgSurface,
        event: <XdgSurface as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_protocols::xdg::shell::client::xdg_surface::Event::Configure { serial } =
            event
        {
            xdg_surface.ack_configure(serial);
            state.configured = true;
            if let Some(surface) = &state.surface {
                surface.commit();
            }
        }
    }
}

#[test]
fn unlock_restores_newest_grabbed_popup_without_dismissing_it() {
    use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor as PopupAnchor, Gravity};
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    let mut parent = f.client_a.xdg_surface.clone().unwrap();
    let mut popups = Vec::new();
    for _ in 0..2 {
        let qh = f.queue_a.handle();
        let base = f.client_a.xdg_base.as_ref().unwrap();
        let positioner = base.create_positioner(&qh, ());
        positioner.set_size(100, 50);
        positioner.set_anchor_rect(10, 10, 1, 1);
        positioner.set_anchor(PopupAnchor::TopLeft);
        positioner.set_gravity(Gravity::BottomRight);
        let surface = f
            .client_a
            .compositor
            .as_ref()
            .unwrap()
            .create_surface(&qh, ());
        let xdg = base.get_xdg_surface(&surface, &qh, surface.clone());
        let popup = xdg.get_popup(Some(&parent), &positioner, &qh, ());
        popup.grab(f.client_a.seat.as_ref().unwrap(), 1);
        surface.commit();
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        parent = xdg;
        popups.push((surface, popup));
    }
    assert!(f.comp.state.popup_grab_active());
    assert!(!f.client_a.popup_done);
    let lock_surface = f.manager.surface_of(f.id_b).unwrap();
    f.manager.lock_input(
        &mut f.comp.state,
        &lock_surface,
        ManagerInput::Key {
            keycode: R_KEYCODE,
            pressed: true,
            time: 5000,
        },
    );
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_a.keyboard_enters.clear();
    f.client_a.keyboard_enter_surfaces.clear();
    f.client_a.keys.clear();
    f.client_b.keys.clear();
    f.manager.unlock_input(&mut f.comp.state);
    press(&mut f.manager, &mut f.comp, KEY_A);
    release(&mut f.manager, &mut f.comp, KEY_A);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(f.client_a.keyboard_enter_surfaces, [popups[1].0.clone()]);
    assert_eq!(f.client_a.keyboard_enters, [Vec::<u32>::new()]);
    assert_eq!(f.client_a.keys, [(KEY_A, true), (KEY_A, false)]);
    assert!(f.client_b.keys.is_empty());
    assert!(f.comp.state.popup_grab_active());
    assert!(!f.client_a.popup_done);
    assert_eq!(f.comp.state.pressed_key_count(), 0);
}

impl Dispatch<XdgSurface, WlSurface> for Client {
    fn event(
        _: &mut Self,
        xdg_surface: &XdgSurface,
        event: <XdgSurface as wayland_client::Proxy>::Event,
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
        event: <XdgPopup as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_protocols::xdg::shell::client::xdg_popup::Event::PopupDone = event {
            state.popup_done = true;
        }
    }
}

wayland_client::delegate_noop!(Client: ignore XdgPositioner);

impl Dispatch<XdgToplevel, ()> for Client {
    fn event(
        state: &mut Self,
        _: &XdgToplevel,
        event: <XdgToplevel as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match &event {
            wayland_protocols::xdg::shell::client::xdg_toplevel::Event::Configure {
                width,
                height,
                states,
            } => {
                state.configure_sizes.push((*width, *height));
                state.configure_states.push(states.clone());
            }
            wayland_protocols::xdg::shell::client::xdg_toplevel::Event::Close => {
                state.close_requested = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<WlKeyboard, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: <WlKeyboard as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            KeyEvent::Key {
                key,
                state: key_state,
                ..
            } => state.keys.push((
                key,
                matches!(key_state, WEnum::Value(ClientKeyState::Pressed)),
            )),
            KeyEvent::Enter { keys, surface, .. } => {
                state.keyboard_enter_surfaces.push(surface);
                let (chunks, remainder) = keys.as_chunks::<4>();
                assert!(
                    remainder.is_empty(),
                    "wl_keyboard enter carries whole key codes"
                );
                state.keyboard_enters.push(
                    chunks
                        .iter()
                        .map(|bytes| u32::from_ne_bytes(*bytes))
                        .collect(),
                );
            }
            KeyEvent::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                state
                    .keyboard_modifiers
                    .push((mods_depressed, mods_latched, mods_locked, group));
            }
            KeyEvent::Leave { .. } => state.keyboard_leaves += 1,
            _ => (),
        }
    }
}

impl Dispatch<WlPointer, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WlPointer,
        event: <WlPointer as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            PointerEvent::AxisStop { axis, .. } => state.axis_stops.push(match axis {
                WEnum::Value(a) => a as u32,
                WEnum::Unknown(a) => a,
            }),
            PointerEvent::Enter {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_local = Some((surface_x, surface_y));
                state.pointer_enters += 1;
                state.pointer_order.push('e');
            }
            PointerEvent::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_local = Some((surface_x, surface_y));
                state.pointer_motions += 1;
            }
            PointerEvent::Axis { .. } => {
                state.pointer_axes += 1;
                state.pointer_order.push('a');
            }
            PointerEvent::Button {
                button,
                state: button_state,
                serial,
                ..
            } => {
                let pressed = matches!(button_state, WEnum::Value(ClientButtonState::Pressed));
                state.pointer_buttons.push((button, pressed));
                state.pointer_order.push('b');
                if pressed {
                    state.pointer_press_serial = Some(serial);
                }
            }
            _ => {}
        }
    }
}

macro_rules! empty_dispatch {
    ($iface:ty) => {
        impl Dispatch<$iface, ()> for Client {
            fn event(
                _: &mut Self,
                _: &$iface,
                _: <$iface as wayland_client::Proxy>::Event,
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
empty_dispatch!(WlShm);
empty_dispatch!(WlShmPool);
empty_dispatch!(WlBuffer);
empty_dispatch!(WlRegion);
empty_dispatch!(WlSubcompositor);
empty_dispatch!(WlSubsurface);
empty_dispatch!(ZwlrLayerShellV1);
empty_dispatch!(ZwpPointerGesturesV1);

impl Dispatch<ZwpPointerGestureSwipeV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ZwpPointerGestureSwipeV1,
        event: SwipeEvent,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            SwipeEvent::Begin { fingers, .. } => {
                state.swipe_events.push('b');
                state.swipe_fingers.push(fingers);
            }
            SwipeEvent::Update { .. } => state.swipe_events.push('u'),
            SwipeEvent::End { cancelled, .. } => {
                state
                    .swipe_events
                    .push(if cancelled == 0 { 'e' } else { 'c' })
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpPointerGesturePinchV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ZwpPointerGesturePinchV1,
        event: PinchEvent,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            PinchEvent::Begin { fingers, .. } => {
                state.pinch_events.push('b');
                state.pinch_fingers.push(fingers);
            }
            PinchEvent::Update {
                scale, rotation, ..
            } => {
                state.pinch_events.push('u');
                state.pinch_updates.push((scale, rotation));
            }
            PinchEvent::End { cancelled, .. } => {
                state
                    .pinch_events
                    .push(if cancelled == 0 { 'e' } else { 'c' })
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpPointerGestureHoldV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ZwpPointerGestureHoldV1,
        event: HoldEvent,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            HoldEvent::Begin { fingers, .. } => {
                state.hold_events.push('b');
                state.hold_fingers.push(fingers);
            }
            HoldEvent::End { cancelled, .. } => {
                state
                    .hold_events
                    .push(if cancelled == 0 { 'e' } else { 'c' })
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for Client {
    fn event(
        _: &mut Self,
        layer: &ZwlrLayerSurfaceV1,
        event: <ZwlrLayerSurfaceV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let LayerSurfaceEvent::Configure { serial, .. } = event {
            layer.ack_configure(serial);
        }
    }
}

/// Pump the server and drain one client queue until `done` or the round
/// budget runs out. Single-threaded by design: neither side blocks, and
/// every call site guarantees a server reply first.
fn pump(
    comp: &mut TestCompositor,
    queue: &mut EventQueue<Client>,
    client: &mut Client,
    done: impl Fn(&Client) -> bool,
) {
    for _ in 0..PUMP_ROUNDS {
        queue.flush().unwrap();
        comp.pump();
        if let Some(guard) = queue.prepare_read() {
            guard.read().unwrap();
        }
        queue.dispatch_pending(client).unwrap();
        if done(client) {
            return;
        }
    }
    panic!("pump budget exhausted");
}

/// Connect one client and bind globals (compositor, seat with keyboard
/// and pointer, xdg shell).
fn connect(comp: &mut TestCompositor) -> (Connection, EventQueue<Client>, Client) {
    connect_with(comp, TestCompositor::add_client)
}

/// Connect the supervised shell: the only client offered layer-shell
/// (#1048), so every shell layer surface below comes from here.
fn connect_shell(comp: &mut TestCompositor) -> (Connection, EventQueue<Client>, Client) {
    connect_with(comp, TestCompositor::add_shell_client)
}

fn connect_with(
    comp: &mut TestCompositor,
    admit: fn(&mut TestCompositor, UnixStream) -> wayland_server::Client,
) -> (Connection, EventQueue<Client>, Client) {
    connect_client(comp, admit, Client::default())
}

/// Connect `client` (fresh, possibly with binding limits set).
fn connect_client(
    comp: &mut TestCompositor,
    admit: fn(&mut TestCompositor, UnixStream) -> wayland_server::Client,
    mut client: Client,
) -> (Connection, EventQueue<Client>, Client) {
    let (server_stream, client_stream) = UnixStream::pair().unwrap();
    admit(comp, server_stream);
    let conn = Connection::from_socket(client_stream).unwrap();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    pump(comp, &mut queue, &mut client, |c| c.ready());
    (conn, queue, client)
}

/// Map one titled toplevel on an already-connected client.
fn map_toplevel(
    comp: &mut TestCompositor,
    conn: &Connection,
    queue: &mut EventQueue<Client>,
    client: &mut Client,
    title: &str,
) {
    let qh = queue.handle();
    let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
    let xdg_surface = client
        .xdg_base
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surface.get_toplevel(&qh, ());
    toplevel.set_title(title.to_owned());
    surface.commit();
    client.surface = Some(surface);
    client.xdg_surface = Some(xdg_surface.clone());
    client.toplevel = Some(toplevel);
    client.configured = false;
    client.synced = false;
    conn.display().sync(&qh, ());
    // Only the sync barrier is awaited here: the initial configure is not
    // sent by the server until `WindowManager::reconcile` maps the
    // surface (which calls `send_configure`), so waiting for it now
    // would deadlock. The configure round-trip drains in `sync_client`
    // after reconcile.
    pump(comp, queue, client, |c| c.synced);
}

/// Drain one client's pending server messages behind a sync barrier.
fn sync_client(
    comp: &mut TestCompositor,
    conn: &Connection,
    queue: &mut EventQueue<Client>,
    client: &mut Client,
) {
    let qh = queue.handle();
    client.synced = false;
    conn.display().sync(&qh, ());
    pump(comp, queue, client, |c| c.synced);
}

/// Two mapped windows ("alpha" from client A, "beta" from client B) with
/// a reconciled manager. Geometry: alpha at (0,0), beta cascaded to
/// (50,50), both 800x600.
struct Fixture {
    comp: TestCompositor,
    manager: WindowManager,
    conn_a: Connection,
    queue_a: EventQueue<Client>,
    client_a: Client,
    conn_b: Connection,
    queue_b: EventQueue<Client>,
    client_b: Client,
    id_a: u64,
    id_b: u64,
}

fn two_windows() -> Fixture {
    two_windows_with_delivery_observer(false)
}

fn two_windows_with_delivery_observer(observe: bool) -> Fixture {
    let mut comp = TestCompositor::new();
    // The manager first: its seat capabilities must exist before the
    // clients' `get_keyboard`/`get_pointer` requests arrive, or smithay
    // leaves those resources permanently inactive. This mirrors
    // `Runtime::launch`, which builds the manager before accepting
    // clients.
    let mut manager = comp.window_manager();
    if observe {
        comp.test_seat()
            .get_keyboard()
            .unwrap()
            .enable_delivery_observer();
    }
    let (conn_a, mut queue_a, mut client_a) = connect(&mut comp);
    map_toplevel(&mut comp, &conn_a, &mut queue_a, &mut client_a, "alpha");
    let (conn_b, mut queue_b, mut client_b) = connect(&mut comp);
    map_toplevel(&mut comp, &conn_b, &mut queue_b, &mut client_b, "beta");
    manager.reconcile(&mut comp.state);
    sync_client(&mut comp, &conn_a, &mut queue_a, &mut client_a);
    sync_client(&mut comp, &conn_b, &mut queue_b, &mut client_b);
    let id_a = manager
        .model()
        .windows()
        .find(|w| w.title == "alpha")
        .unwrap()
        .id;
    let id_b = manager
        .model()
        .windows()
        .find(|w| w.title == "beta")
        .unwrap()
        .id;
    Fixture {
        comp,
        manager,
        conn_a,
        queue_a,
        client_a,
        conn_b,
        queue_b,
        client_b,
        id_a,
        id_b,
    }
}

/// A point inside alpha (0,0-800,600) but outside beta (50,50-850,650).
fn alpha_only() -> Point<f64, Logical> {
    (10.0, 10.0).into()
}

/// A point inside beta but outside alpha (x >= 800).
fn beta_only() -> Point<f64, Logical> {
    (810.0, 100.0).into()
}

#[test]
fn two_toplevels_map_with_cascaded_geometry() {
    let f = two_windows();
    assert_eq!(f.manager.model().windows().count(), 2);

    let geo_a = f.manager.geometry(f.id_a).unwrap();
    let geo_b = f.manager.geometry(f.id_b).unwrap();
    assert_eq!((geo_a.size.w, geo_a.size.h), (800, 600));
    assert_eq!((geo_b.size.w, geo_b.size.h), (800, 600));
    let mut locs = vec![(geo_a.loc.x, geo_a.loc.y), (geo_b.loc.x, geo_b.loc.y)];
    locs.sort();
    assert_eq!(locs, vec![(0, 0), (50, 50)]);

    // Mapping focuses: exactly one window holds keyboard focus.
    let focused = f.manager.model().focused().unwrap();
    assert!(focused == f.id_a || focused == f.id_b);
    assert_eq!(f.manager.visible_windows().len(), 2);
}

#[test]
fn focus_follows_clicks_not_motion() {
    // GNOME's default click-to-focus: hovering never focuses or raises.
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    f.manager
        .pointer_motion(&mut f.comp.state, beta_only(), 1000);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 1001);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 1002);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    f.manager
        .pointer_motion(&mut f.comp.state, alpha_only(), 1003);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
}

/// GNOME's focus policy with the pointer-rest delay off unless asked.
fn policy(mode: FocusMode) -> FocusPolicy {
    FocusPolicy {
        mode,
        focus_change_on_pointer_rest: false,
        ..FocusPolicy::default()
    }
}

/// A point on neither window (alpha 0,0-800,600; beta 50,50-850,650).
fn desktop() -> Point<f64, Logical> {
    (1000.0, 700.0).into()
}

fn top(f: &Fixture) -> Option<u64> {
    f.manager.stacking_order().last().copied()
}

#[test]
fn sloppy_focus_follows_enter_without_raising_and_keeps_focus_on_the_desktop() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    f.manager.set_focus_policy(policy(FocusMode::Sloppy));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    let enters = f.client_a.keyboard_enters.len();
    f.manager.pointer_motion(&mut f.comp.state, beta_only(), 1);
    f.manager.pointer_motion(&mut f.comp.state, alpha_only(), 2);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    assert_eq!(top(&f), Some(f.id_b), "sloppy focus never raises");
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert!(
        f.client_a.keyboard_enters.len() > enters,
        "the entered window's client takes the keyboard"
    );
    f.manager.pointer_motion(&mut f.comp.state, desktop(), 3);
    assert_eq!(
        f.manager.model().focused(),
        Some(f.id_a),
        "sloppy keeps focus over the desktop"
    );
    // Back to click focus: hovering changes nothing again.
    f.manager.set_focus_policy(policy(FocusMode::Click));
    f.manager.pointer_motion(&mut f.comp.state, beta_only(), 4);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
}

#[test]
fn mouse_focus_unfocuses_when_the_pointer_reaches_no_window() {
    let mut f = two_windows();
    f.manager.set_focus_policy(policy(FocusMode::Mouse));
    f.manager.pointer_motion(&mut f.comp.state, alpha_only(), 1);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    f.manager.pointer_motion(&mut f.comp.state, desktop(), 2);
    assert_eq!(f.manager.model().focused(), None);
    f.manager.pointer_motion(&mut f.comp.state, beta_only(), 3);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
}

#[test]
fn pointer_rest_focuses_only_once_the_pointer_stops() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    f.manager.set_focus_policy(FocusPolicy {
        mode: FocusMode::Sloppy,
        ..FocusPolicy::default()
    });
    f.manager.pointer_motion(&mut f.comp.state, beta_only(), 1);
    f.manager.pointer_motion(&mut f.comp.state, alpha_only(), 2);
    assert_eq!(f.manager.model().focused(), Some(f.id_b), "not yet rested");
    let first = f.manager.focus_deadline().expect("a rest check is queued");
    // Still moving inside alpha at the check: it polls again.
    f.manager
        .pointer_motion(&mut f.comp.state, (20.0, 20.0).into(), 3);
    f.manager.run_focus_timers(&mut f.comp.state, first);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    let second = f.manager.focus_deadline().expect("polled again");
    assert!(second > first);
    f.manager.run_focus_timers(&mut f.comp.state, second);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    assert_eq!(f.manager.focus_deadline(), None);
}

#[test]
fn auto_raise_raises_after_its_delay_only_under_the_pointer() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    f.manager.set_focus_policy(FocusPolicy {
        auto_raise: true,
        auto_raise_delay: std::time::Duration::from_millis(300),
        ..policy(FocusMode::Sloppy)
    });
    f.manager.pointer_motion(&mut f.comp.state, beta_only(), 1);
    f.manager.pointer_motion(&mut f.comp.state, alpha_only(), 2);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    assert_eq!(top(&f), Some(f.id_b), "not raised before the delay");
    let due = f.manager.focus_deadline().expect("auto-raise queued");
    f.manager
        .run_focus_timers(&mut f.comp.state, due - std::time::Duration::from_millis(1));
    assert_eq!(top(&f), Some(f.id_b));
    f.manager.run_focus_timers(&mut f.comp.state, due);
    assert_eq!(top(&f), Some(f.id_a), "auto-raised after 300 ms");
    // Beta, entered and left before its delay, is not raised.
    f.manager.pointer_motion(&mut f.comp.state, beta_only(), 3);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    f.manager.pointer_motion(&mut f.comp.state, desktop(), 4);
    let due = f
        .manager
        .focus_deadline()
        .expect("beta's auto-raise queued");
    f.manager.run_focus_timers(&mut f.comp.state, due);
    assert_eq!(
        top(&f),
        Some(f.id_a),
        "no raise once the pointer left the window"
    );
    assert_eq!(f.manager.focus_deadline(), None);
    // Click focus never auto-raises.
    f.manager.set_focus_policy(FocusPolicy {
        auto_raise: true,
        ..policy(FocusMode::Click)
    });
    f.manager.pointer_motion(&mut f.comp.state, alpha_only(), 6);
    assert_eq!(f.manager.focus_deadline(), None);
}

#[test]
fn raise_on_click_off_focuses_without_raising_and_still_delivers() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    f.manager.set_focus_policy(FocusPolicy {
        raise_on_click: false,
        ..policy(FocusMode::Click)
    });
    f.manager.pointer_motion(&mut f.comp.state, alpha_only(), 1);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 2);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 3);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    assert_eq!(top(&f), Some(f.id_b), "clicked window stays beneath");
    pump(&mut f.comp, &mut f.queue_a, &mut f.client_a, |c| {
        c.pointer_buttons.len() >= 2
    });
    assert_eq!(
        f.client_a.pointer_buttons,
        vec![(BTN_LEFT, true), (BTN_LEFT, false)]
    );
    // raise-on-click back on: a click raises the already focused window.
    f.manager.set_focus_policy(policy(FocusMode::Click));
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 4);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 5);
    assert_eq!(top(&f), Some(f.id_a));
}

#[test]
fn shell_activation_raises_even_without_raise_on_click() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    f.manager.set_focus_policy(FocusPolicy {
        raise_on_click: false,
        ..policy(FocusMode::Click)
    });
    // The shell's activation is Mutter's pager activation: raised.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    assert_eq!(top(&f), Some(f.id_a));
}

#[test]
fn short_modifier_grab_raises_at_release_without_raise_on_click() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    f.manager.set_focus_policy(FocusPolicy {
        raise_on_click: false,
        ..policy(FocusMode::Click)
    });
    // A real output: drops away from its edges never snap.
    f.comp.state.set_output_size(1280, 800);
    let start = f.manager.geometry(f.id_a).unwrap();
    // Left of beta (x < 50), well below the top-edge snap.
    f.manager
        .pointer_motion(&mut f.comp.state, (20.0, 300.0).into(), 1);
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    // Moved 20 px: a real drag, never raised.
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 2);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    assert_eq!(
        top(&f),
        Some(f.id_b),
        "the grab does not raise at its start"
    );
    f.manager
        .pointer_motion(&mut f.comp.state, (40.0, 300.0).into(), 3);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 4);
    assert_eq!(
        f.manager.geometry(f.id_a).unwrap().loc,
        start.loc + Point::from((20, 0))
    );
    assert_eq!(top(&f), Some(f.id_b));
    // Moved under 8 px: raised when released.
    f.manager
        .pointer_motion(&mut f.comp.state, (40.0, 310.0).into(), 5);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 6);
    f.manager
        .pointer_motion(&mut f.comp.state, (44.0, 313.0).into(), 7);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 8);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(top(&f), Some(f.id_a));
    assert!(
        f.client_a.pointer_buttons.is_empty(),
        "modifier presses stay with the compositor"
    );
}

#[test]
fn activation_focus_stays_until_the_pointer_travels_fifty_pixels() {
    let mut f = two_windows();
    f.manager.set_focus_policy(policy(FocusMode::Sloppy));
    f.manager.pointer_motion(&mut f.comp.state, beta_only(), 1);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    // Alt+Tab-style activation of alpha while the pointer rests on beta.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    f.manager.repick_pointer_window(&mut f.comp.state);
    f.manager
        .pointer_motion(&mut f.comp.state, (810.0, 130.0).into(), 2);
    assert_eq!(
        f.manager.model().focused(),
        Some(f.id_a),
        "30 px of motion inside beta keeps the activated window"
    );
    f.manager
        .pointer_motion(&mut f.comp.state, (810.0, 160.0).into(), 3);
    assert_eq!(
        f.manager.model().focused(),
        Some(f.id_b),
        "past 50 px the window under the pointer takes focus"
    );
}

#[test]
fn focus_api_targets_rejects_and_clears() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    // Unknown ids are rejected and leave focus untouched.
    assert!(!f.manager.focus(&mut f.comp.state, Some(999)));
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    assert!(f.manager.focus(&mut f.comp.state, None));
    assert_eq!(f.manager.model().focused(), None);
}

#[test]
fn focused_client_receives_keyboard_input() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_a.keys.clear();
    f.client_b.keys.clear();

    // Smithay takes XKB codespace and sends `raw - 8` on the wire,
    // so the client observes the evdev keycode we fed in.
    const KEY_IN: u32 = 30;
    const KEY_WIRE: u32 = KEY_IN;
    assert!(f
        .manager
        .keyboard_key(&mut f.comp.state, KEY_IN, true, 2000));
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        !c.keys.is_empty()
    });
    assert!(f
        .manager
        .keyboard_key(&mut f.comp.state, KEY_IN, false, 2001));
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.keys.len() >= 2
    });

    assert_eq!(f.client_b.keys, vec![(KEY_WIRE, true), (KEY_WIRE, false)]);
    assert!(
        f.client_a.keys.is_empty(),
        "unfocused client must receive no keys: {:?}",
        f.client_a.keys
    );
}

#[test]
fn pointer_client_receives_motion_and_button() {
    let mut f = two_windows();
    f.manager
        .pointer_motion(&mut f.comp.state, beta_only(), 3000);
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.pointer_enters > 0
    });
    assert!(f.client_b.pointer_enters > 0);
    // A fresh enter carries no trailing motion event; a second motion on
    // the same target produces one.
    f.manager
        .pointer_motion(&mut f.comp.state, (811.0, 101.0).into(), 3001);
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.pointer_motions > 0
    });
    assert!(f.client_b.pointer_motions > 0);

    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 3002);
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        !c.pointer_buttons.is_empty()
    });
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 3003);
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.pointer_buttons.len() >= 2
    });
    assert_eq!(
        f.client_b.pointer_buttons,
        vec![(BTN_LEFT, true), (BTN_LEFT, false)]
    );
    // Click-to-focus: the press lands on beta under the cursor.
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    // Motion over beta never reaches alpha's client.
    assert_eq!(f.client_a.pointer_motions, 0);
    assert!(f.client_a.pointer_buttons.is_empty());
}

#[test]
fn move_and_resize_update_geometry_and_advertise_size() {
    let mut f = two_windows();
    assert!(f.manager.move_window(f.id_b, 50, 60));
    let moved = f.manager.geometry(f.id_b).unwrap();
    assert_eq!((moved.loc.x, moved.loc.y), (100, 110));
    assert!(!f.manager.move_window(999, 1, 1));

    assert!(f.manager.resize_window(f.id_b, 400, 300));
    let resized = f.manager.geometry(f.id_b).unwrap();
    assert_eq!((resized.size.w, resized.size.h), (400, 300));
    assert!(!f.manager.resize_window(f.id_b, 0, 100));
    assert!(!f.manager.resize_window(999, 400, 300));

    // The resize is advertised: the client observes the new size.
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.configure_sizes.last() == Some(&(400, 300))
    });
}

#[test]
fn move_to_workspace_updates_model() {
    let mut f = two_windows();
    assert!(f.manager.move_to_workspace(&mut f.comp.state, f.id_a, 3));
    assert_eq!(f.manager.model().window(f.id_a).unwrap().workspace, 3);
    // Untouched windows keep their workspace.
    assert_eq!(f.manager.model().window(f.id_b).unwrap().workspace, 0);
    assert!(!f.manager.move_to_workspace(&mut f.comp.state, 999, 3));
}

/// xdg_toplevel states on the wire: `activated`, and `suspended`
/// (xdg-shell v6).
const ACTIVATED: u32 = 4;
const SUSPENDED: u32 = 9;

/// The windows a frame drawn now shows when nothing is culled: what the
/// runtime hands [`WindowManager::update_suspended`] before drawing.
fn scene(manager: &WindowManager) -> Vec<u64> {
    manager
        .render_entries()
        .into_iter()
        .map(|(id, _, _)| id)
        .collect()
}

fn ever_suspended(client: &Client) -> bool {
    client
        .configure_states
        .iter()
        .any(|states| has_state(states, SUSPENDED))
}

#[test]
fn a_window_on_another_workspace_is_suspended_after_three_seconds_and_resumes_before_it_is_drawn() {
    let mut f = two_windows();
    assert!(f.manager.move_to_workspace(&mut f.comp.state, f.id_b, 1));
    assert!(!scene(&f.manager).contains(&f.id_b));
    let t0 = std::time::Instant::now();
    f.manager.update_suspended(&scene(&f.manager), t0);
    let due = f
        .manager
        .suspend_deadline()
        .expect("the hidden window's timeout runs");
    // Mutter's SUSPEND_HIDDEN_TIMEOUT_S.
    assert_eq!(due, t0 + std::time::Duration::from_secs(3));
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_b.configure_states.clear();
    f.manager.update_suspended(
        &scene(&f.manager),
        due - std::time::Duration::from_millis(1),
    );
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert!(!f.manager.is_suspended(f.id_b));
    assert!(
        f.client_b.configure_states.is_empty(),
        "hidden, not suspended"
    );
    f.manager.update_suspended(&scene(&f.manager), due);
    assert!(f.manager.is_suspended(f.id_b));
    assert_eq!(f.manager.suspended_windows(), vec![f.id_b]);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(f.client_b.configure_states.len(), 1);
    assert!(ever_suspended(&f.client_b));
    // Staying hidden is told nothing more.
    let later = due + std::time::Duration::from_secs(10);
    f.manager.update_suspended(&scene(&f.manager), later);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(f.client_b.configure_states.len(), 1);
    // The window on screen all along is never suspended.
    assert!(!f.manager.is_suspended(f.id_a));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert!(!ever_suspended(&f.client_a));
    // Switching to its workspace: the first frame that draws it resumes
    // it before drawing.
    assert!(f.manager.switch_relative(&mut f.comp.state, 1));
    let shown = scene(&f.manager);
    assert!(shown.contains(&f.id_b));
    f.manager.update_suspended(&shown, later);
    assert!(!f.manager.is_suspended(f.id_b));
    // Alpha, left behind, starts its own timeout.
    assert!(!shown.contains(&f.id_a));
    assert_eq!(
        f.manager.suspend_deadline(),
        Some(later + std::time::Duration::from_secs(3))
    );
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert!(f
        .client_b
        .configure_states
        .last()
        .is_some_and(|states| !has_state(states, SUSPENDED)));
}

#[test]
fn a_minimized_window_is_suspended_and_resumes_when_unminimized() {
    let mut f = two_windows();
    assert!(f.manager.minimize(&mut f.comp.state, f.id_b));
    assert!(!scene(&f.manager).contains(&f.id_b));
    let t0 = std::time::Instant::now();
    f.manager.update_suspended(&scene(&f.manager), t0);
    let due = t0 + std::time::Duration::from_secs(3);
    f.manager.update_suspended(&scene(&f.manager), due);
    assert!(f.manager.is_suspended(f.id_b));
    assert!(!f.manager.is_suspended(f.id_a));
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert!(f
        .client_b
        .configure_states
        .last()
        .is_some_and(|states| has_state(states, SUSPENDED)));
    // Activating it brings it back; the frame that draws it resumes it.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    let shown = scene(&f.manager);
    assert!(shown.contains(&f.id_b));
    f.manager.update_suspended(&shown, due);
    assert!(!f.manager.is_suspended(f.id_b));
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    let last = f.client_b.configure_states.last().unwrap();
    assert!(!has_state(last, SUSPENDED) && has_state(last, ACTIVATED));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert!(!ever_suspended(&f.client_a));
}

#[test]
fn xdg_shell_v5_clients_are_never_told_they_are_suspended() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let (conn, mut queue, mut client) = connect_client(
        &mut comp,
        TestCompositor::add_client,
        Client {
            xdg_max_version: Some(5),
            ..Client::default()
        },
    );
    assert_eq!(
        wayland_client::Proxy::version(client.xdg_base.as_ref().unwrap()),
        5
    );
    map_toplevel(&mut comp, &conn, &mut queue, &mut client, "v5");
    manager.reconcile(&mut comp.state);
    sync_client(&mut comp, &conn, &mut queue, &mut client);
    let id = manager
        .model()
        .windows()
        .find(|w| w.title == "v5")
        .unwrap()
        .id;
    assert!(manager.move_to_workspace(&mut comp.state, id, 1));
    sync_client(&mut comp, &conn, &mut queue, &mut client);
    client.configure_states.clear();
    let t0 = std::time::Instant::now();
    manager.update_suspended(&scene(&manager), t0);
    let due = t0 + std::time::Duration::from_secs(3);
    manager.update_suspended(&scene(&manager), due);
    assert!(manager.is_suspended(id));
    // Not told, so it keeps the hidden windows' frame callbacks.
    assert!(manager.told_suspended_surfaces().is_empty());
    sync_client(&mut comp, &conn, &mut queue, &mut client);
    assert!(client.configure_states.is_empty(), "no configure at all");
    assert!(manager.switch_relative(&mut comp.state, 1));
    manager.update_suspended(&scene(&manager), due);
    assert!(!manager.is_suspended(id));
    sync_client(&mut comp, &conn, &mut queue, &mut client);
    assert!(!ever_suspended(&client));
}

#[test]
fn deactivation_sends_exactly_one_configure() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    f.client_a.configure_states.clear();
    // Alpha is both the focused and the last activated window: it is
    // told once that it lost activation.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(
        f.client_a.configure_states.len(),
        1,
        "{:?}",
        f.client_a.configure_states
    );
    assert!(!has_state(&f.client_a.configure_states[0], ACTIVATED));
    // Focus leaving every window (to the shell) deactivates once too.
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_b.configure_states.clear();
    assert!(f.manager.focus(&mut f.comp.state, None));
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(
        f.client_b.configure_states.len(),
        1,
        "{:?}",
        f.client_b.configure_states
    );
    assert!(!has_state(&f.client_b.configure_states[0], ACTIVATED));
}

#[test]
fn window_menu_actions_follow_gnome() {
    use tuna_shell_control::WindowAction;
    let mut f = two_windows();
    // Always on Visible Workspace: shown on the next workspace too.
    assert!(f
        .manager
        .window_action(&mut f.comp.state, f.id_a, WindowAction::ToggleSticky));
    assert!(f.manager.is_sticky(f.id_a));
    assert!(f.manager.switch_relative(&mut f.comp.state, 1));
    assert_eq!(
        f.manager.visible_windows().len(),
        1,
        "only the sticky window shows"
    );
    assert!(f.manager.switch_relative(&mut f.comp.state, -1));
    // Hide takes it off the screen; activating it brings it back.
    assert!(f
        .manager
        .window_action(&mut f.comp.state, f.id_b, WindowAction::Minimize));
    assert!(f.manager.is_minimized(f.id_b));
    assert_eq!(f.manager.visible_windows().len(), 1);
    assert_ne!(f.manager.model().focused(), Some(f.id_b));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    assert!(!f.manager.is_minimized(f.id_b));
    // Move to Workspace: right, then left; none to the left of the first.
    assert!(f.manager.window_action(
        &mut f.comp.state,
        f.id_b,
        WindowAction::MoveToWorkspaceRight
    ));
    assert_eq!(f.manager.model().window(f.id_b).unwrap().workspace, 1);
    assert!(f.manager.workspace_left_of(f.id_b));
    assert!(f
        .manager
        .window_action(&mut f.comp.state, f.id_b, WindowAction::MoveToWorkspaceLeft));
    assert_eq!(f.manager.model().window(f.id_b).unwrap().workspace, 0);
    assert!(!f.manager.workspace_left_of(f.id_b));
    // Fixed workspaces keep the clamp: none to the left of the first.
    f.manager.model_mut().set_fixed_workspace_count(Some(3));
    assert!(!f
        .manager
        .window_action(&mut f.comp.state, f.id_b, WindowAction::MoveToWorkspaceLeft));
    f.manager.model_mut().set_fixed_workspace_count(None);
    // Always on Top stays above a newly focused window.
    assert!(f
        .manager
        .window_action(&mut f.comp.state, f.id_b, WindowAction::ToggleAbove));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    let top = f.manager.visible_windows().last().map(|(w, _)| w.clone());
    let b_surface = f.manager.surface_of(f.id_b);
    assert_eq!(
        top.and_then(|w| w.wl_surface().map(|s| s.into_owned())),
        b_surface
    );
}

/// `toggle-on-all-workspaces` twice: the window reports being on every
/// workspace and follows the view, then stays where it was unstuck.
#[test]
fn toggle_sticky_twice_ends_on_the_workspace_in_view() {
    use tuna_shell_control::WindowAction;
    let mut f = two_windows();
    let toggle = |f: &mut Fixture| {
        assert!(f
            .manager
            .window_action(&mut f.comp.state, f.id_b, WindowAction::ToggleSticky));
        f.manager.model().window(f.id_b).unwrap().on_all_workspaces
    };
    let shown_on = |f: &Fixture| {
        let windows = f.manager.overview_windows();
        windows.iter().find(|w| w.id == f.id_b).unwrap().workspace
    };
    assert!(toggle(&mut f));
    assert!(f.manager.switch_relative(&mut f.comp.state, 1));
    assert_eq!(shown_on(&f), 1);
    assert!(f.manager.switch_relative(&mut f.comp.state, -1));
    assert!(!toggle(&mut f));
    assert!(f.manager.switch_relative(&mut f.comp.state, 1));
    assert_eq!(shown_on(&f), 0);
}

#[test]
fn switch_relative_creates_next_and_clamps_at_first() {
    let mut f = two_windows();
    // +1 past the only workspace creates id 1; it is empty, so focus
    // clears while both windows stay mapped-but-hidden on 0.
    assert!(f.manager.switch_relative(&mut f.comp.state, 1));
    assert_eq!(f.manager.model().active_workspace(), 1);
    assert_eq!(f.manager.model().focused(), None);
    assert_eq!(f.manager.model().workspaces(), &[0, 1]);
    assert!(f.manager.visible_windows().is_empty());
    // -1 returns to 0 and refocuses its topmost window.
    assert!(f.manager.switch_relative(&mut f.comp.state, -1));
    assert_eq!(f.manager.model().active_workspace(), 0);
    assert!(f.manager.model().focused().is_some());
    assert_eq!(f.manager.visible_windows().len(), 2);
    // -1 at the first workspace is a no-op.
    assert!(!f.manager.switch_relative(&mut f.comp.state, -1));
    assert_eq!(f.manager.model().active_workspace(), 0);
    // Unknown direct ids are rejected: dynamic creation arrives via the
    // hub's FocusWorkspace command, not the manager API.
    assert!(!f.manager.switch_workspace(&mut f.comp.state, 77));
}

#[test]
fn move_focused_relative_moves_window_and_follows() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    assert!(f.manager.move_focused_relative(&mut f.comp.state, 1));
    assert_eq!(f.manager.model().window(f.id_b).unwrap().workspace, 1);
    assert_eq!(f.manager.model().active_workspace(), 1);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    // Only beta renders now; alpha stays mapped-but-hidden on 0.
    let visible = f.manager.visible_windows();
    assert_eq!(visible.len(), 1);
    // Hidden windows are not hit-testable: motion over alpha's old spot
    // (outside beta's geometry) leaves focus on beta.
    f.manager
        .pointer_motion(&mut f.comp.state, alpha_only(), 4000);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    // No focused window: the move is rejected.
    assert!(f.manager.focus(&mut f.comp.state, None));
    assert!(!f.manager.move_focused_relative(&mut f.comp.state, 1));
}

#[test]
fn move_focused_up_from_first_workspace_prepends_under_dynamic_workspaces() {
    // GNOME 51 windowManager.js:1824-1829: Shift+Super+Page_Up on workspace
    // 0 inserts a workspace at index 0, moves the window there and follows.
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    assert_eq!(f.manager.model().active_workspace(), 0);
    assert!(f.manager.move_focused_relative(&mut f.comp.state, -1));
    let model = f.manager.model();
    assert_eq!(model.window(f.id_b).unwrap().workspace, 0);
    // Alpha shifted down with the old workspace 0.
    assert_eq!(model.window(f.id_a).unwrap().workspace, 1);
    assert_eq!(model.active_workspace(), 0);
    assert_eq!(model.focused(), Some(f.id_b));
    assert!(model.workspaces().contains(&0) && model.workspaces().contains(&1));
    // Indices stay consistent: every window sits on a known workspace.
    for id in [f.id_a, f.id_b] {
        assert!(model
            .workspaces()
            .contains(&model.window(id).unwrap().workspace));
    }
    assert_eq!(f.manager.visible_windows().len(), 1);
}

#[test]
fn move_focused_up_from_first_workspace_does_not_prepend_under_fixed_workspaces() {
    let mut f = two_windows();
    f.manager.model_mut().set_fixed_workspace_count(Some(3));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    // The existing clamp at index 0 stays: nothing is inserted or shifted.
    f.manager.move_focused_relative(&mut f.comp.state, -1);
    let model = f.manager.model();
    assert_eq!(model.window(f.id_a).unwrap().workspace, 0);
    assert_eq!(model.window(f.id_b).unwrap().workspace, 0);
    assert_eq!(model.active_workspace(), 0);
    assert_eq!(model.workspaces().len(), 3);
}

#[test]
fn move_to_workspace_left_action_prepends_under_dynamic_workspaces() {
    use tuna_shell_control::WindowAction;
    // The GTK shell owns the keys and sends MoveToWorkspaceLeft instead.
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    assert!(f
        .manager
        .window_action(&mut f.comp.state, f.id_b, WindowAction::MoveToWorkspaceLeft));
    let model = f.manager.model();
    assert_eq!(model.window(f.id_b).unwrap().workspace, 0);
    assert_eq!(model.window(f.id_a).unwrap().workspace, 1);
    assert_eq!(model.active_workspace(), 0);
    assert_eq!(model.focused(), Some(f.id_b));
}

#[test]
fn move_to_workspace_left_action_does_not_prepend_under_fixed_workspaces() {
    use tuna_shell_control::WindowAction;
    let mut f = two_windows();
    f.manager.model_mut().set_fixed_workspace_count(Some(3));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    assert!(!f
        .manager
        .window_action(&mut f.comp.state, f.id_b, WindowAction::MoveToWorkspaceLeft));
    let model = f.manager.model();
    assert_eq!(model.window(f.id_a).unwrap().workspace, 0);
    assert_eq!(model.window(f.id_b).unwrap().workspace, 0);
    assert_eq!(model.workspaces().len(), 3);
}

fn press(manager: &mut WindowManager, comp: &mut TestCompositor, keycode: u32) {
    manager.on_input(
        &mut comp.state,
        ManagerInput::Key {
            keycode,
            pressed: true,
            time: 5000,
        },
    );
}

fn release(manager: &mut WindowManager, comp: &mut TestCompositor, keycode: u32) {
    manager.on_input(
        &mut comp.state,
        ManagerInput::Key {
            keycode,
            pressed: false,
            time: 5001,
        },
    );
}

/// Evdev `a`: a bare key proving delivery by who records it.
const KEY_A: u32 = 30;

/// Real socket consumers establish positive delivery and the negative control:
/// the lock owner receives physical input while the original app does not.
#[test]
fn keyboard_delivery_observer_tracks_sends_and_lock_recipient_separately() {
    let mut f = two_windows_with_delivery_observer(true);
    let keyboard = f.comp.test_seat().get_keyboard().unwrap();
    let surface_a = f.manager.surface_of(f.id_a).unwrap();
    let surface_b = f.manager.surface_of(f.id_b).unwrap();
    let owner_a = surface_a.client().unwrap();
    let owner_b = surface_b.client().unwrap();
    assert_ne!(owner_a.id(), owner_b.id());
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    let before_a = keyboard.delivery_snapshot(&owner_a).unwrap();
    let before_b = keyboard.delivery_snapshot(&owner_b).unwrap();
    let heard_a = f.client_a.keys.len();
    let heard_b = f.client_b.keys.len();
    press(&mut f.manager, &mut f.comp, KEY_A);
    release(&mut f.manager, &mut f.comp, KEY_A);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(
        &f.client_a.keys[heard_a..],
        &[(KEY_A, true), (KEY_A, false)]
    );
    assert_eq!(f.client_b.keys.len(), heard_b);
    let positive_a = keyboard.delivery_snapshot(&owner_a).unwrap();
    assert_eq!(positive_a.client_id, owner_a.id());
    assert_eq!(
        positive_a.connection_generation,
        before_a.connection_generation
    );
    assert_eq!(
        positive_a.resources[0].resource_id,
        before_a.resources[0].resource_id
    );
    assert_eq!(
        positive_a.resources[0].binding_generation,
        before_a.resources[0].binding_generation
    );
    assert_eq!(
        positive_a.resources[0].emitted_key_events,
        before_a.resources[0].emitted_key_events + 2
    );
    assert_eq!(keyboard.delivery_snapshot(&owner_b).unwrap(), before_b);
    for pressed in [true, false] {
        f.manager.lock_input(
            &mut f.comp.state,
            &surface_b,
            ManagerInput::Key {
                keycode: KEY_A,
                pressed,
                time: 6000,
            },
        );
    }
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(keyboard.current_focus(), Some(surface_b));
    assert_eq!(keyboard.delivery_snapshot(&owner_a).unwrap(), positive_a);
    assert_eq!(f.client_a.keys.len(), heard_a + 2);
    assert_eq!(
        &f.client_b.keys[heard_b..],
        &[(KEY_A, true), (KEY_A, false)]
    );
    let locked_b = keyboard.delivery_snapshot(&owner_b).unwrap();
    assert_eq!(
        locked_b.resources[0].emitted_key_events,
        before_b.resources[0].emitted_key_events + 2
    );
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    press(&mut f.manager, &mut f.comp, KEY_A);
    release(&mut f.manager, &mut f.comp, KEY_A);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(keyboard.current_focus(), Some(surface_a));
    assert_eq!(
        &f.client_a.keys[heard_a + 2..],
        &[(KEY_A, true), (KEY_A, false)]
    );
    assert_eq!(
        keyboard.delivery_snapshot(&owner_a).unwrap().resources[0].emitted_key_events,
        positive_a.resources[0].emitted_key_events + 2
    );
    assert_eq!(keyboard.delivery_snapshot(&owner_b).unwrap(), locked_b);
}

#[test]
fn keyboard_delivery_observer_rejects_retired_and_reused_binding_identity() {
    let mut f = two_windows_with_delivery_observer(true);
    let keyboard = f.comp.test_seat().get_keyboard().unwrap();
    let owner = f.manager.surface_of(f.id_a).unwrap().client().unwrap();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    press(&mut f.manager, &mut f.comp, KEY_A);
    release(&mut f.manager, &mut f.comp, KEY_A);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(&f.client_a.keys[..], &[(KEY_A, true), (KEY_A, false)]);
    let original = keyboard.delivery_snapshot(&owner).unwrap();
    let protocol_id = original.resources[0].resource_id.protocol_id();
    let qh = f.queue_a.handle();
    // Occupy all earlier allocator holes so the actual client allocator reuses
    // this binding's numeric protocol ID, not merely a new numeric ID.
    let _reserved: Vec<_> = (0..protocol_id)
        .map(|_| {
            f.client_a
                .compositor
                .as_ref()
                .unwrap()
                .create_surface(&qh, ())
        })
        .collect();
    f.client_a.keyboard.take().unwrap().release();
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(
        keyboard.delivery_snapshot(&owner),
        Err("missing-live-keyboard-binding")
    );
    press(&mut f.manager, &mut f.comp, KEY_A);
    release(&mut f.manager, &mut f.comp, KEY_A);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(f.client_a.keys.len(), 2);
    // Sync callbacks have their own reusable IDs. Fill the allocator's actual
    // free cohort without another sync between allocations, so this test does
    // not assume which hole a callback consumed or when delete_id arrived.
    let mut other_bindings = Vec::new();
    for _ in 0..256 {
        let binding = f.client_a.seat.as_ref().unwrap().get_keyboard(&qh, ());
        if binding.id().protocol_id() == protocol_id {
            f.client_a.keyboard = Some(binding);
            break;
        }
        other_bindings.push(binding);
    }
    assert!(
        f.client_a.keyboard.is_some(),
        "actual allocator did not reuse retired keyboard ID"
    );
    for binding in other_bindings {
        binding.release();
    }
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    let recreated = keyboard.delivery_snapshot(&owner).unwrap();
    assert_eq!(
        recreated.resources[0].resource_id.protocol_id(),
        protocol_id
    );
    assert_ne!(
        recreated.resources[0].resource_id,
        original.resources[0].resource_id
    );
    assert!(recreated.connection_generation > original.connection_generation);
    assert!(recreated.resources[0].binding_generation > original.resources[0].binding_generation);
    assert_eq!(recreated.resources[0].emitted_key_events, 0);
    press(&mut f.manager, &mut f.comp, KEY_A);
    release(&mut f.manager, &mut f.comp, KEY_A);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(&f.client_a.keys[2..], &[(KEY_A, true), (KEY_A, false)]);
    assert_eq!(
        keyboard.delivery_snapshot(&owner).unwrap().resources[0].emitted_key_events,
        2
    );
}

#[test]
fn keyboard_delivery_observer_rejects_retired_connection_after_new_client_reuses_ids() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let keyboard = comp.test_seat().get_keyboard().unwrap();
    keyboard.enable_delivery_observer();
    let (conn, mut queue, mut client) = connect(&mut comp);
    map_toplevel(&mut comp, &conn, &mut queue, &mut client, "original");
    manager.reconcile(&mut comp.state);
    sync_client(&mut comp, &conn, &mut queue, &mut client);
    let original_surface = manager
        .surface_of(manager.model().focused().unwrap())
        .unwrap();
    let original_owner = original_surface.client().unwrap();
    press(&mut manager, &mut comp, KEY_A);
    release(&mut manager, &mut comp, KEY_A);
    sync_client(&mut comp, &conn, &mut queue, &mut client);
    assert_eq!(&client.keys[..], &[(KEY_A, true), (KEY_A, false)]);
    let original = keyboard.delivery_snapshot(&original_owner).unwrap();
    drop(client);
    drop(queue);
    drop(conn);
    comp.pump();
    assert!(keyboard.delivery_snapshot(&original_owner).is_err());
    manager.reconcile(&mut comp.state);
    let (conn, mut queue, mut client) = connect(&mut comp);
    map_toplevel(&mut comp, &conn, &mut queue, &mut client, "replacement");
    manager.reconcile(&mut comp.state);
    sync_client(&mut comp, &conn, &mut queue, &mut client);
    let replacement_surface = manager
        .surface_of(manager.model().focused().unwrap())
        .unwrap();
    let replacement_owner = replacement_surface.client().unwrap();
    let replacement = keyboard.delivery_snapshot(&replacement_owner).unwrap();
    assert_ne!(replacement.client_id, original.client_id);
    assert!(replacement.connection_generation > original.connection_generation);
    assert_eq!(
        replacement.resources[0].resource_id.protocol_id(),
        original.resources[0].resource_id.protocol_id()
    );
    assert!(replacement.resources[0].binding_generation > original.resources[0].binding_generation);
    press(&mut manager, &mut comp, KEY_A);
    release(&mut manager, &mut comp, KEY_A);
    sync_client(&mut comp, &conn, &mut queue, &mut client);
    assert_eq!(&client.keys[..], &[(KEY_A, true), (KEY_A, false)]);
    assert_eq!(
        keyboard
            .delivery_snapshot(&replacement_owner)
            .unwrap()
            .resources[0]
            .emitted_key_events,
        2
    );
    assert!(keyboard.delivery_snapshot(&original_owner).is_err());
}

#[test]
fn keyboard_delivery_observer_late_activation_never_reconstructs_a_zero_baseline() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    let keyboard = f.comp.test_seat().get_keyboard().unwrap();
    let owner = f.manager.surface_of(f.id_a).unwrap().client().unwrap();
    press(&mut f.manager, &mut f.comp, KEY_A);
    release(&mut f.manager, &mut f.comp, KEY_A);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(&f.client_a.keys[..], &[(KEY_A, true), (KEY_A, false)]);
    assert_eq!(keyboard.delivery_snapshot(&owner), Err("observer-disabled"));
    keyboard.enable_delivery_observer();
    assert_eq!(keyboard.delivery_observer_status(), Err("late-activation"));
    assert_eq!(keyboard.delivery_snapshot(&owner), Err("late-activation"));
    press(&mut f.manager, &mut f.comp, KEY_A);
    release(&mut f.manager, &mut f.comp, KEY_A);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(&f.client_a.keys[2..], &[(KEY_A, true), (KEY_A, false)]);
    assert_eq!(keyboard.delivery_snapshot(&owner), Err("late-activation"));
}

#[test]
fn keyboard_delivery_observer_tracks_each_live_binding_without_merging_counts() {
    let mut f = two_windows_with_delivery_observer(true);
    let keyboard = f.comp.test_seat().get_keyboard().unwrap();
    let owner = f.manager.surface_of(f.id_a).unwrap().client().unwrap();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    let original = keyboard.delivery_snapshot(&owner).unwrap();
    let extra = f
        .client_a
        .seat
        .as_ref()
        .unwrap()
        .get_keyboard(&f.queue_a.handle(), ());
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    let both = keyboard.delivery_snapshot(&owner).unwrap();
    assert_eq!(both.connection_generation, original.connection_generation);
    assert_eq!(both.resources.len(), 2);
    assert_eq!(both.resources[0], original.resources[0]);
    assert_ne!(both.resources[1].resource_id, both.resources[0].resource_id);
    assert!(both.resources[1].binding_generation > both.resources[0].binding_generation);
    press(&mut f.manager, &mut f.comp, KEY_A);
    release(&mut f.manager, &mut f.comp, KEY_A);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(
        &f.client_a.keys[..],
        &[(KEY_A, true), (KEY_A, true), (KEY_A, false), (KEY_A, false)]
    );
    let delivered = keyboard.delivery_snapshot(&owner).unwrap();
    for resource in &delivered.resources {
        assert_eq!(resource.emitted_key_events, 2);
    }
    extra.release();
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    let surviving = keyboard.delivery_snapshot(&owner).unwrap();
    assert_eq!(
        surviving.connection_generation,
        original.connection_generation
    );
    assert_eq!(&surviving.resources[..], &delivered.resources[..1]);
    press(&mut f.manager, &mut f.comp, KEY_A);
    release(&mut f.manager, &mut f.comp, KEY_A);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(&f.client_a.keys[4..], &[(KEY_A, true), (KEY_A, false)]);
    assert_eq!(
        keyboard.delivery_snapshot(&owner).unwrap().resources[0].emitted_key_events,
        4
    );
}

/// One pump round across three clients (single `pump` calls run one
/// round each, so three sequential calls drain one shared tick).
#[allow(clippy::too_many_arguments)]
fn drain3(
    comp: &mut TestCompositor,
    queue_a: &mut EventQueue<Client>,
    client_a: &mut Client,
    queue_b: &mut EventQueue<Client>,
    client_b: &mut Client,
    queue_c: &mut EventQueue<Client>,
    client_c: &mut Client,
) {
    pump(comp, queue_a, client_a, |_| true);
    pump(comp, queue_b, client_b, |_| true);
    pump(comp, queue_c, client_c, |_| true);
}

#[test]
fn super_page_keys_switch_and_shift_moves_focused() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_b.keys.clear();

    // Super+PageDown switches to a fresh workspace 1.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, PAGE_DOWN_KEYCODE);
    release(&mut f.manager, &mut f.comp, PAGE_DOWN_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.model().active_workspace(), 1);
    // The switch press is consumed: the client never observes PageDown
    // (wire carries the evdev code). Only the Super press arrives: the
    // releases land after the switch strands focus on the empty
    // workspace, so waiting for a release would stall the pump.
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        !c.keys.is_empty()
    });
    assert!(
        !f.client_b
            .keys
            .iter()
            .any(|(key, _)| *key == PAGE_DOWN_KEYCODE),
        "PageDown must be consumed, got: {:?}",
        f.client_b.keys
    );

    // Super+Shift+PageUp moves beta back to 0 and follows it.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, PAGE_UP_KEYCODE);
    release(&mut f.manager, &mut f.comp, PAGE_UP_KEYCODE);
    release(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.model().window(f.id_b).unwrap().workspace, 0);
    assert_eq!(f.manager.model().active_workspace(), 0);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
}

#[test]
fn a_workspace_key_with_nowhere_to_go_notes_the_edge() {
    let mut f = two_windows();
    let chord = |f: &mut Fixture, key| {
        press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
        press(&mut f.manager, &mut f.comp, key);
        release(&mut f.manager, &mut f.comp, key);
        release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    };
    // Super+PageUp on the first workspace goes nowhere: an edge before it.
    chord(&mut f, PAGE_UP_KEYCODE);
    assert_eq!(f.manager.model().active_workspace(), 0);
    assert_eq!(f.manager.take_edge_bump(), Some(-1));
    assert_eq!(f.manager.take_edge_bump(), None);
    // A key that switches notes nothing.
    chord(&mut f, PAGE_DOWN_KEYCODE);
    assert_eq!(f.manager.model().active_workspace(), 1);
    assert_eq!(f.manager.take_edge_bump(), None);
}

/// The shell owns the workspace keys in its own session and reports an
/// edge over the control socket: the manager hands it to the strip once,
/// by sign, and a zero direction notes nothing (#1726).
#[test]
fn a_shell_reported_edge_is_the_next_bump() {
    let mut f = two_windows();
    f.manager.set_edge_bump(5);
    assert_eq!(f.manager.take_edge_bump(), Some(1));
    assert_eq!(f.manager.take_edge_bump(), None);
    f.manager.set_edge_bump(-1);
    assert_eq!(f.manager.take_edge_bump(), Some(-1));
    f.manager.set_edge_bump(0);
    assert_eq!(f.manager.take_edge_bump(), None);
}

/// One schedule tick's dynamic-workspace compaction, as the runtime
/// runs it every frame after input and the control poll.
fn tick_compaction(manager: &mut WindowManager) {
    manager.reconcile_dynamic_workspaces(
        false,
        std::time::Duration::ZERO,
        1280,
        tuna_shell_control::motion::MotionPolicy::default(),
    );
}

/// Scroll mode keeping `kept` workspaces (`keep-named-workspaces`, #2006),
/// both windows on the first one.
fn keeping_workspaces(kept: u32) -> Fixture {
    let mut f = layout_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    tick_compaction(&mut f.manager);
    assert_eq!(f.manager.model().workspaces(), &[0, 1]);
    assert!(f.manager.set_kept_workspaces(kept));
    assert!(!f.manager.set_kept_workspaces(kept), "unchanged");
    tick_compaction(&mut f.manager);
    f
}

/// Kept workspaces exist while empty, with one empty workspace after them
/// and whichever is active; compacting again changes nothing.
#[test]
fn kept_workspaces_stay_while_empty_with_one_empty_tail() {
    let mut comp = TestCompositor::new();
    let mut empty = comp.window_manager();
    empty.set_scroll(&mut comp.state, true);
    empty.set_kept_workspaces(2);
    tick_compaction(&mut empty);
    assert_eq!(empty.model().workspaces(), &[0, 1, 2]);

    // Three kept: a name, a blank entry and a name.
    let mut f = keeping_workspaces(3);
    assert_eq!(f.manager.model().workspaces(), &[0, 1, 2, 3]);
    for active in [1, 2, 3, 0] {
        assert!(f.manager.switch_workspace(&mut f.comp.state, active));
        for _ in 0..2 {
            tick_compaction(&mut f.manager);
            assert_eq!(f.manager.model().active_workspace(), active);
            assert_eq!(f.manager.model().workspaces(), &[0, 1, 2, 3]);
        }
    }
    assert_eq!((workspace_of(&f, f.id_a), workspace_of(&f, f.id_b)), (0, 0));
}

/// Past the kept workspaces, windows still compact and get their own tail.
#[test]
fn windows_past_the_kept_workspaces_still_compact() {
    let mut f = keeping_workspaces(2);
    let beta = f.id_b;
    for to in [2, 3] {
        assert!(f.manager.move_to_workspace(&mut f.comp.state, beta, to));
        tick_compaction(&mut f.manager);
        assert_eq!(workspace_of(&f, beta), 2, "moved to {to}");
        assert_eq!(f.manager.model().workspaces(), &[0, 1, 2, 3]);
    }
    assert!(f.manager.move_to_workspace(&mut f.comp.state, beta, 1));
    tick_compaction(&mut f.manager);
    assert_eq!(workspace_of(&f, beta), 1, "a kept position does not move");
    assert_eq!(f.manager.model().workspaces(), &[0, 1, 2]);
}

/// Scroll mode with workspaces 0 to 3, alpha focused on the first, and
/// `app.mail` opening on 'Mail' (`open-on-workspace`, #2006): position 1,
/// although position 2 has the same name.
fn opening_on_mail() -> Fixture {
    let mut f = keeping_workspaces(3);
    let rules = [
        ("app.mail", " Mail"),
        ("app.lower", "mail"),
        ("app.far", "Far"),
        ("app.blank", " "),
    ];
    f.manager.set_open_on_workspace(
        rules.map(|(app, name)| (app.into(), name.into())).into(),
        ["", "Mail ", "Mail", "", "", "Far"]
            .map(String::from)
            .to_vec(),
    );
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    f
}

/// Open a window of alpha's client; it is mapped before any app id when
/// `app` is `None`.
fn open_app(f: &mut Fixture, app: Option<&str>, dialog: bool) -> ExtraWindow {
    let before: Vec<u64> = f.manager.model().windows().map(|w| w.id).collect();
    let qh = f.queue_a.handle();
    let surface = f
        .client_a
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let base = f.client_a.xdg_base.as_ref().unwrap();
    let xdg = base.get_xdg_surface(&surface, &qh, ());
    let top = xdg.get_toplevel(&qh, ());
    if let Some(app) = app {
        top.set_app_id(app.into());
    }
    if dialog {
        top.set_parent(f.client_a.toplevel.as_ref());
    }
    surface.commit();
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    f.manager.reconcile(&mut f.comp.state);
    let id = f
        .manager
        .model()
        .windows()
        .map(|w| w.id)
        .find(|id| !before.contains(id))
        .unwrap();
    ExtraWindow {
        id,
        surface,
        xdg,
        top,
    }
}

/// `window`'s client names its app now.
fn name_app(f: &mut Fixture, window: &ExtraWindow, app: &str) {
    window.top.set_app_id(app.into());
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    f.manager.reconcile(&mut f.comp.state);
}

/// Alpha and beta's rectangles and what has focus on which workspace.
fn active_strip(f: &Fixture) -> impl PartialEq + std::fmt::Debug {
    (
        f.manager.geometry(f.id_a),
        f.manager.geometry(f.id_b),
        f.manager.model().focused(),
        f.manager.model().active_workspace(),
    )
}

/// An app in `open-on-workspace` opens on its named workspace as a column
/// of its own there, whatever `open-window-position` says, and neither the
/// active workspace nor its focus, columns or view change.
#[test]
fn open_on_workspace_opens_on_the_named_workspace_without_focus() {
    for position in [
        OpenWindowPosition::Right,
        OpenWindowPosition::Left,
        OpenWindowPosition::Start,
        OpenWindowPosition::End,
        OpenWindowPosition::Below,
        OpenWindowPosition::Above,
    ] {
        let mut f = opening_on_mail();
        f.manager.set_open_window_position(position);
        let before = active_strip(&f);
        let first = open_app(&mut f, Some("app.mail"), false);
        let second = open_app(&mut f, Some("app.mail"), false);
        tick_compaction(&mut f.manager);
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(workspace_of(&f, first.id), 1, "{position:?}");
        assert_eq!(workspace_of(&f, second.id), 1, "{position:?}");
        assert_eq!(active_strip(&f), before, "{position:?}");

        // There, two full-height columns in the order they opened.
        assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
        let (one, two) = (
            f.manager.geometry(first.id).unwrap(),
            f.manager.geometry(second.id).unwrap(),
        );
        assert!(one.loc.x < two.loc.x, "{position:?}: {one:?} {two:?}");
        assert_eq!(one.loc.y, two.loc.y, "{position:?}");
        assert_eq!(one.size.h, two.size.h, "{position:?}");
        assert_eq!(f.manager.model().focused(), Some(second.id));

        // Already there, a window opens as any other.
        let third = open_app(&mut f, Some("app.mail"), false);
        assert_eq!(workspace_of(&f, third.id), 1);
        assert_eq!(f.manager.model().focused(), Some(third.id));
    }
}

/// The app asks to activate the toplevel created last, with a token made
/// at `minted`.
fn activate_last(f: &mut Fixture, minted: std::time::Instant) {
    use smithay::wayland::xdg_activation::{
        XdgActivationHandler, XdgActivationToken, XdgActivationTokenData,
    };
    let surface = f.comp.state.toplevels().pop().unwrap().wl_surface().clone();
    f.comp.state.request_activation(
        XdgActivationToken::from("token".to_owned()),
        XdgActivationTokenData {
            timestamp: minted,
            ..Default::default()
        },
        surface,
    );
    f.manager.reconcile(&mut f.comp.state);
}

/// The activations of an app's launch, with the launcher's token or one the
/// app makes as it opens the window, do not take focus from the active
/// workspace either; the window demands attention instead.
#[test]
fn open_on_workspace_ignores_the_launch_activation() {
    for late in [false, true] {
        let mut f = opening_on_mail();
        let before = active_strip(&f);
        let launch = std::time::Instant::now();
        let window = open_app(&mut f, (!late).then_some("app.mail"), false);
        if late {
            name_app(&mut f, &window, "app.mail");
        }
        assert!(!f.manager.demands_attention(window.id));
        for minted in [launch, std::time::Instant::now()] {
            activate_last(&mut f, minted);
            assert_eq!(active_strip(&f), before, "late app id {late}");
            assert_eq!(workspace_of(&f, window.id), 1);
            assert!(f.manager.demands_attention(window.id));
        }
        // Going there focuses it, which answers the demand.
        assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
        assert_eq!(f.manager.model().focused(), Some(window.id));
        assert!(!f.manager.demands_attention(window.id));
    }
}

/// A later activation is the user's (a notification they clicked) and is
/// never lost, whether or not the app sent one at launch.
#[test]
fn open_on_workspace_follows_a_later_activation() {
    for at_launch in [false, true] {
        let mut f = opening_on_mail();
        let launch = std::time::Instant::now();
        let window = open_app(&mut f, Some("app.mail"), false);
        if at_launch {
            activate_last(&mut f, launch);
        }
        assert_eq!(f.manager.model().active_workspace(), 0);
        let later = std::time::Instant::now() + std::time::Duration::from_secs(2);
        // Again after the user went back.
        for _ in 0..2 {
            activate_last(&mut f, later);
            f.manager.reconcile(&mut f.comp.state);
            assert_eq!(f.manager.model().active_workspace(), 1, "{at_launch}");
            assert_eq!(f.manager.model().focused(), Some(window.id), "{at_launch}");
            assert!(!f.manager.demands_attention(window.id), "{at_launch}");
            assert!(f.manager.switch_workspace(&mut f.comp.state, 0));
        }
    }
}

/// Once the user has switched to the workspace the window is on screen, and
/// even its launch activation focuses it.
#[test]
fn open_on_workspace_activates_a_window_on_screen() {
    let mut f = opening_on_mail();
    let launch = std::time::Instant::now();
    let first = open_app(&mut f, Some("app.mail"), false);
    let last = open_app(&mut f, Some("app.mail"), false);
    assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
    assert!(f.manager.focus(&mut f.comp.state, Some(first.id)));
    activate_last(&mut f, launch);
    assert_eq!(f.manager.model().focused(), Some(last.id));
    assert!(!f.manager.demands_attention(last.id));
}

/// Everything the map does not cover opens focused on the active
/// workspace, and no workspace is created.
#[test]
fn open_on_workspace_needs_scroll_mode_and_an_existing_named_workspace() {
    // Another case, a name past the last workspace, a blank name, an app
    // that is not listed.
    for app in ["app.lower", "app.far", "app.blank", "app.Mail"] {
        let mut f = opening_on_mail();
        let window = open_app(&mut f, Some(app), false);
        tick_compaction(&mut f.manager);
        assert_eq!(workspace_of(&f, window.id), 0, "{app}");
        assert_eq!(f.manager.model().focused(), Some(window.id), "{app}");
        assert_eq!(f.manager.model().workspaces(), &[0, 1, 2, 3], "{app}");
    }

    // The windowed layout; entering scroll mode later moves nothing.
    let mut f = opening_on_mail();
    assert!(f.manager.set_scroll(&mut f.comp.state, false));
    let window = open_app(&mut f, Some("app.mail"), false);
    assert_eq!(workspace_of(&f, window.id), 0);
    assert_eq!(f.manager.model().focused(), Some(window.id));
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(workspace_of(&f, window.id), 0);
}

#[test]
fn open_on_workspace_leaves_a_dialog_with_its_parent() {
    let mut f = opening_on_mail();
    let dialog = open_app(&mut f, Some("app.mail"), true);
    assert_eq!(workspace_of(&f, dialog.id), 0);
    assert_eq!(f.manager.model().focused(), Some(dialog.id));
    let late = open_app(&mut f, None, true);
    name_app(&mut f, &late, "app.mail");
    assert_eq!(workspace_of(&f, late.id), 0);
}

/// An app id that arrives after mapping places the window once, giving
/// focus back; a later app id, setting or user move is final.
#[test]
fn open_on_workspace_places_a_late_app_id_once() {
    for position in [OpenWindowPosition::Right, OpenWindowPosition::Below] {
        let mut f = opening_on_mail();
        f.manager.set_open_window_position(position);
        let before = active_strip(&f);
        let window = open_app(&mut f, None, false);
        assert_eq!(f.manager.model().focused(), Some(window.id));
        name_app(&mut f, &window, "app.mail");
        assert_eq!(workspace_of(&f, window.id), 1, "{position:?}");
        assert_eq!(active_strip(&f), before, "{position:?}");

        assert!(f.manager.move_to_workspace(&mut f.comp.state, window.id, 0));
        for app in ["app.other", "app.mail", "", "app.mail"] {
            name_app(&mut f, &window, app);
            assert_eq!(workspace_of(&f, window.id), 0, "{app:?}");
        }
    }

    // Moved by the user before the app id came.
    let mut f = opening_on_mail();
    let window = open_app(&mut f, None, false);
    assert!(f.manager.move_to_workspace(&mut f.comp.state, window.id, 2));
    name_app(&mut f, &window, "app.mail");
    assert_eq!(workspace_of(&f, window.id), 2);
}

/// A window placed by a late app id is the last column of its named
/// workspace, after one opened there since it mapped, with the width of a
/// new column, whichever place or column it had on the active workspace.
#[test]
fn open_on_workspace_makes_a_late_window_the_last_column() {
    for position in [
        OpenWindowPosition::Right,
        OpenWindowPosition::Left,
        OpenWindowPosition::Start,
        OpenWindowPosition::End,
        OpenWindowPosition::Below,
        OpenWindowPosition::Above,
    ] {
        let mut f = opening_on_mail();
        f.manager.set_open_window_position(position);
        // Alpha's and beta's columns keep their wider default.
        f.manager.set_strip_default_width(0.25);
        let before = active_strip(&f);
        let first = open_app(&mut f, Some("app.mail"), false);
        let late = open_app(&mut f, None, false);
        let second = open_app(&mut f, Some("app.mail"), false);
        name_app(&mut f, &late, "app.mail");
        assert_eq!(active_strip(&f), before, "{position:?}");

        assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
        let columns = [&first, &second, &late].map(|window| f.manager.geometry(window.id).unwrap());
        assert!(
            columns.windows(2).all(|pair| {
                pair[0].loc.x < pair[1].loc.x
                    && pair[0].loc.y == pair[1].loc.y
                    && pair[0].size == pair[1].size
            }),
            "{position:?}: {columns:?}"
        );
    }
}

/// Only scroll mode with dynamic workspaces keeps any, and turning it off
/// compacts again without losing a window.
#[test]
fn workspaces_are_kept_in_scroll_mode_with_dynamic_workspaces_only() {
    let mut f = keeping_workspaces(3);
    let beta = f.id_b;
    assert!(f.manager.move_to_workspace(&mut f.comp.state, beta, 2));
    tick_compaction(&mut f.manager);
    assert_eq!(workspace_of(&f, beta), 2);
    assert_eq!(f.manager.model().workspaces(), &[0, 1, 2, 3]);

    // The key off, or no names left.
    assert!(f.manager.set_kept_workspaces(0));
    tick_compaction(&mut f.manager);
    assert_eq!((workspace_of(&f, f.id_a), workspace_of(&f, beta)), (0, 1));
    assert_eq!(f.manager.model().workspaces(), &[0, 1, 2]);

    // The windowed layout, and back.
    assert!(f.manager.set_kept_workspaces(4));
    tick_compaction(&mut f.manager);
    assert_eq!(f.manager.model().workspaces(), &[0, 1, 2, 3, 4]);
    assert!(f.manager.set_scroll(&mut f.comp.state, false));
    tick_compaction(&mut f.manager);
    assert_eq!(f.manager.model().workspaces(), &[0, 1, 2]);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    tick_compaction(&mut f.manager);
    assert_eq!(f.manager.model().workspaces(), &[0, 1, 2, 3, 4]);

    // A fixed count.
    let mut policy = tuna_shell_control::WorkspacePolicy {
        dynamic: false,
        fixed_count: 2,
        ..Default::default()
    };
    f.manager.apply_workspace_policy(&mut f.comp.state, policy);
    tick_compaction(&mut f.manager);
    assert_eq!(f.manager.model().workspaces(), &[0, 1]);
    policy.dynamic = true;
    f.manager.apply_workspace_policy(&mut f.comp.state, policy);
    tick_compaction(&mut f.manager);
    assert_eq!(f.manager.model().workspaces(), &[0, 1, 2, 3, 4]);
    assert_eq!((workspace_of(&f, f.id_a), workspace_of(&f, beta)), (0, 1));
}

#[test]
fn super_page_down_sticks_after_the_tick_compaction_on_empty_workspaces() {
    // J-WS-NEXT headless mirror: with both workspaces empty (the CI
    // journey's topology), Super+PageDown must survive the tick's
    // dynamic compaction instead of being renumbered back onto the
    // workspace the user just left.
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    // The journey baseline: the first tick compacts the fresh model
    // to the two-slot minimum, active 0.
    tick_compaction(&mut manager);
    assert_eq!(manager.model().workspaces(), &[0, 1]);
    assert_eq!(manager.model().active_workspace(), 0);
    // The journey chord.
    press(&mut manager, &mut comp, SUPER_LEFT_KEYCODE);
    press(&mut manager, &mut comp, PAGE_DOWN_KEYCODE);
    release(&mut manager, &mut comp, PAGE_DOWN_KEYCODE);
    release(&mut manager, &mut comp, SUPER_LEFT_KEYCODE);
    assert_eq!(manager.model().active_workspace(), 1);
    // The following ticks compact around the departed workspace's
    // grace lease instead of renumbering active back to 0.
    tick_compaction(&mut manager);
    assert_eq!(manager.model().active_workspace(), 1);
    assert_eq!(manager.model().workspaces(), &[0, 1]);
    tick_compaction(&mut manager);
    assert_eq!(manager.model().active_workspace(), 1);
    assert_eq!(manager.model().workspaces(), &[0, 1]);
}

#[test]
fn reselecting_the_active_workspace_adds_no_phantom_slot() {
    // The departed-workspace grace lease fires on real switches only:
    // reselection must grant nothing, or the lease on the active
    // workspace itself would pad a phantom trailing slot on the next
    // tick ([0, 1] active 1 would grow to [0, 1, 2]).
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    tick_compaction(&mut manager);
    press(&mut manager, &mut comp, SUPER_LEFT_KEYCODE);
    press(&mut manager, &mut comp, PAGE_DOWN_KEYCODE);
    release(&mut manager, &mut comp, PAGE_DOWN_KEYCODE);
    release(&mut manager, &mut comp, SUPER_LEFT_KEYCODE);
    tick_compaction(&mut manager);
    assert_eq!(manager.model().active_workspace(), 1);
    assert!(manager.switch_workspace(&mut comp.state, 1));
    tick_compaction(&mut manager);
    tick_compaction(&mut manager);
    assert_eq!(manager.model().active_workspace(), 1);
    assert_eq!(manager.model().workspaces(), &[0, 1]);
}

#[test]
fn shell_focus_workspace_keeps_the_departed_slot_through_compaction() {
    // ControlHub changes the model before the runtime can notify the
    // WindowManager. Preserve that departure through the same lease path
    // used by keyboard switches.
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    tick_compaction(&mut manager);
    assert!(manager.model_mut().set_active_workspace(1));
    manager.keep_departed_workspace_alive(0);
    tick_compaction(&mut manager);
    assert_eq!(manager.model().active_workspace(), 1);
    assert_eq!(manager.model().workspaces(), &[0, 1]);
}

#[test]
fn rapid_workspace_switches_keep_the_complete_empty_path_for_retargeting() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    tick_compaction(&mut manager);

    assert!(manager.switch_relative(&mut comp.state, 1));
    assert!(manager.switch_relative(&mut comp.state, 1));
    tick_compaction(&mut manager);

    assert_eq!(manager.model().active_workspace(), 2);
    assert_eq!(manager.model().workspaces(), &[0, 1, 2]);
}

/// A shell-side peer over a real socketpair: reads what the session
/// emits without blocking (no sleeps; the server side already wrote).
struct WireClient {
    stream: UnixStream,
    buf: Vec<u8>,
}

impl WireClient {
    fn drain(&mut self) -> Vec<tuna_shell_control::Message> {
        use std::io::Read;
        let mut out = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => panic!("wire read: {e}"),
            }
        }
        while self.buf.len() >= 4 {
            let len = u32::from_le_bytes(self.buf[..4].try_into().unwrap()) as usize;
            if self.buf.len() < 4 + len {
                break;
            }
            let frame = self.buf[..4 + len].to_vec();
            self.buf.drain(..4 + len);
            out.push(tuna_shell_control::decode_frame(&frame).unwrap());
        }
        out
    }
}

#[test]
fn workspace_switch_reaches_the_shell_and_never_snaps_back_on_the_wire() {
    // Journey-adjacent end to end for J-WS-NEXT: the real Super+PageDown
    // chord, the runtime's real tick order (input, control emit,
    // compaction, control emit), and the decoded wire the shell
    // mirrors. Every frame after the switch must carry active 1; a
    // single active-0 frame is the snap-back the journey catches.
    use tuna_compositor::control::{ControlConn, Session};
    use tuna_shell_control::{encode_frame, Message, CURRENT_VERSION};
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    tick_compaction(&mut manager);

    let (server, client) = UnixStream::pair().unwrap();
    client.set_nonblocking(true).unwrap();
    let mut peer = WireClient {
        stream: client,
        buf: Vec::new(),
    };
    let conn = ControlConn::new(server).unwrap();
    {
        use std::io::Write;
        let mut hello = peer.stream.try_clone().unwrap();
        hello
            .write_all(&encode_frame(&Message::Hello {
                version: CURRENT_VERSION,
            }))
            .unwrap();
    }
    let mut session = Session::handshake(conn, manager.model()).unwrap();
    let mut frames = peer.drain();
    assert!(matches!(frames.pop(), Some(Message::Snapshot { .. })));
    assert!(matches!(frames.pop(), Some(Message::Features { .. })));
    assert!(matches!(frames.pop(), Some(Message::Hello { .. })));
    assert!(frames.is_empty());

    press(&mut manager, &mut comp, SUPER_LEFT_KEYCODE);
    press(&mut manager, &mut comp, PAGE_DOWN_KEYCODE);
    release(&mut manager, &mut comp, PAGE_DOWN_KEYCODE);
    release(&mut manager, &mut comp, SUPER_LEFT_KEYCODE);

    // Three ticks in runtime order; collect every emitted frame.
    let mut wire = Vec::new();
    for _ in 0..3 {
        session.emit_deltas(manager.model()).unwrap();
        wire.extend(peer.drain());
        tick_compaction(&mut manager);
    }
    session.emit_deltas(manager.model()).unwrap();
    wire.extend(peer.drain());

    // The shell learns the switch (liveness) and never unlearns it.
    let mut saw_active_one = false;
    for msg in &wire {
        match msg {
            Message::Snapshot { workspaces, .. } => {
                let active = workspaces.iter().find(|w| w.active).map(|w| w.id);
                assert_eq!(active, Some(1), "snapshot must carry active 1: {msg:?}");
                saw_active_one = true;
            }
            Message::Changes { ops, .. } => {
                for op in ops {
                    if let tuna_shell_control::StateOp::WorkspaceChanged(info) = op {
                        if info.active {
                            assert_eq!(info.id, 1, "delta must carry active 1: {msg:?}");
                            saw_active_one = true;
                        }
                    }
                }
            }
            other => panic!("unexpected wire message: {other:?}"),
        }
    }
    assert!(saw_active_one, "no frame carried the switch: {wire:?}");
    assert_eq!(manager.model().active_workspace(), 1);
}

#[test]
fn super_tab_switches_applications_like_alt_tab() {
    // GNOME binds switch-applications to Super+Tab as well as Alt+Tab;
    // Super's release commits, and no overview toggles.
    let mut f = two_windows();
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, TAB_KEYCODE);
    release(&mut f.manager, &mut f.comp, TAB_KEYCODE);
    assert_eq!(
        f.manager.take_switcher_queue(),
        vec![SwitcherAction::Step { forward: true }]
    );
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(
        f.manager.take_switcher_queue(),
        vec![SwitcherAction::Commit]
    );
}

#[test]
fn rebound_switcher_keys_replace_the_builtin_chords() {
    // GNOME's switch-applications rebound to Ctrl+J: the chord steps,
    // Shift steps back, Control's release commits, and Alt+Tab is
    // ordinary input again. Super+Above_Tab stays a group step.
    use tuna_shell_control::{SwitcherKey, SwitcherKeyKind, KEYSYM_ABOVE_TAB, MOD_CTRL, MOD_LOGO};
    const J_KEYCODE: u32 = 36;
    let mut f = two_windows();
    f.manager.set_switcher_keys(vec![
        SwitcherKey {
            keysym: 0x6a,
            mods: MOD_CTRL,
            kind: SwitcherKeyKind::Applications,
        },
        SwitcherKey {
            keysym: KEYSYM_ABOVE_TAB,
            mods: MOD_LOGO,
            kind: SwitcherKeyKind::Group,
        },
    ]);
    press(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, TAB_KEYCODE);
    release(&mut f.manager, &mut f.comp, TAB_KEYCODE);
    release(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    assert!(f.manager.take_switcher_queue().is_empty());

    press(&mut f.manager, &mut f.comp, CTRL_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, J_KEYCODE);
    release(&mut f.manager, &mut f.comp, J_KEYCODE);
    press(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, J_KEYCODE);
    release(&mut f.manager, &mut f.comp, J_KEYCODE);
    release(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    assert_eq!(
        f.manager.take_switcher_queue(),
        vec![
            SwitcherAction::Step { forward: true },
            SwitcherAction::Step { forward: false }
        ]
    );
    release(&mut f.manager, &mut f.comp, CTRL_LEFT_KEYCODE);
    assert_eq!(
        f.manager.take_switcher_queue(),
        vec![SwitcherAction::Commit]
    );

    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, GRAVE_KEYCODE);
    release(&mut f.manager, &mut f.comp, GRAVE_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(
        f.manager.take_switcher_queue(),
        vec![
            SwitcherAction::StepWindow { forward: true },
            SwitcherAction::Commit
        ]
    );
}

#[test]
fn cycle_chord_inside_an_open_switcher_cancels_only_on_escape() {
    // GNOME's defaults: switch-applications Alt+Tab, cycle-windows
    // Alt+Escape. The open popup holds the keyboard, so Alt+Escape
    // cancels it (switcherPopup.js:211-219) instead of starting a
    // cycle, and Alt+F6 does nothing; with no popup open the same
    // chord cycles.
    use tuna_shell_control::{SwitcherKey, SwitcherKeyKind, MOD_ALT};
    const F6_KEYCODE: u32 = 64;
    let mut f = two_windows();
    f.manager.set_switcher_keys(vec![
        SwitcherKey {
            keysym: 0xff09,
            mods: MOD_ALT,
            kind: SwitcherKeyKind::Applications,
        },
        SwitcherKey {
            keysym: 0xff1b,
            mods: MOD_ALT,
            kind: SwitcherKeyKind::CycleWindows,
        },
        SwitcherKey {
            keysym: 0xffc3,
            mods: MOD_ALT,
            kind: SwitcherKeyKind::CycleGroup,
        },
    ]);
    press(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, TAB_KEYCODE);
    release(&mut f.manager, &mut f.comp, TAB_KEYCODE);
    press(&mut f.manager, &mut f.comp, F6_KEYCODE);
    release(&mut f.manager, &mut f.comp, F6_KEYCODE);
    assert_eq!(
        f.manager.take_switcher_queue(),
        vec![SwitcherAction::Step { forward: true }]
    );
    press(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    release(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    release(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    assert_eq!(
        f.manager.take_switcher_queue(),
        vec![SwitcherAction::Cancel]
    );

    press(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    release(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    release(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    assert_eq!(
        f.manager.take_switcher_queue(),
        vec![SwitcherAction::Cycle {
            forward: true,
            group: false
        }]
    );
}

#[test]
fn alt_tab_steps_commits_and_cancels_without_leaking_keys() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_b.keys.clear();

    // Tab without Alt is ordinary input: forwarded, nothing queued.
    press(&mut f.manager, &mut f.comp, TAB_KEYCODE);
    assert!(f.manager.take_switcher_queue().is_empty());
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        !c.keys.is_empty()
    });
    assert_eq!(f.client_b.keys.len(), 1);
    release(&mut f.manager, &mut f.comp, TAB_KEYCODE);

    // Alt+Tab queues a forward step and consumes the Tab press.
    // Drain the in-flight plain-Tab release first so the consumed-key
    // assertion below only sees chord traffic.
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_b.keys.clear();
    press(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, TAB_KEYCODE);
    assert_eq!(
        f.manager.take_switcher_queue(),
        vec![SwitcherAction::Step { forward: true }]
    );
    // Shift+Tab steps back.
    press(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, TAB_KEYCODE);
    release(&mut f.manager, &mut f.comp, TAB_KEYCODE);
    release(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    assert_eq!(
        f.manager.take_switcher_queue(),
        vec![SwitcherAction::Step { forward: false }]
    );
    // No Tab event reached the client; the Alt press did.
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert!(
        !f.client_b.keys.iter().any(|(key, _)| *key == TAB_KEYCODE),
        "Tab must be consumed, got: {:?}",
        f.client_b.keys
    );

    // Alt release commits the open session but still forwards, so app
    // modifiers never stick.
    let before = f.client_b.keys.len();
    release(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    assert_eq!(
        f.manager.take_switcher_queue(),
        vec![SwitcherAction::Commit]
    );
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(f.client_b.keys.len(), before + 1);

    // Escape with no open session is ordinary input: forwarded, no
    // Cancel queued.
    press(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    assert!(f.manager.take_switcher_queue().is_empty());
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(f.client_b.keys.len(), before + 2);
    release(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);

    // Escape with an open session cancels and is consumed.
    press(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, TAB_KEYCODE);
    assert_eq!(
        f.manager.take_switcher_queue(),
        vec![SwitcherAction::Step { forward: true }]
    );
    // Drain first: the Alt press above is still in flight, and only a
    // synced count proves the cancel press adds nothing.
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    let before_cancel = f.client_b.keys.len();
    press(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    assert_eq!(
        f.manager.take_switcher_queue(),
        vec![SwitcherAction::Cancel]
    );
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(f.client_b.keys.len(), before_cancel);
    release(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    release(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    // Alt release after a cancel commits nothing.
    assert!(f.manager.take_switcher_queue().is_empty());
}

/// Two windows on a 1280x800 output for layout tests.
fn layout_windows() -> Fixture {
    let mut f = two_windows();
    f.comp.state.set_output_size(1280, 800);
    f
}

#[test]
fn maximize_fills_work_area_and_restores() {
    let mut f = layout_windows();
    let before = f.manager.geometry(f.id_a).unwrap();
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, true));
    assert_eq!(
        f.manager.window_layout(f.id_a),
        Some(WindowLayout::Maximized)
    );
    let maxed = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((maxed.loc.x, maxed.loc.y), (0, 32));
    assert_eq!((maxed.size.w, maxed.size.h), (1280, 768));
    // The client is told the work-area size with the Maximized state.
    pump(&mut f.comp, &mut f.queue_a, &mut f.client_a, |c| {
        c.configure_sizes.last() == Some(&(1280, 768))
    });
    assert!(
        f.client_a
            .configure_states
            .last()
            .is_some_and(|states| has_state(states, 1)),
        "expected Maximized advertised, got: {:?}",
        f.client_a.configure_states.last()
    );
    // Restore returns the stashed floating geometry.
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, false));
    assert_eq!(
        f.manager.window_layout(f.id_a),
        Some(WindowLayout::Floating)
    );
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), before);
    assert!(!f.manager.set_maximized(&mut f.comp.state, 999, true));
}

/// The opt-in shell blur's window proximity (`WindowNearPanel`): a
/// maximized window reaches the top bar; restored, it does only as far as
/// its frame does; minimized windows never do.
#[test]
fn a_maximized_window_reaches_the_panel_until_restored_or_minimized() {
    let mut f = layout_windows();
    let panel = smithay::utils::Rectangle::new((0, 0).into(), (1280, 32).into());
    assert!(f.manager.minimize(&mut f.comp.state, f.id_b));
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, true));
    assert!(f.manager.window_near_panel(panel));
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, false));
    let restored = f.manager.geometry(f.id_a).unwrap();
    assert_eq!(
        f.manager.window_near_panel(panel),
        restored.loc.y < 32 + tuna_shell_control::PANEL_PROXIMITY_MARGIN
    );
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, true));
    assert!(f.manager.minimize(&mut f.comp.state, f.id_a));
    assert!(!f.manager.window_near_panel(panel));
}

/// Dash to Dock's intellihide (`DockOverlap`): a maximized focused
/// window reaches a bottom dock as any window, its app's and a maximized
/// one; a fullscreen one covers the output; minimized windows never count.
#[test]
fn a_maximized_or_fullscreen_window_reaches_the_dock_until_minimized() {
    let mut f = layout_windows();
    let output = smithay::utils::Rectangle::new((0, 0).into(), (1280, 800).into());
    let dock = smithay::utils::Rectangle::new((400, 720).into(), (480, 80).into());
    assert!(f.manager.minimize(&mut f.comp.state, f.id_b));
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let over = f.manager.dock_overlap(dock, output);
    assert!(over.any && over.focused_app && over.maximized && !over.fullscreen);
    // A dock off the work area (a 1 px strip past the output) is clear.
    let away = smithay::utils::Rectangle::new((0, 800).into(), (1280, 1).into());
    assert_eq!(
        f.manager.dock_overlap(away, output),
        tuna_compositor::control::DockOverlap::default()
    );
    assert!(f.manager.set_fullscreen(&mut f.comp.state, f.id_a, true));
    assert!(f.manager.dock_overlap(dock, output).fullscreen);
    assert!(f.manager.minimize(&mut f.comp.state, f.id_a));
    assert_eq!(
        f.manager.dock_overlap(dock, output),
        tuna_compositor::control::DockOverlap::default()
    );
}

#[test]
fn tile_halves_toggle_and_fullscreen_cover() {
    let mut f = layout_windows();
    assert!(f
        .manager
        .set_tiled(&mut f.comp.state, f.id_a, TileSide::Left));
    assert_eq!(
        f.manager.window_layout(f.id_a),
        Some(WindowLayout::Tiled(TileSide::Left))
    );
    let left = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((left.loc.x, left.loc.y), (0, 32));
    assert_eq!((left.size.w, left.size.h), (640, 768));
    assert!(f
        .manager
        .set_tiled(&mut f.comp.state, f.id_a, TileSide::Right));
    let right = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((right.loc.x, right.loc.y), (640, 32));
    assert_eq!((right.size.w, right.size.h), (640, 768));
    // Moving between managed layouts keeps the original restore.
    assert!(f.manager.restore_window(f.id_a));
    assert_eq!(f.manager.geometry(f.id_a).unwrap().loc.x, 0);

    assert!(f.manager.set_fullscreen(&mut f.comp.state, f.id_b, true));
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Fullscreen)
    );
    let full = f.manager.geometry(f.id_b).unwrap();
    assert_eq!((full.loc.x, full.loc.y), (0, 0));
    assert_eq!((full.size.w, full.size.h), (1280, 800));
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.configure_states
            .last()
            .is_some_and(|states| has_state(states, 2))
    });
    assert!(f.manager.set_fullscreen(&mut f.comp.state, f.id_b, false));
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Floating)
    );
}

/// The edge states a client's last configure carried, as xdg-shell
/// enum values (5-8 tiled left/right/top/bottom, 10-13 constrained
/// left/right/top/bottom).
fn edge_states(states: &[u8]) -> Vec<u32> {
    (5..=13)
        .filter(|state| *state != 9 && has_state(states, *state))
        .collect()
}

#[test]
fn edge_states_follow_mutters_edge_constraints() {
    // Mutter 51 (window.c update_edge_constraints, meta-wayland-xdg-
    // shell.c fill_states): maximized constrains every edge, a half
    // tile its top, bottom and outer edge; constrained edges are also
    // tiled. xdg_wm_base 7 carries the constrained states.
    let mut f = layout_windows();
    let (conn_c, mut queue_c, mut client_c) = connect_client(
        &mut f.comp,
        TestCompositor::add_client,
        Client {
            xdg_max_version: Some(6),
            ..Client::default()
        },
    );
    map_toplevel(&mut f.comp, &conn_c, &mut queue_c, &mut client_c, "six");
    f.manager.reconcile(&mut f.comp.state);
    sync_client(&mut f.comp, &conn_c, &mut queue_c, &mut client_c);
    let id_c = f
        .manager
        .model()
        .windows()
        .find(|w| w.title == "six")
        .unwrap()
        .id;
    use wayland_client::Proxy as _;
    assert_eq!(f.client_a.xdg_base.as_ref().unwrap().version(), 7);
    assert_eq!(client_c.xdg_base.as_ref().unwrap().version(), 6);

    let mut last = |f: &mut Fixture, a: bool, size: (i32, i32)| -> Vec<u32> {
        if a {
            pump(&mut f.comp, &mut f.queue_a, &mut f.client_a, |c| {
                c.configure_sizes.last() == Some(&size)
            });
            edge_states(f.client_a.configure_states.last().unwrap())
        } else {
            pump(&mut f.comp, &mut queue_c, &mut client_c, |c| {
                c.configure_sizes.last() == Some(&size)
            });
            edge_states(client_c.configure_states.last().unwrap())
        }
    };

    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, true));
    assert_eq!(
        last(&mut f, true, (1280, 768)),
        vec![5, 6, 7, 8, 10, 11, 12, 13]
    );
    assert!(f
        .manager
        .set_tiled(&mut f.comp.state, f.id_a, TileSide::Left));
    // The inner (right) edge stays free: Tuna Desktop pairs no tiles.
    assert_eq!(last(&mut f, true, (640, 768)), vec![5, 7, 8, 10, 12, 13]);
    assert!(f
        .manager
        .set_tiled(&mut f.comp.state, f.id_a, TileSide::Right));
    f.client_a.configure_sizes.clear();
    assert_eq!(last(&mut f, true, (640, 768)), vec![6, 7, 8, 11, 12, 13]);
    assert!(f.manager.restore_window(f.id_a));
    let floating = f.manager.geometry(f.id_a).unwrap().size;
    assert_eq!(
        last(&mut f, true, (floating.w, floating.h)),
        Vec::<u32>::new(),
        "a floating window is neither tiled nor constrained"
    );

    // A version 6 bind gets the same tiled states and no constrained
    // state, which its protocol cannot name.
    assert!(f.manager.set_maximized(&mut f.comp.state, id_c, true));
    assert_eq!(last(&mut f, false, (1280, 768)), vec![5, 6, 7, 8]);
    assert!(f.manager.set_tiled(&mut f.comp.state, id_c, TileSide::Left));
    assert_eq!(last(&mut f, false, (640, 768)), vec![5, 7, 8]);
}

#[test]
fn manual_move_from_managed_layout_restores_first() {
    let mut f = layout_windows();
    assert!(f
        .manager
        .set_tiled(&mut f.comp.state, f.id_a, TileSide::Left));
    // Drag-off shape: back to the stashed floating geometry plus delta.
    assert!(f.manager.move_window(f.id_a, 10, 20));
    assert_eq!(
        f.manager.window_layout(f.id_a),
        Some(WindowLayout::Floating)
    );
    let moved = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((moved.loc.x, moved.loc.y), (10, 20));
    assert_eq!((moved.size.w, moved.size.h), (800, 600));
}

#[test]
fn client_maximize_request_applies_on_reconcile() {
    let mut f = layout_windows();
    f.client_b.toplevel.as_ref().unwrap().set_maximized();
    f.queue_b.flush().unwrap();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Maximized)
    );
    assert_eq!(f.manager.geometry(f.id_b).unwrap().size.h, 768);
    // And back off again through the protocol.
    f.client_b.toplevel.as_ref().unwrap().unset_maximized();
    f.queue_b.flush().unwrap();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Floating)
    );
}

#[test]
fn transient_dialog_centers_above_parent() {
    let mut f = layout_windows();
    // Beta sits cascaded at (50,50); the dialog centers on it, which a
    // plain cascade to (64,64) would never produce. The dialog shares
    // beta's connection: Wayland object ids are connection-scoped, so
    // a cross-client parent is a protocol error, not a placement.
    let qh = f.queue_b.handle();
    let surface = f
        .client_b
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let dialog_xdg = f
        .client_b
        .xdg_base
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, ());
    let dialog_top = dialog_xdg.get_toplevel(&qh, ());
    dialog_top.set_title("dialog".to_owned());
    dialog_top.set_parent(f.client_b.toplevel.as_ref());
    surface.commit();
    f.conn_b.display().sync(&qh, ());
    // The sync barrier is enough: the server processed the dialog
    // commit (and its parent) before answering it.
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| c.synced);
    f.manager.reconcile(&mut f.comp.state);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    let _keep_alive = (surface, dialog_xdg, dialog_top);

    let id_c = f
        .manager
        .model()
        .windows()
        .find(|w| w.title == "dialog")
        .unwrap()
        .id;
    // Dialog takes focus and stacks directly above its parent.
    assert_eq!(f.manager.model().focused(), Some(id_c));
    // Directly above beta: last two in stacking order are beta, dialog.
    let visible = f.manager.visible_windows();
    assert_eq!(visible.len(), 3);
    let geo = f.manager.geometry(id_c).unwrap();
    assert_eq!((geo.loc.x, geo.loc.y), (50, 50));
}

#[test]
fn super_arrows_drive_layouts_and_consume() {
    let mut f = layout_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_b.keys.clear();

    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, ARROW_UP_KEYCODE);
    release(&mut f.manager, &mut f.comp, ARROW_UP_KEYCODE);
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Maximized)
    );
    press(&mut f.manager, &mut f.comp, ARROW_LEFT_KEYCODE);
    release(&mut f.manager, &mut f.comp, ARROW_LEFT_KEYCODE);
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Tiled(TileSide::Left))
    );
    // Repeat toggles back to floating.
    press(&mut f.manager, &mut f.comp, ARROW_LEFT_KEYCODE);
    release(&mut f.manager, &mut f.comp, ARROW_LEFT_KEYCODE);
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Floating)
    );
    press(&mut f.manager, &mut f.comp, ARROW_RIGHT_KEYCODE);
    release(&mut f.manager, &mut f.comp, ARROW_RIGHT_KEYCODE);
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Tiled(TileSide::Right))
    );
    press(&mut f.manager, &mut f.comp, ARROW_DOWN_KEYCODE);
    release(&mut f.manager, &mut f.comp, ARROW_DOWN_KEYCODE);
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Floating)
    );
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);

    // No arrow press reached the client; releases still did (modifiers
    // must not stick), so only releases are observed.
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert!(
        !f.client_b.keys.iter().any(|(key, pressed)| [
            ARROW_UP_KEYCODE,
            ARROW_DOWN_KEYCODE,
            ARROW_LEFT_KEYCODE,
            ARROW_RIGHT_KEYCODE
        ]
        .contains(key)
            && *pressed),
        "arrow presses must be consumed, got: {:?}",
        f.client_b.keys
    );
}

#[test]
fn alt_f4_politely_closes_focused_window() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_b.keys.clear();

    // Alt+F4 asks beta to close and consumes the press.
    press(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, F4_KEYCODE);
    release(&mut f.manager, &mut f.comp, F4_KEYCODE);
    release(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    assert!(f.manager.take_switcher_queue().is_empty());
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.close_requested
    });
    assert!(f.client_b.close_requested);
    assert!(
        !f.client_b.keys.iter().any(|(key, _)| *key == F4_KEYCODE),
        "F4 press must be consumed, got: {:?}",
        f.client_b.keys
    );

    // The client honors the request by going away; reconcile drops it
    // and focus falls back to alpha.
    drop((f.conn_b, f.queue_b, f.client_b));
    f.comp.pump();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.model().window(f.id_b).is_none());
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    assert!(!f.manager.close_window(999));
}

#[test]
fn dock_close_request_unmaps_and_keeps_sibling() {
    let mut f = two_windows();
    // The runtime tick answers a reported shell close with the polite
    // client close; the client honors it by going away (drop here
    // stands in for a real client exit, exactly like the Alt+F4 test).
    assert!(f.manager.close_window(f.id_a));
    pump(&mut f.comp, &mut f.queue_a, &mut f.client_a, |c| {
        c.close_requested
    });
    assert!(f.client_a.close_requested);
    drop((f.conn_a, f.queue_a, f.client_a));
    f.comp.pump();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.model().window(f.id_a).is_none());
    assert!(f.manager.model().window(f.id_b).is_some());
}

#[test]
fn disconnect_unmaps_window_and_falls_back_focus() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    drop(f.conn_a);
    drop(f.queue_a);
    drop(f.client_a);
    // Let the server observe the hangup before reconciling.
    f.comp.pump();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);

    let remaining: Vec<_> = f.manager.model().windows().collect();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, f.id_b);
    assert!(f.manager.geometry(f.id_a).is_none());
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
}

#[test]
fn overview_parks_keyboard_focus_and_restores_on_dismiss() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));

    // Third client: the shell overview layer surface.
    let (conn_c, mut queue_c, mut client_c) = connect_shell(&mut f.comp);
    let qh_c = queue_c.handle();
    let surface_c = client_c
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh_c, ());
    let layer_c = client_c.layer_shell.as_ref().unwrap().get_layer_surface(
        &surface_c,
        None,
        Layer::Top,
        OVERVIEW_NAMESPACE.to_owned(),
        &qh_c,
        (),
    );
    layer_c.set_size(0, 200);
    layer_c.set_anchor(Anchor::Top | Anchor::Left | Anchor::Right);
    layer_c.set_exclusive_zone(0);
    surface_c.commit();
    client_c.overview_layer = Some(layer_c);
    client_c.synced = false;
    conn_c.display().sync(&qh_c, ());
    pump(&mut f.comp, &mut queue_c, &mut client_c, |c| c.synced);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.comp.state.overview_surface().is_some());
    assert!(client_c.overview_layer.is_some());
    assert!(!f.manager.overview_focus_held());

    // Opening the overview parks focus: the model unfocuses and keys
    // reach the overview surface owner, not the windows.
    f.manager.set_overview_open(true);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.overview_focus_held());
    assert_eq!(f.manager.model().focused(), None);
    f.client_a.keys.clear();
    f.client_b.keys.clear();
    client_c.keys.clear();
    press(&mut f.manager, &mut f.comp, KEY_A);
    release(&mut f.manager, &mut f.comp, KEY_A);
    for _ in 0..3 {
        drain3(
            &mut f.comp,
            &mut f.queue_a,
            &mut f.client_a,
            &mut f.queue_b,
            &mut f.client_b,
            &mut queue_c,
            &mut client_c,
        );
    }
    assert!(f.client_a.keys.is_empty(), "parked keys leaked to A");
    assert!(f.client_b.keys.is_empty(), "parked keys leaked to B");
    assert_eq!(
        client_c.keys,
        vec![(KEY_A, true), (KEY_A, false)],
        "parked keys must reach the overview owner"
    );

    // Dismiss restores the pre-overview window and delivery with it.
    f.manager.set_overview_open(false);
    f.manager.reconcile(&mut f.comp.state);
    assert!(!f.manager.overview_focus_held());
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    press(&mut f.manager, &mut f.comp, KEY_A);
    release(&mut f.manager, &mut f.comp, KEY_A);
    for _ in 0..3 {
        drain3(
            &mut f.comp,
            &mut f.queue_a,
            &mut f.client_a,
            &mut f.queue_b,
            &mut f.client_b,
            &mut queue_c,
            &mut client_c,
        );
    }
    assert_eq!(
        f.client_a.keys,
        vec![(KEY_A, true), (KEY_A, false)],
        "restored keys must reach A again"
    );
    assert_eq!(client_c.keys.len(), 2, "dismissed keys must not reach C");

    // A vanished overview surface restores early too, so keys never
    // route into a dead surface.
    f.manager.set_overview_open(true);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.overview_focus_held());
    drop((conn_c, queue_c, client_c));
    f.comp.pump();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    assert!(!f.manager.overview_focus_held());
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
}

/// One shell layer surface on its own client, committed and configured.
fn shell_layer(
    comp: &mut TestCompositor,
    namespace: &str,
    keyboard: KeyboardInteractivity,
) -> (
    Connection,
    EventQueue<Client>,
    Client,
    WlSurface,
    ZwlrLayerSurfaceV1,
) {
    let (conn, mut queue, mut client) = connect_shell(comp);
    let qh = queue.handle();
    let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
    let layer = client.layer_shell.as_ref().unwrap().get_layer_surface(
        &surface,
        None,
        Layer::Top,
        namespace.to_owned(),
        &qh,
        (),
    );
    layer.set_size(0, 200);
    layer.set_anchor(Anchor::Top | Anchor::Left | Anchor::Right);
    layer.set_keyboard_interactivity(keyboard);
    for _ in 0..2 {
        surface.commit();
        client.synced = false;
        conn.display().sync(&qh, ());
        pump(comp, &mut queue, &mut client, |c| c.synced);
    }
    (conn, queue, client, surface, layer)
}

/// Commit a new keyboard interactivity and let the server see it.
fn set_layer_keyboard(
    comp: &mut TestCompositor,
    conn: &Connection,
    queue: &mut EventQueue<Client>,
    client: &mut Client,
    (surface, layer): (&WlSurface, &ZwlrLayerSurfaceV1),
    keyboard: KeyboardInteractivity,
) {
    layer.set_keyboard_interactivity(keyboard);
    surface.commit();
    client.synced = false;
    conn.display().sync(&queue.handle(), ());
    pump(comp, queue, client, |c| c.synced);
}

#[test]
fn overview_keyboard_moves_into_the_app_grid_and_back_to_search() {
    use tuna_shell_control::APP_GRID_NAMESPACE;
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    let (_conn_s, mut queue_s, mut search, _search_surface, _search_layer) = shell_layer(
        &mut f.comp,
        OVERVIEW_NAMESPACE,
        KeyboardInteractivity::Exclusive,
    );
    let (conn_g, mut queue_g, mut grid, grid_surface, grid_layer) =
        shell_layer(&mut f.comp, APP_GRID_NAMESPACE, KeyboardInteractivity::None);
    f.manager.set_overview_open(true);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.overview_focus_held());

    // GNOME's Tab from the search entry into the grid: the shell asks for
    // the grid's keyboard and the park follows, still the overview's
    // (overview accelerators, no popup mode, the window restored on close
    // unchanged).
    set_layer_keyboard(
        &mut f.comp,
        &conn_g,
        &mut queue_g,
        &mut grid,
        (&grid_surface, &grid_layer),
        KeyboardInteractivity::Exclusive,
    );
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.overview_focus_held());
    assert!(tuna_compositor::layer::exclusive_popup_keyboard_layer(&f.comp.state).is_none());
    search.keys.clear();
    grid.keys.clear();
    press(&mut f.manager, &mut f.comp, KEY_A);
    release(&mut f.manager, &mut f.comp, KEY_A);
    pump(&mut f.comp, &mut queue_g, &mut grid, |c| c.keys.len() >= 2);
    pump(&mut f.comp, &mut queue_s, &mut search, |_| true);
    assert_eq!(grid.keys, vec![(KEY_A, true), (KEY_A, false)]);
    assert!(search.keys.is_empty(), "the grid's keys leaked to search");

    // Letting go hands the keyboard back to the search entry.
    set_layer_keyboard(
        &mut f.comp,
        &conn_g,
        &mut queue_g,
        &mut grid,
        (&grid_surface, &grid_layer),
        KeyboardInteractivity::None,
    );
    f.manager.reconcile(&mut f.comp.state);
    grid.keys.clear();
    press(&mut f.manager, &mut f.comp, KEY_A);
    release(&mut f.manager, &mut f.comp, KEY_A);
    pump(&mut f.comp, &mut queue_s, &mut search, |c| {
        c.keys.len() >= 2
    });
    pump(&mut f.comp, &mut queue_g, &mut grid, |_| true);
    assert_eq!(search.keys, vec![(KEY_A, true), (KEY_A, false)]);
    assert!(grid.keys.is_empty(), "search's keys leaked to the grid");

    // Closing restores the window focused before the overview.
    f.manager.set_overview_open(false);
    f.manager.reconcile(&mut f.comp.state);
    assert!(!f.manager.overview_focus_held());
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
}

/// Escape as the welcome dialog's and the overview's clients see it.
fn tap_escape(f: &mut Fixture, dialog: &mut ShellLayer, search: &mut ShellLayer) {
    dialog.2.keys.clear();
    search.2.keys.clear();
    press(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    release(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    for layer in [dialog, search] {
        layer.2.synced = false;
        layer.0.display().sync(&layer.1.handle(), ());
        pump(&mut f.comp, &mut layer.1, &mut layer.2, |c| c.synced);
    }
}

type ShellLayer = (
    Connection,
    EventQueue<Client>,
    Client,
    WlSurface,
    ZwlrLayerSurfaceV1,
);

/// A login opens the overview, and GNOME's welcome dialog is modal over it
/// (#2530): the dialog has the keyboard whichever of the two maps first, and
/// closing it gives the keyboard to the search entry.
#[test]
fn the_welcome_dialog_holds_the_keyboard_over_the_startup_overview() {
    for dialog_first in [true, false] {
        let mut f = two_windows();
        f.manager.set_overview_open(true);
        let mut map = |namespace| {
            let layer = shell_layer(&mut f.comp, namespace, KeyboardInteractivity::Exclusive);
            f.manager.reconcile(&mut f.comp.state);
            layer
        };
        let (mut dialog, mut search) = if dialog_first {
            let dialog = map(WELCOME_NAMESPACE);
            (dialog, map(OVERVIEW_NAMESPACE))
        } else {
            let search = map(OVERVIEW_NAMESPACE);
            (map(WELCOME_NAMESPACE), search)
        };
        assert!(f.manager.overview_focus_held());
        assert!(f.comp.state.welcome_dialog_open());
        let escape = vec![(ESCAPE_KEYCODE, true), (ESCAPE_KEYCODE, false)];
        tap_escape(&mut f, &mut dialog, &mut search);
        assert_eq!(dialog.2.keys, escape, "dialog first: {dialog_first}");
        assert!(search.2.keys.is_empty(), "Escape leaked to the overview");

        // Skip: the dialog goes, the overview is still open.
        dialog.4.destroy();
        dialog.3.destroy();
        dialog.2.synced = false;
        dialog.0.display().sync(&dialog.1.handle(), ());
        pump(&mut f.comp, &mut dialog.1, &mut dialog.2, |c| c.synced);
        f.manager.reconcile(&mut f.comp.state);
        assert!(!f.comp.state.welcome_dialog_open());
        tap_escape(&mut f, &mut dialog, &mut search);
        assert_eq!(search.2.keys, escape, "dialog first: {dialog_first}");
    }
}

/// An exclusive surface mapped before the overview opened has the keyboard
/// again once it closes, not the window behind it (#2530).
#[test]
fn an_exclusive_layer_gets_the_keyboard_back_when_the_overview_closes() {
    let mut f = two_windows();
    let mut dialog = shell_layer(
        &mut f.comp,
        "a-modal-dialog",
        KeyboardInteractivity::Exclusive,
    );
    f.manager.reconcile(&mut f.comp.state);
    let mut search = shell_layer(&mut f.comp, OVERVIEW_NAMESPACE, KeyboardInteractivity::None);
    f.manager.set_overview_open(true);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.overview_focus_held());
    f.manager.set_overview_open(false);
    f.manager.reconcile(&mut f.comp.state);
    tap_escape(&mut f, &mut dialog, &mut search);
    assert_eq!(
        dialog.2.keys,
        vec![(ESCAPE_KEYCODE, true), (ESCAPE_KEYCODE, false)]
    );
}

#[test]
fn fresh_session_defaults_to_gnome_mode() {
    let f = two_windows();
    assert_eq!(f.manager.session_mode(), SessionMode::Gnome);
    assert_eq!(
        f.manager.window_layout(f.id_a),
        Some(WindowLayout::Floating)
    );
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Floating)
    );
}

#[test]
fn super_shift_t_toggle_round_trip_restores_floating() {
    let mut f = layout_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_a.keys.clear();
    f.client_b.keys.clear();

    let before_a = f.manager.geometry(f.id_a).unwrap();
    let before_b = f.manager.geometry(f.id_b).unwrap();
    let mut before_ids: Vec<u64> = f.manager.model().windows().map(|w| w.id).collect();
    before_ids.sort();

    // Super+Shift+T flips floating into the strip. The T press is
    // consumed like the other Super chords; the release still reaches
    // the client so modifiers never stick.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, T_KEYCODE);
    assert_eq!(f.manager.session_mode(), SessionMode::Scroll);
    assert_eq!(f.manager.window_layout(f.id_a), Some(WindowLayout::Strip));
    assert_eq!(f.manager.window_layout(f.id_b), Some(WindowLayout::Strip));
    release(&mut f.manager, &mut f.comp, T_KEYCODE);
    release(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    for (name, client) in [("alpha", &f.client_a), ("beta", &f.client_b)] {
        assert!(
            !client
                .keys
                .iter()
                .any(|(key, pressed)| *key == T_KEYCODE && *pressed),
            "{name} observed a consumed T press: {:?}",
            client.keys
        );
    }
    assert!(
        f.client_b
            .keys
            .iter()
            .any(|(key, pressed)| *key == T_KEYCODE && !pressed),
        "T release must still reach the focused client, got: {:?}",
        f.client_b.keys
    );

    // Toggling back restores the exact floating geometry with no
    // window lost.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, T_KEYCODE);
    assert_eq!(f.manager.session_mode(), SessionMode::Gnome);
    release(&mut f.manager, &mut f.comp, T_KEYCODE);
    release(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    let mut after_ids: Vec<u64> = f.manager.model().windows().map(|w| w.id).collect();
    after_ids.sort();
    assert_eq!(after_ids, before_ids, "toggle round trip lost a window");
    assert_eq!(
        f.manager.window_layout(f.id_a),
        Some(WindowLayout::Floating)
    );
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Floating)
    );
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), before_a);
    assert_eq!(f.manager.geometry(f.id_b).unwrap(), before_b);
}

#[test]
fn strip_geometry_gaps_overflow_and_advertise() {
    let mut f = layout_windows();
    // Third column: the strip overflows past the right edge instead of
    // squeezing to fit.
    let (conn_c, mut queue_c, mut client_c) = connect(&mut f.comp);
    map_toplevel(&mut f.comp, &conn_c, &mut queue_c, &mut client_c, "gamma");
    f.manager.reconcile(&mut f.comp.state);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    sync_client(&mut f.comp, &conn_c, &mut queue_c, &mut client_c);
    let id_c = f
        .manager
        .model()
        .windows()
        .find(|w| w.title == "gamma")
        .unwrap()
        .id;
    let floating: Vec<_> = [f.id_a, f.id_b, id_c]
        .into_iter()
        .map(|id| (id, f.manager.geometry(id).unwrap()))
        .collect();

    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert_eq!(f.manager.session_mode(), SessionMode::Scroll);

    // Work area is 1280x768 (800 minus the 32px panel); the default
    // column is (1280 - 16) * 0.5 - 16 = 616 wide, a 16px gap above and
    // below (736 tall from y 48), stepped by 616 + 16 = 632 per column
    // from a 16px start gap. The view follows the focused column
    // (gamma, mapped last) to the strip's end: offset 632.
    let mut xs: Vec<i32> = [f.id_a, f.id_b, id_c]
        .into_iter()
        .map(|id| {
            let geo = f.manager.geometry(id).unwrap();
            assert_eq!((geo.loc.y, geo.size.w, geo.size.h), (48, 616, 736));
            assert_eq!(f.manager.window_layout(id), Some(WindowLayout::Strip));
            geo.loc.x
        })
        .collect();
    xs.sort();
    assert_eq!(xs, vec![-616, 16, 648]);
    assert_eq!(f.manager.strip_offset(), 632.0);

    // The strip size is advertised through configure, tiled on every
    // edge.
    pump(&mut f.comp, &mut f.queue_a, &mut f.client_a, |c| {
        c.configure_sizes.last() == Some(&(616, 736))
    });
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.configure_sizes.last() == Some(&(616, 736))
    });
    pump(&mut f.comp, &mut queue_c, &mut client_c, |c| {
        c.configure_sizes.last() == Some(&(616, 736))
    });
    for (name, states) in [
        ("alpha", f.client_a.configure_states.last()),
        ("beta", f.client_b.configure_states.last()),
        ("gamma", client_c.configure_states.last()),
    ] {
        let states = states.expect("strip configure must advertise state");
        assert!(
            !has_state(states, 1) && !has_state(states, 2),
            "{name} advertised maximized or fullscreen in strip mode: {states:?}"
        );
        // Like niri's default configuration, columns are told nothing
        // about their edges (#1497): CSD keeps its shadow and rounded
        // corners, as in floating mode.
        assert!(
            (5..=8)
                .chain(10..=13)
                .all(|state| !has_state(states, state)),
            "{name} advertised tiled or constrained edges in strip mode: {states:?}"
        );
    }

    // Leaving the strip restores every floating geometry exactly.
    assert!(f.manager.set_scroll(&mut f.comp.state, false));
    assert_eq!(f.manager.session_mode(), SessionMode::Gnome);
    for (id, geo) in &floating {
        assert_eq!(f.manager.window_layout(*id), Some(WindowLayout::Floating));
        assert_eq!(f.manager.geometry(*id).unwrap(), *geo);
    }
}

#[test]
fn strip_layout_settings_apply_live_to_gap_presets_and_centering() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    let to_start = -f.manager.strip_offset();
    assert!(f.manager.scroll_strip_view(&mut f.comp.state, to_start));
    assert_eq!(f.manager.strip_offset(), 0.0);
    let mut columns =
        [f.id_a, f.id_b, f.id_c].map(|id| (f.manager.geometry(id).unwrap().loc.x, id));
    columns.sort_by_key(|(x, _)| *x);
    let focused = columns[1].1;
    assert!(f.manager.focus(&mut f.comp.state, Some(focused)));

    f.manager.set_strip_preferences(
        &mut f.comp.state,
        24,
        vec![0.25, 0.5, 0.75],
        tuna_compositor::windows::CenterFocusedColumn::Never,
    );
    let initial = f.manager.geometry(focused).unwrap();
    assert_eq!(
        (initial.loc.x, initial.loc.y, initial.size.w),
        (652, 56, 604)
    );

    chord3(&mut f, &[SUPER_LEFT_KEYCODE, R_KEYCODE]);
    let preset = f.manager.geometry(focused).unwrap();
    assert_eq!(preset.size.w, 918, "the live preset list drives Super+R");

    f.manager.set_strip_preferences(
        &mut f.comp.state,
        24,
        vec![0.25, 0.5, 0.75],
        tuna_compositor::windows::CenterFocusedColumn::Always,
    );
    let centered = f.manager.geometry(focused).unwrap();
    assert_eq!(f.manager.strip_offset(), 471.0);
    assert_eq!(centered.loc.x, 181);

    let to_start = -f.manager.strip_offset();
    assert!(f.manager.scroll_strip_view(&mut f.comp.state, to_start));
    f.manager.set_strip_preferences(
        &mut f.comp.state,
        700,
        vec![0.25, 0.5, 0.75],
        tuna_compositor::windows::CenterFocusedColumn::Never,
    );
    let never_offset = f.manager.strip_offset();
    assert_eq!(f.manager.geometry(focused).unwrap().size.w, 1);

    let to_start = -f.manager.strip_offset();
    assert!(f.manager.scroll_strip_view(&mut f.comp.state, to_start));
    f.manager.set_strip_preferences(
        &mut f.comp.state,
        700,
        vec![0.25, 0.5, 0.75],
        tuna_compositor::windows::CenterFocusedColumn::OnOverflow,
    );
    let overflow_centered = f.manager.geometry(focused).unwrap();
    assert!(f.manager.strip_offset() < never_offset);
    assert_eq!(overflow_centered.size.w, 1);
    assert_eq!(overflow_centered.loc.x + overflow_centered.size.w / 2, 640);
}

const STRUTS: tuna_compositor::windows::StripStruts = tuna_compositor::windows::StripStruts {
    left: 40,
    right: 24,
    top: 10,
    bottom: 30,
};

/// Where the strip's columns are laid out, left to right.
fn strip_columns(f: &ThreeFixture) -> [(i32, i32, i32, i32); 3] {
    let mut columns = rects3(f).map(|g| (g.loc.x, g.loc.y, g.size.w, g.size.h));
    columns.sort();
    columns
}

#[test]
fn strip_struts_inset_the_strip_and_its_scroll_range_live() {
    let (mut f, columns) = hover_strip(0.0, FocusPolicy::default());
    let plain = [
        (16, 48, 616, 736),
        (648, 48, 616, 736),
        (1280, 48, 616, 736),
    ];
    assert_eq!(strip_columns(&f), plain);
    // Zero is the default and leaves the layout alone.
    assert!(!f
        .manager
        .set_strip_struts(&mut f.comp.state, Default::default()));
    assert_eq!(strip_columns(&f), plain);

    // The strip's area is now 1216x728 at (40, 42), the gap still inside.
    assert!(f.manager.set_strip_struts(&mut f.comp.state, STRUTS));
    assert!(!f.manager.set_strip_struts(&mut f.comp.state, STRUTS));
    assert_eq!(
        strip_columns(&f),
        [
            (56, 58, 584, 696),
            (656, 58, 584, 696),
            (1256, 58, 584, 696)
        ]
    );
    // The far end rests a gap and the right strut from the screen's edge.
    f.manager.scroll_strip_view(&mut f.comp.state, 10_000.0);
    assert_eq!(f.manager.strip_offset(), 600.0);
    assert_eq!(strip_columns(&f)[2], (656, 58, 584, 696));
    // Focus brings a column whole inside the struts, not to the edge.
    hover_view(&mut f, 0.0);
    assert!(f.manager.focus(&mut f.comp.state, Some(columns[2])));
    assert_eq!(f.manager.strip_offset(), 600.0);
    assert!(f.manager.focus(&mut f.comp.state, Some(columns[0])));
    assert_eq!(f.manager.strip_offset(), 0.0);
    // A swipe is clamped to and settles on the same end.
    assert!(f
        .manager
        .strip_swipe_begin(&mut f.comp.state, 0, SwipeTuning::default()));
    f.manager
        .strip_swipe_update(&mut f.comp.state, 5_000.0, 100);
    f.manager.strip_swipe_end(&mut f.comp.state, 1_000);
    assert_eq!(f.manager.strip_offset(), 600.0);
    assert_eq!(f.manager.model().focused(), Some(columns[2]));

    // Removing them puts the strip back.
    assert!(f
        .manager
        .set_strip_struts(&mut f.comp.state, Default::default()));
    hover_view(&mut f, 0.0);
    assert_eq!(strip_columns(&f), plain);
}

#[test]
fn strip_struts_leave_maximized_windows_the_whole_work_area() {
    let mut f = three_windows();
    f.manager.set_strip_struts(&mut f.comp.state, STRUTS);
    let id = f.id_a;
    assert!(f.manager.focus(&mut f.comp.state, Some(id)));
    assert!(f.manager.set_maximized(&mut f.comp.state, id, true));
    let g = f.manager.geometry(id).unwrap();
    assert_eq!(
        (g.loc.x, g.loc.y, g.size.w, g.size.h),
        (0, 32, 1280, 768),
        "struts belong to the strip"
    );
}

#[test]
fn strip_struts_bound_the_insert_hint_and_the_edge_scroll() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    f.manager.set_scroll(&mut f.comp.state, true);
    assert!(f.manager.set_strip_struts(&mut f.comp.state, STRUTS));
    let id_a = f.id_a;
    start_strip_drag(&mut f, id_a);
    let (_, y, _, h) = insert_hint_at(&mut f, (700, 400));
    assert_eq!((y, h), (58, 696));
    // As in niri, the band is the screen's edge, whatever the struts, and
    // scrolling stops at the strip's own end.
    insert_hint_at(&mut f, (1200, 400));
    assert!(!f.manager.step_strip_view_with_pointer_dt(0.0, 0.05));
    insert_hint_at(&mut f, (1279, 400));
    for _ in 0..2_000 {
        f.manager.step_strip_view_with_pointer_dt(0.0, 0.05);
    }
    assert_eq!(f.manager.strip_offset(), 600.0);
}

/// niri's border, `width` pixels of red, green and blue.
fn strip_border(width: i32) -> FocusRing {
    FocusRing::border_default().with_keys(width, "#ff0000", "#00ff00", "#0000ff")
}

/// #2027: the border goes between the window and the gap, so each window
/// gives up its own border and the gaps keep their size.
#[test]
fn strip_border_makes_room_around_every_column_live() {
    let (mut f, columns) = hover_strip(0.0, FocusPolicy::default());
    let plain = [
        (16, 48, 616, 736),
        (648, 48, 616, 736),
        (1280, 48, 616, 736),
    ];
    assert_eq!(strip_columns(&f), plain);
    // niri's default is off, and colours alone move nothing.
    assert_eq!(f.manager.strip_border(), FocusRing::border_default());
    assert!(!f
        .manager
        .set_strip_border(&mut f.comp.state, strip_border(0)));
    assert_eq!(strip_columns(&f), plain);
    assert_eq!(f.manager.bordered_windows(), vec![]);

    // Half-width columns: 16px gap, 8px border, window, border, gap.
    assert!(f
        .manager
        .set_strip_border(&mut f.comp.state, strip_border(8)));
    assert!(!f
        .manager
        .set_strip_border(&mut f.comp.state, strip_border(8)));
    assert_eq!(
        strip_columns(&f),
        [
            (24, 56, 600, 720),
            (656, 56, 600, 720),
            (1288, 56, 600, 720)
        ]
    );
    // The far end shows the last border and the gap whole.
    f.manager.scroll_strip_view(&mut f.comp.state, 10_000.0);
    let (x, _, w, _) = strip_columns(&f)[2];
    assert_eq!(x + w + 8 + 16, 1280);
    // So does focus, and a swipe settles there too.
    hover_view(&mut f, 0.0);
    assert!(f.manager.focus(&mut f.comp.state, Some(columns[2])));
    assert_eq!(strip_columns(&f)[2].0, x);
    assert!(f.manager.focus(&mut f.comp.state, Some(columns[0])));
    assert_eq!(f.manager.strip_offset(), 0.0);
    assert!(f
        .manager
        .strip_swipe_begin(&mut f.comp.state, 0, SwipeTuning::default()));
    f.manager
        .strip_swipe_update(&mut f.comp.state, 5_000.0, 100);
    f.manager.strip_swipe_end(&mut f.comp.state, 1_000);
    assert_eq!(strip_columns(&f)[2].0, x);

    // The struts stay outside the gap and the border.
    assert!(f.manager.focus(&mut f.comp.state, Some(columns[0])));
    hover_view(&mut f, 0.0);
    assert!(f.manager.set_strip_struts(&mut f.comp.state, STRUTS));
    assert_eq!(strip_columns(&f)[0], (64, 66, 568, 680));
    assert!(f
        .manager
        .set_strip_struts(&mut f.comp.state, Default::default()));
    assert!(f
        .manager
        .set_strip_border(&mut f.comp.state, FocusRing::border_default()));
    hover_view(&mut f, 0.0);
    assert_eq!(strip_columns(&f), plain);

    // A strip scrolled to its last column gets its place back too, as
    // G-SCROLL-BORDER expects.
    assert!(f.manager.focus(&mut f.comp.state, Some(columns[2])));
    let scrolled = strip_columns(&f);
    assert_eq!(scrolled[2], (648, 48, 616, 736));
    for width in [8, 0] {
        assert!(f
            .manager
            .set_strip_border(&mut f.comp.state, strip_border(width)));
    }
    assert_eq!(strip_columns(&f), scrolled);
}

#[test]
fn strip_border_makes_room_between_stacked_windows() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    let stack = |f: &ThreeFixture| {
        let [a, b, _] = rects3(f);
        [a, b].map(|g| (g.loc.x, g.loc.y, g.size.w, g.size.h))
    };
    assert_eq!(stack(&f), [(16, 48, 616, 360), (16, 424, 616, 360)]);
    f.manager
        .set_strip_border(&mut f.comp.state, strip_border(8));
    // 8 + 16 + 8 between them, and 24 to the work area's ends (32, 800).
    assert_eq!(stack(&f), [(24, 56, 600, 344), (24, 432, 600, 344)]);
}

/// Sizes the user or the client gives are the window's own; the border
/// goes around them.
#[test]
fn strip_border_leaves_fixed_and_minimum_sizes_to_the_window() {
    let (mut f, columns) = hover_strip(0.0, FocusPolicy::default());
    // Super+minus fixes the first column's width.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, MINUS_KEYCODE]);
    let fixed = f.manager.geometry(columns[0]).unwrap().size.w;
    assert_eq!(fixed, 616 - 128);
    f.manager
        .set_strip_border(&mut f.comp.state, strip_border(8));
    assert_eq!(f.manager.geometry(columns[0]).unwrap().size.w, fixed);
    assert_eq!(
        f.manager.geometry(columns[1]).unwrap().loc.x,
        24 + fixed + 8 + 16 + 8
    );
    // A step stays a tenth of the work area, whatever the border.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, MINUS_KEYCODE]);
    assert_eq!(f.manager.geometry(columns[0]).unwrap().size.w, fixed - 128);

    // A client minimum wider than the column is honoured whole.
    set_size_limits(&mut f, columns[1], (700, 200), (0, 0));
    assert_eq!(f.manager.geometry(columns[1]).unwrap().size.w, 700);
}

/// #2027: active on the focused window unless a shell menu has the
/// keyboard, inactive on the others, and none on what is not a column.
#[test]
fn strip_border_colors_follow_the_focus_and_the_keyboard() {
    const RED: [f32; 3] = [1.0, 0.0, 0.0];
    const GREEN: [f32; 3] = [0.0, 1.0, 0.0];
    let (mut f, columns) = hover_strip(0.0, FocusPolicy::default());
    let border = strip_border(8).with_gradients("#ff0000 #0000ff", "", "");
    f.manager.set_strip_border(&mut f.comp.state, border);
    let looks = |f: &ThreeFixture| {
        columns.map(|id| {
            let (color, gradient) = f.manager.strip_border_look(&f.comp.state, id);
            (color, gradient.is_some())
        })
    };
    assert_eq!(looks(&f), [(RED, true), (GREEN, false), (GREEN, false)]);
    assert!(f.manager.focus(&mut f.comp.state, Some(columns[1])));
    assert_eq!(looks(&f), [(GREEN, false), (RED, true), (GREEN, false)]);
    // Drawn around each window where it is drawn, moving or not.
    let drawn: Vec<_> = f.manager.bordered_windows();
    assert_eq!(drawn.len(), 3);
    for (id, rect, alpha) in drawn {
        assert_eq!(Some(rect), f.manager.render_geometry(id));
        assert_eq!(alpha, 1.0);
    }

    let _menu = shell_layer(
        &mut f.comp,
        "tuna-shell-quick-settings",
        KeyboardInteractivity::Exclusive,
    );
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.model().focused(), Some(columns[1]));
    assert_eq!(looks(&f), [(GREEN, false); 3]);

    let bordered = |f: &ThreeFixture| -> Vec<u64> {
        let mut ids: Vec<u64> = f
            .manager
            .bordered_windows()
            .into_iter()
            .map(|(id, ..)| id)
            .collect();
        ids.sort_unstable();
        ids
    };
    assert!(f
        .manager
        .set_fullscreen(&mut f.comp.state, columns[1], true));
    assert!(!bordered(&f).contains(&columns[1]));
    assert!(f
        .manager
        .set_fullscreen(&mut f.comp.state, columns[1], false));
    assert!(bordered(&f).contains(&columns[1]));
    assert!(f.manager.minimize(&mut f.comp.state, columns[2]));
    assert!(!bordered(&f).contains(&columns[2]));
    assert!(f.manager.set_scroll(&mut f.comp.state, false));
    assert_eq!(bordered(&f), Vec::<u64>::new());
}

/// Three 600px columns with an 8px border in the 1280x768 view: at 24, 656
/// and 1288 with the view at the start, which scrolls 632px at most.
fn bordered_strip() -> (ThreeFixture, [u64; 3]) {
    let (mut f, columns) = hover_strip(0.0, FocusPolicy::default());
    assert!(f
        .manager
        .set_strip_border(&mut f.comp.state, strip_border(8)));
    hover_view(&mut f, 0.0);
    assert_eq!(
        strip_columns(&f),
        [
            (24, 56, 600, 720),
            (656, 56, 600, 720),
            (1288, 56, 600, 720)
        ]
    );
    (f, columns)
}

/// The hover limit is a fraction of the 1280px view, which the border does
/// not widen: 532 of them is 0.4156, but only 0.4105 with two borders more.
#[test]
fn strip_border_leaves_the_hover_scroll_limit_alone() {
    for (limit, focuses) in [(0.412, false), (0.416, true)] {
        let (mut f, columns) = bordered_strip();
        hover_view(&mut f, 100.0);
        f.manager.set_focus_policy(policy(FocusMode::Sloppy));
        f.manager.set_strip_hover_max_scroll(limit);
        hover(&mut f, HOVER_CUT.0, HOVER_CUT.1);
        let expected = if focuses {
            (Some(columns[2]), 632.0)
        } else {
            (Some(columns[0]), 100.0)
        };
        assert_eq!(hover_state(&f), expected, "limit {limit}");
    }
}

/// A swipe's 1200 units and a finger's travel both cross the 1280px view,
/// whatever the border.
#[test]
fn strip_border_leaves_the_swipe_speed_and_touch_units_alone() {
    let (mut f, _) = bordered_strip();
    assert_eq!(f.manager.strip_touch_units(&f.comp.state), 1200.0 / 1280.0);
    assert!(f
        .manager
        .strip_swipe_begin(&mut f.comp.state, 1000, SwipeTuning::default()));
    f.manager.strip_swipe_update(&mut f.comp.state, 150.0, 1010);
    assert_eq!(f.manager.strip_offset(), 160.0);
}

/// Steps and limits that are a fraction of the view do not grow with the
/// border.
#[test]
fn strip_border_leaves_the_drift_height_and_width_limits_alone() {
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
    let (mut f, columns) = bordered_strip();
    // An eighth of 1280.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, RIGHT_BRACE_KEYCODE]);
    assert_eq!(f.manager.strip_offset(), 160.0);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, LEFT_BRACE_KEYCODE]);
    assert_eq!(f.manager.strip_offset(), 0.0);
    // A tenth of 768.
    chord3(&mut f, &SHORTER_CHORD);
    assert_eq!(height_of(&f, columns[0]), 720 - 76);
    chord3(&mut f, &TALLER_CHORD);
    assert_eq!(height_of(&f, columns[0]), 720);
    // Dragging an edge widens a column to four views at most.
    let pos = client_resize(&mut f, columns[0], (100, 300), ResizeEdge::Right);
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x + 9_000.0, pos.y).into(), 9_000);
    assert_eq!(width_of(&f, columns[0]), 4 * 1280);
}

/// Every height leaves the borders and the gaps out: presets, a drag with
/// a neighbour's minimum, and full height, which is automatic again.
#[test]
fn strip_border_bounds_the_window_heights() {
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
    let mut f = strip3();
    f.manager
        .set_strip_border(&mut f.comp.state, strip_border(8));
    let (id_a, id_b) = (f.id_a, f.id_b);
    f.manager.focus(&mut f.comp.state, Some(id_a));
    let next = [
        SUPER_LEFT_KEYCODE,
        CTRL_LEFT_KEYCODE,
        SHIFT_LEFT_KEYCODE,
        R_KEYCODE,
    ];
    for height in [218, 344, 469] {
        chord3(&mut f, &next);
        assert_eq!(height_of(&f, id_a), height);
    }
    // One step from 650 is just past full height, which is automatic
    // again: it follows the border.
    chord3(&mut f, &RESET_HEIGHT_CHORD);
    drag_bottom(&mut f, id_a, -70.0);
    drop_edge(&mut f);
    assert_eq!(height_of(&f, id_a), 650);
    chord3(&mut f, &TALLER_CHORD);
    assert_eq!(height_of(&f, id_a), 720);
    for (border, height) in [(0, 736), (8, 720)] {
        f.manager
            .set_strip_border(&mut f.comp.state, strip_border(border));
        assert_eq!(height_of(&f, id_a), height);
    }

    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    assert_eq!((height_of(&f, id_a), height_of(&f, id_b)), (344, 344));
    // A drag stops where the neighbour's minimum, 8 + 16 + 8 below, begins.
    set_size_limits(&mut f, id_b, (0, 200), (0, 0));
    client_resize(&mut f, id_a, (100, 300), ResizeEdge::Bottom);
    let time = f.press_time + 10;
    f.manager
        .pointer_motion(&mut f.comp.state, (200.0, 1_000.0).into(), time);
    drop_edge(&mut f);
    assert_eq!((height_of(&f, id_a), height_of(&f, id_b)), (488, 200));
    // The drag chose 488, rather than more that the layout then cut.
    set_size_limits(&mut f, id_b, (0, 0), (0, 0));
    assert_eq!((height_of(&f, id_a), height_of(&f, id_b)), (488, 200));
}

/// Preset, full and expanded widths, and the widest a client may choose,
/// leave the borders and the gaps out.
#[test]
fn strip_border_bounds_the_column_widths() {
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
    let mut f = strip3();
    f.manager
        .set_strip_border(&mut f.comp.state, strip_border(8));
    let (id_a, id_b) = (f.id_a, f.id_b);
    f.manager.focus(&mut f.comp.state, Some(id_a));
    let preset = [SUPER_LEFT_KEYCODE, R_KEYCODE];
    for width in [810, 389, 600] {
        chord3(&mut f, &preset);
        assert_eq!(width_of(&f, id_a), width);
    }
    // From a dragged width the next preset is the next one wider.
    for (by, dragged, next) in [(10.0, 610, 810), (-215.0, 595, 600)] {
        let pos = client_resize(&mut f, id_a, (100, 300), ResizeEdge::Right);
        let time = f.press_time + 10;
        f.manager
            .pointer_motion(&mut f.comp.state, (pos.x + by, pos.y).into(), time);
        drop_edge(&mut f);
        assert_eq!(width_of(&f, id_a), dragged);
        chord3(&mut f, &preset);
        assert_eq!(width_of(&f, id_a), next);
    }
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, F_KEYCODE]);
    assert_eq!(f.manager.geometry(id_a).unwrap().loc.x, 24);
    assert_eq!(width_of(&f, id_a), 1232);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, F_KEYCODE]);
    for _ in 0..8 {
        chord3(&mut f, &[SUPER_LEFT_KEYCODE, EQUAL_KEYCODE]);
    }
    assert_eq!(width_of(&f, id_a), 1232, "steps stop at full width");

    // 389 + 32 + 600 between the ends leave 211 to expand into.
    chord3(&mut f, &preset);
    while width_of(&f, id_a) != 389 {
        chord3(&mut f, &preset);
    }
    hover_view(&mut f, 0.0);
    chord3(&mut f, &EXPAND_CHORD);
    assert_eq!((width_of(&f, id_a), width_of(&f, id_b)), (600, 600));

    // With b 16px wider its border and gap do not fit whole beside a, so a
    // is alone in view and takes all of it.
    set_size_limits(&mut f, id_b, (616, 0), (0, 0));
    hover_view(&mut f, 0.0);
    chord3(&mut f, &EXPAND_CHORD);
    assert_eq!(width_of(&f, id_a), 1232);
}

/// Every way to center a column does so in the view, between its ends.
#[test]
fn strip_border_keeps_columns_centered_in_the_view() {
    use tuna_compositor::windows::CenterFocusedColumn;
    let center = [SUPER_LEFT_KEYCODE, C_KEYCODE];
    let (mut f, columns) = bordered_strip();
    let x = |f: &ThreeFixture, id: u64| f.manager.geometry(id).unwrap().loc.x;
    assert!(f.manager.focus(&mut f.comp.state, Some(columns[1])));
    chord3(&mut f, &center);
    assert_eq!(x(&f, columns[1]), (1280 - 600) / 2);
    hover_view(&mut f, 0.0);
    // The first two together leave 24 on each side already.
    chord3(&mut f, &CENTER_VISIBLE_CHORD);
    assert_eq!(f.manager.strip_offset(), 0.0);
    // b alone is whole here.
    hover_view(&mut f, 100.0);
    chord3(&mut f, &CENTER_VISIBLE_CHORD);
    assert_eq!(x(&f, columns[1]), (1280 - 600) / 2);

    let mode = |f: &mut ThreeFixture, mode: CenterFocusedColumn| {
        f.manager
            .set_strip_preferences(&mut f.comp.state, 16, vec![0.5], mode);
    };
    hover_view(&mut f, 0.0);
    mode(&mut f, CenterFocusedColumn::Always);
    assert_eq!(x(&f, columns[1]), (1280 - 600) / 2);

    // 1232 fits with its borders and gaps, 1240 does not.
    for (width, left) in [(1232, 24), (1240, 20)] {
        mode(&mut f, CenterFocusedColumn::Never);
        set_size_limits(&mut f, columns[1], (width, 0), (0, 0));
        hover_view(&mut f, 0.0);
        mode(&mut f, CenterFocusedColumn::OnOverflow);
        assert_eq!(x(&f, columns[1]), left, "{width} wide");
    }
    // Never centered, its far border and gap are shown whole.
    hover_view(&mut f, 0.0);
    mode(&mut f, CenterFocusedColumn::Never);
    f.manager.focus(&mut f.comp.state, Some(columns[0]));
    f.manager.focus(&mut f.comp.state, Some(columns[1]));
    assert_eq!(x(&f, columns[1]) + 1240 + 8 + 16, 1280);
}

/// A workspace not visited since scroll mode began rests with its focused
/// column's border and gap whole.
#[test]
fn strip_border_is_whole_on_a_workspace_not_visited_yet() {
    use tuna_compositor::windows::CenterFocusedColumn;
    for (mode, left) in [
        (CenterFocusedColumn::Never, 1280 - 24 - 600),
        (CenterFocusedColumn::Always, (1280 - 600) / 2),
    ] {
        for middle in [false, true] {
            let (mut f, id_d, _client) = strip4();
            f.manager
                .set_strip_border(&mut f.comp.state, strip_border(8));
            f.manager
                .set_strip_preferences(&mut f.comp.state, 16, vec![0.5], mode);
            let mut ids = [f.id_a, f.id_b, f.id_c];
            ids.sort_by_key(|id| f.manager.geometry(*id).unwrap().loc.x);
            let focused = if middle { ids[1] } else { ids[2] };
            assert!(f.manager.focus(&mut f.comp.state, Some(focused)));
            assert!(f.manager.move_to_workspace(&mut f.comp.state, id_d, 1));
            assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
            f.manager.set_scroll(&mut f.comp.state, false);
            f.manager.set_scroll(&mut f.comp.state, true);
            let x = f.manager.geometry(focused).unwrap().loc.x;
            // The last column cannot leave the strip's end to be centered.
            let expected = if middle { left } else { 1280 - 24 - 600 };
            assert_eq!(x, expected, "{mode:?}, middle {middle}");
        }
    }
}

/// A swipe settles with the column before the gap and border of the view's
/// edge, on either side.
#[test]
fn strip_border_is_whole_where_a_swipe_settles() {
    // Four columns, so that the view can settle between the strip's ends.
    let (mut f, id_d, _client) = strip4();
    f.manager
        .set_strip_border(&mut f.comp.state, strip_border(8));
    // a 600, d 389, b 389, c 600: starts 0, 632, 1053, 1474.
    hover_view(&mut f, 0.0);
    let settle = |f: &mut ThreeFixture, units: f64| {
        assert!(f
            .manager
            .strip_swipe_begin(&mut f.comp.state, 1000, SwipeTuning::default()));
        f.manager.strip_swipe_update(&mut f.comp.state, units, 1010);
        f.manager.strip_swipe_end(&mut f.comp.state, 2000);
        f.manager.strip_offset()
    };
    // b's far edge: 1053 + 389 + 64 - 1296.
    assert_eq!(settle(&mut f, 180.0), 210.0);
    assert_eq!(f.manager.geometry(f.id_b).unwrap().loc.x + 389 + 24, 1280);
    // d's near edge.
    assert_eq!(settle(&mut f, 390.0), 632.0);
    assert_eq!(f.manager.geometry(id_d).unwrap().loc.x, 24);

    // At the start the second column shows whole but for its border and
    // gap, so a short swipe back to there does not focus it.
    let (mut f, columns) = bordered_strip();
    set_size_limits(&mut f, columns[1], (632, 0), (0, 0));
    assert_eq!(settle(&mut f, 10.0), 0.0);
    assert_eq!(f.manager.model().focused(), Some(columns[0]));
}

/// The insert hint and the drop keep to the columns and the gaps between
/// their borders, and edge scrolling stops at the strip's own end.
#[test]
fn strip_border_bounds_the_insert_hint_and_the_edge_scroll() {
    let mut f = strip3();
    f.manager
        .set_strip_border(&mut f.comp.state, strip_border(8));
    let id_a = f.id_a;
    start_strip_drag(&mut f, id_a);
    // Beside b's border and gap, over the middle of the next gap, and at
    // the top and the bottom of b.
    assert_eq!(insert_hint_at(&mut f, (658, 400)), (324, 56, 300, 720));
    assert_eq!(insert_hint_at(&mut f, (1200, 400)), (1122, 56, 300, 720));
    assert_eq!(insert_hint_at(&mut f, (956, 68)), (656, 56, 600, 150));
    assert_eq!(insert_hint_at(&mut f, (956, 770)), (656, 626, 600, 150));
    // b takes half the gap beside it: 642 is 2px into it.
    assert_eq!(insert_hint_at(&mut f, (642, 40)), (656, 56, 600, 150));
    insert_hint_at(&mut f, (1279, 400));
    for _ in 0..2_000 {
        f.manager.step_strip_view_with_pointer_dt(0.0, 0.05);
    }
    assert_eq!(f.manager.strip_offset(), 632.0);
    assert!(f.manager.cancel_strip_pointer(&mut f.comp.state));
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);

    // Between two stacked windows, about the middle of their gap (416).
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    start_strip_drag(&mut f, id_a);
    assert_eq!(insert_hint_at(&mut f, (956, 416)), (656, 266, 600, 300));
    assert!(f.manager.cancel_strip_pointer(&mut f.comp.state));
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);

    // The only window of a workspace: where its column would start.
    for id in [f.id_b, f.id_c] {
        assert!(f.manager.move_to_workspace(&mut f.comp.state, id, 1));
    }
    start_strip_drag(&mut f, id_a);
    assert_eq!(insert_hint_at(&mut f, (700, 400)), (24, 56, 300, 720));
}

/// Struts too large for the output shrink until the smallest window fits
/// between them with its border and gaps.
#[test]
fn strip_border_fits_between_struts_too_large_for_the_output() {
    let (mut f, columns) = bordered_strip();
    f.manager.set_strip_struts(
        &mut f.comp.state,
        tuna_compositor::windows::StripStruts {
            left: 1024,
            right: 1024,
            top: 1024,
            bottom: 1024,
        },
    );
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, F_KEYCODE]);
    let g = f.manager.geometry(columns[0]).unwrap();
    assert_eq!(
        (g.size.w, g.size.h),
        tuna_compositor::windows::MIN_WINDOW_SIZE
    );
}

/// Three 616px columns, left to right, in scroll mode with the first
/// focused, the view at `offset` (its end is 632) and `focus` installed.
fn hover_strip(offset: f64, focus: FocusPolicy) -> (ThreeFixture, [u64; 3]) {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    let mut columns = [f.id_a, f.id_b, f.id_c];
    columns.sort_by_key(|id| f.manager.geometry(*id).unwrap().loc.x);
    assert!(f.manager.focus(&mut f.comp.state, Some(columns[0])));
    hover_view(&mut f, offset);
    f.manager.set_focus_policy(focus);
    (f, columns)
}

/// Put the strip view at `offset` without moving focus, and draw it there:
/// the pointer hits what is drawn.
fn hover_view(f: &mut ThreeFixture, offset: f64) {
    let by = offset - f.manager.strip_offset();
    f.manager.scroll_strip_view(&mut f.comp.state, by);
    while f.manager.step_strip_view(1.0 / 60.0) {}
    assert_eq!(f.manager.strip_offset(), offset);
    assert_eq!(f.manager.strip_view(), offset);
}

fn hover(f: &mut ThreeFixture, x: f64, y: f64) {
    f.manager
        .pointer_motion(&mut f.comp.state, (x, y).into(), 1);
}

/// Focus and view, which a hover must change together or not at all.
fn hover_state(f: &ThreeFixture) -> (Option<u64>, f64) {
    (f.manager.model().focused(), f.manager.strip_offset())
}

// With the view at 100 the first column shows from -84 to 532, the second
// (548 to 1164) is whole, and the third (from 1180) needs a scroll to 632:
// 532 of the 1280px work area, 0.415625 of its width.
const HOVER_WHOLE: (f64, f64) = (800.0, 400.0);
const HOVER_CUT: (f64, f64) = (1230.0, 400.0);
/// In the gap above the columns, on no window.
const HOVER_GAP: (f64, f64) = (800.0, 40.0);

#[test]
fn strip_hover_never_focuses_in_click_mode() {
    let (mut f, columns) = hover_strip(100.0, policy(FocusMode::Click));
    f.manager.set_strip_hover_max_scroll(1.0);
    for (x, y) in [HOVER_WHOLE, HOVER_CUT, HOVER_GAP] {
        hover(&mut f, x, y);
        assert_eq!(hover_state(&f), (Some(columns[0]), 100.0));
    }
}

#[test]
fn strip_hover_at_zero_focuses_only_whole_columns() {
    let (mut f, columns) = hover_strip(100.0, policy(FocusMode::Sloppy));
    hover(&mut f, HOVER_WHOLE.0, HOVER_WHOLE.1);
    assert_eq!(hover_state(&f), (Some(columns[1]), 100.0));
    hover(&mut f, HOVER_CUT.0, HOVER_CUT.1);
    assert_eq!(hover_state(&f), (Some(columns[1]), 100.0));
    // A click is never limited.
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 2);
    assert_eq!(hover_state(&f), (Some(columns[2]), 632.0));
}

#[test]
fn strip_hover_limit_applies_live_on_the_next_entry() {
    let (mut f, columns) = hover_strip(100.0, policy(FocusMode::Sloppy));
    hover(&mut f, HOVER_CUT.0, HOVER_CUT.1);
    assert_eq!(hover_state(&f), (Some(columns[0]), 100.0));
    f.manager.set_strip_hover_max_scroll(1.0);
    f.manager.repick_pointer_window(&mut f.comp.state);
    assert_eq!(
        hover_state(&f),
        (Some(columns[0]), 100.0),
        "changing the limit moves nothing by itself"
    );
    hover(&mut f, HOVER_GAP.0, HOVER_GAP.1);
    hover(&mut f, HOVER_CUT.0, HOVER_CUT.1);
    assert_eq!(hover_state(&f), (Some(columns[2]), 632.0));
}

#[test]
fn strip_hover_limit_compares_the_scroll_with_the_work_area_width() {
    for (limit, focuses) in [
        (0.415, false),
        (0.416, true),
        (f64::NAN, false),
        (1.5, false),
    ] {
        let (mut f, columns) = hover_strip(100.0, policy(FocusMode::Sloppy));
        f.manager.set_strip_hover_max_scroll(limit);
        hover(&mut f, HOVER_CUT.0, HOVER_CUT.1);
        let expected = if focuses {
            (Some(columns[2]), 632.0)
        } else {
            (Some(columns[0]), 100.0)
        };
        assert_eq!(hover_state(&f), expected, "limit {limit}");
    }
}

#[test]
fn strip_hover_limit_measures_the_centering_modes_target() {
    // The second column is whole at 100, but centering it moves the view
    // to 316: 216 of 1280, 0.16875.
    for (limit, focuses) in [(0.0, false), (0.168, false), (0.169, true)] {
        let (mut f, columns) = hover_strip(0.0, policy(FocusMode::Sloppy));
        f.manager.set_strip_preferences(
            &mut f.comp.state,
            16,
            vec![0.5],
            tuna_compositor::windows::CenterFocusedColumn::Always,
        );
        hover_view(&mut f, 100.0);
        f.manager.set_strip_hover_max_scroll(limit);
        hover(&mut f, HOVER_WHOLE.0, HOVER_WHOLE.1);
        let expected = if focuses {
            (Some(columns[1]), 316.0)
        } else {
            (Some(columns[0]), 100.0)
        };
        assert_eq!(hover_state(&f), expected, "limit {limit}");
    }
}

#[test]
fn strip_view_scrolling_under_a_still_pointer_never_focuses() {
    let (mut f, columns) = hover_strip(0.0, policy(FocusMode::Sloppy));
    f.manager.set_strip_hover_max_scroll(1.0);
    hover(&mut f, 200.0, 400.0);
    hover_view(&mut f, 632.0);
    f.manager.repick_pointer_window(&mut f.comp.state);
    assert_eq!(hover_state(&f), (Some(columns[0]), 632.0));
    // A re-delivered motion that goes nowhere is no hover either.
    hover(&mut f, 200.0, 400.0);
    assert_eq!(hover_state(&f), (Some(columns[0]), 632.0));
    // The next real motion crosses into the column now beneath.
    hover(&mut f, 201.0, 400.0);
    assert_eq!(hover_state(&f), (Some(columns[1]), 632.0));
}

#[test]
fn strip_pointer_rest_respects_the_scroll_limit() {
    let (mut f, columns) = hover_strip(
        100.0,
        FocusPolicy {
            mode: FocusMode::Sloppy,
            ..FocusPolicy::default()
        },
    );
    let rest = |f: &mut ThreeFixture| {
        let due = f.manager.focus_deadline().expect("a rest check is queued");
        f.manager.run_focus_timers(&mut f.comp.state, due);
    };
    hover(&mut f, HOVER_CUT.0, HOVER_CUT.1);
    rest(&mut f);
    assert_eq!(hover_state(&f), (Some(columns[0]), 100.0));
    // The view moved the window from under the pointer before it rested.
    hover(&mut f, HOVER_WHOLE.0, HOVER_WHOLE.1);
    hover_view(&mut f, 632.0);
    rest(&mut f);
    assert_eq!(hover_state(&f), (Some(columns[0]), 632.0));
    hover_view(&mut f, 100.0);
    f.manager.set_strip_hover_max_scroll(0.416);
    hover(&mut f, HOVER_CUT.0, HOVER_CUT.1);
    assert_eq!(hover_state(&f), (Some(columns[0]), 100.0), "not yet rested");
    rest(&mut f);
    assert_eq!(hover_state(&f), (Some(columns[2]), 632.0));
}

#[test]
fn strip_sticky_focus_release_respects_the_scroll_limit_and_the_pointer() {
    let (mut f, columns) = hover_strip(100.0, policy(FocusMode::Sloppy));
    hover(&mut f, HOVER_CUT.0, HOVER_CUT.1);
    assert!(f.manager.focus(&mut f.comp.state, Some(columns[1])));
    hover(&mut f, HOVER_CUT.0, HOVER_CUT.1 + 60.0);
    assert_eq!(hover_state(&f), (Some(columns[1]), 100.0));
    // An activation scrolls another column under the still pointer: letting
    // go of sticky focus must not go back to the column entered before.
    f.manager.set_strip_hover_max_scroll(1.0);
    hover(&mut f, 200.0, 400.0);
    assert_eq!(hover_state(&f), (Some(columns[0]), 0.0));
    assert!(f.manager.focus(&mut f.comp.state, Some(columns[2])));
    assert_eq!(hover_state(&f), (Some(columns[2]), 632.0));
    while f.manager.step_strip_view(1.0 / 60.0) {}
    hover(&mut f, 200.0, 460.0);
    assert_eq!(hover_state(&f), (Some(columns[1]), 632.0));
}

#[test]
fn strip_mouse_mode_keeps_focus_over_gaps_and_swipes_hold_hover_focus() {
    let (mut f, columns) = hover_strip(0.0, policy(FocusMode::Mouse));
    hover(&mut f, HOVER_WHOLE.0, HOVER_WHOLE.1);
    assert_eq!(hover_state(&f), (Some(columns[1]), 0.0));
    hover(&mut f, HOVER_GAP.0, HOVER_GAP.1);
    assert_eq!(hover_state(&f), (Some(columns[1]), 0.0));
    assert!(f
        .manager
        .strip_swipe_begin(&mut f.comp.state, 1000, SwipeTuning::default()));
    hover(&mut f, 200.0, 400.0);
    assert_eq!(hover_state(&f), (Some(columns[1]), 0.0));
}

#[test]
fn strip_hover_on_a_modal_parent_is_limited_like_its_dialog() {
    let (mut f, columns) = hover_strip(0.0, policy(FocusMode::Click));
    let (dialog, _surface, _xdg, top) = map_strip_dialog(&mut f, "modal");
    let qh = f.queue_a.handle();
    let modal = f.client_a.dialogs.as_ref().unwrap();
    modal.get_xdg_dialog(&top, &qh, ()).set_modal();
    sync_three(&mut f);
    assert!(f.manager.resize_window(dialog, 200, 200));
    f.manager.reconcile(&mut f.comp.state);
    // Alpha's column cut at the left edge by 100 px, or 0.078125.
    assert_eq!(columns[0], f.id_a);
    assert!(f.manager.focus(&mut f.comp.state, Some(columns[1])));
    hover_view(&mut f, 100.0);
    f.manager.set_focus_policy(policy(FocusMode::Sloppy));
    assert_eq!(f.manager.window_at((20.0, 100.0).into()), Some(f.id_a));
    hover(&mut f, 20.0, 100.0);
    assert_eq!(hover_state(&f), (Some(columns[1]), 100.0));
    f.manager.set_strip_hover_max_scroll(0.08);
    hover(&mut f, HOVER_GAP.0, HOVER_GAP.1);
    hover(&mut f, 20.0, 100.0);
    assert_eq!(hover_state(&f), (Some(dialog), 0.0));
}

#[test]
fn super_t_without_shift_does_not_toggle() {
    let mut f = layout_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_b.keys.clear();

    // Bare Super+T is ordinary input: forwarded to the client (which is
    // also what disarms the Super-tap), and the session stays gnome.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, T_KEYCODE);
    assert_eq!(f.manager.session_mode(), SessionMode::Gnome);
    release(&mut f.manager, &mut f.comp, T_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.session_mode(), SessionMode::Gnome);
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Floating)
    );
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(
        f.client_b
            .keys
            .iter()
            .filter(|(key, _)| *key == T_KEYCODE)
            .copied()
            .collect::<Vec<_>>(),
        vec![(T_KEYCODE, true), (T_KEYCODE, false)],
        "unshifted T must reach the client whole, got: {:?}",
        f.client_b.keys
    );
}

/// Three mapped windows ("alpha", "beta", "gamma") on a 1280x800
/// output with a reconciled manager, for strip chord tests.
struct ThreeFixture {
    comp: TestCompositor,
    manager: WindowManager,
    conn_a: Connection,
    queue_a: EventQueue<Client>,
    client_a: Client,
    conn_b: Connection,
    queue_b: EventQueue<Client>,
    client_b: Client,
    conn_c: Connection,
    queue_c: EventQueue<Client>,
    client_c: Client,
    id_a: u64,
    id_b: u64,
    id_c: u64,
    /// When `client_resize` last pressed.
    press_time: u32,
}

fn three_windows() -> ThreeFixture {
    let mut f = layout_windows();
    let (conn_c, mut queue_c, mut client_c) = connect(&mut f.comp);
    map_toplevel(&mut f.comp, &conn_c, &mut queue_c, &mut client_c, "gamma");
    f.manager.reconcile(&mut f.comp.state);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    sync_client(&mut f.comp, &conn_c, &mut queue_c, &mut client_c);
    let id_c = f
        .manager
        .model()
        .windows()
        .find(|w| w.title == "gamma")
        .unwrap()
        .id;
    let Fixture {
        comp,
        manager,
        conn_a,
        queue_a,
        client_a,
        conn_b,
        queue_b,
        client_b,
        id_a,
        id_b,
    } = f;
    ThreeFixture {
        comp,
        manager,
        conn_a,
        queue_a,
        client_a,
        conn_b,
        queue_b,
        client_b,
        conn_c,
        queue_c,
        client_c,
        id_a,
        id_b,
        id_c,
        press_time: 0,
    }
}

fn sync_three(f: &mut ThreeFixture) {
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    sync_client(&mut f.comp, &f.conn_c, &mut f.queue_c, &mut f.client_c);
}

fn clear_three(f: &mut ThreeFixture) {
    f.client_a.keys.clear();
    f.client_b.keys.clear();
    f.client_c.keys.clear();
}

/// Column x positions of alpha/beta/gamma along the strip (screen x
/// plus the view offset, less the 16px start gap): the order focus
/// motion must never disturb, whatever the view follows.
fn column_xs(f: &ThreeFixture) -> (i32, i32, i32) {
    let along = |id| f.manager.geometry(id).unwrap().loc.x + f.manager.strip_offset() as i32 - 16;
    (along(f.id_a), along(f.id_b), along(f.id_c))
}

/// Column x positions of alpha/beta/gamma on screen: where the view
/// puts them.
fn screen_xs(f: &ThreeFixture) -> (i32, i32, i32) {
    (
        f.manager.geometry(f.id_a).unwrap().loc.x,
        f.manager.geometry(f.id_b).unwrap().loc.x,
        f.manager.geometry(f.id_c).unwrap().loc.x,
    )
}

/// No arrow press reached any client: chord presses are consumed and
/// only releases (plus bare modifiers) are observed.
fn assert_no_arrow_press(f: &ThreeFixture) {
    for (name, client) in [
        ("alpha", &f.client_a),
        ("beta", &f.client_b),
        ("gamma", &f.client_c),
    ] {
        assert!(
            !client.keys.iter().any(|(key, pressed)| [
                ARROW_UP_KEYCODE,
                ARROW_DOWN_KEYCODE,
                ARROW_LEFT_KEYCODE,
                ARROW_RIGHT_KEYCODE
            ]
            .contains(key)
                && *pressed),
            "{name} observed a consumed arrow press: {:?}",
            client.keys
        );
    }
}

#[test]
fn scroll_arrow_focus_moves_and_clamps_without_reordering() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert_eq!(f.manager.session_mode(), SessionMode::Scroll);
    // Columns step 632px: alpha 0, beta 632, gamma 1264.
    assert_eq!(column_xs(&f), (0, 632, 1264));
    // Focusing in scroll mode never reorders the strip, so starting
    // from the leftmost column keeps the order above.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    sync_three(&mut f);
    clear_three(&mut f);

    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, ARROW_RIGHT_KEYCODE);
    assert_eq!(f.manager.strip_selected(), Some(f.id_b));
    release(&mut f.manager, &mut f.comp, ARROW_RIGHT_KEYCODE);
    press(&mut f.manager, &mut f.comp, ARROW_RIGHT_KEYCODE);
    assert_eq!(f.manager.strip_selected(), Some(f.id_c));
    release(&mut f.manager, &mut f.comp, ARROW_RIGHT_KEYCODE);
    // Clamped at the end: a third step right stays put.
    press(&mut f.manager, &mut f.comp, ARROW_RIGHT_KEYCODE);
    assert_eq!(f.manager.strip_selected(), Some(f.id_c));
    release(&mut f.manager, &mut f.comp, ARROW_RIGHT_KEYCODE);
    press(&mut f.manager, &mut f.comp, ARROW_LEFT_KEYCODE);
    assert_eq!(f.manager.strip_selected(), Some(f.id_b));
    release(&mut f.manager, &mut f.comp, ARROW_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, ARROW_LEFT_KEYCODE);
    assert_eq!(f.manager.strip_selected(), Some(f.id_a));
    release(&mut f.manager, &mut f.comp, ARROW_LEFT_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));

    // Focus motion never reorders columns.
    assert_eq!(column_xs(&f), (0, 632, 1264));

    sync_three(&mut f);
    assert_no_arrow_press(&f);
    // Releases still reach clients so modifiers never stick.
    for keycode in [ARROW_RIGHT_KEYCODE, ARROW_LEFT_KEYCODE] {
        assert!(
            [&f.client_a, &f.client_b, &f.client_c]
                .iter()
                .any(|c| c.keys.contains(&(keycode, false))),
            "arrow release {keycode} must still reach a client",
        );
    }
}

/// Press and release `keycode`, other keys staying as they are.
fn tap3(f: &mut ThreeFixture, keycode: u32) {
    press(&mut f.manager, &mut f.comp, keycode);
    release(&mut f.manager, &mut f.comp, keycode);
}

/// The strip as the control protocol reports it: each column's windows and
/// width, and the focused column.
fn reported_strip(f: &ThreeFixture) -> (Vec<(Vec<u64>, u32)>, Option<u32>) {
    let strip = f.manager.strip_layout_info(&f.comp.state).unwrap();
    assert!(strip.is_valid());
    assert_eq!(
        strip.workspace,
        u64::from(f.manager.model().active_workspace())
    );
    let columns = strip.columns.into_iter().map(|c| (c.windows, c.width));
    (columns.collect(), strip.focused_column)
}

/// The control protocol's strip actions (#2014), read back through its
/// strip layout.
#[test]
fn strip_protocol_actions_focus_move_and_resize_columns() {
    use tuna_shell_control::StripAction::{
        FocusColumnLeft, FocusColumnRight, MoveColumnLeft, MoveColumnRight, SetColumnWidth,
    };
    let mut f = three_windows();
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);

    // Outside scroll mode there is no strip, and nothing acts on one.
    assert!(f.manager.focus(&mut f.comp.state, Some(c)));
    assert_eq!(f.manager.strip_layout_info(&f.comp.state), None);
    for action in [
        FocusColumnLeft,
        MoveColumnLeft,
        SetColumnWidth { width: 700 },
    ] {
        assert!(!f.manager.strip_action(&mut f.comp.state, action));
    }
    assert_eq!(f.manager.model().focused(), Some(c));

    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    let lone = |ids: [u64; 3]| ids.map(|id| (vec![id], 616)).to_vec();
    assert_eq!(reported_strip(&f), (lone([a, b, c]), Some(0)));

    // Focus moves at once, without Super's release, and stops at the ends,
    // where the action answers that nothing changed.
    for (action, changed, column, focused) in [
        (FocusColumnRight, true, 1, b),
        (FocusColumnRight, true, 2, c),
        (FocusColumnRight, false, 2, c),
        (FocusColumnLeft, true, 1, b),
        (FocusColumnLeft, true, 0, a),
        (FocusColumnLeft, false, 0, a),
    ] {
        assert_eq!(
            f.manager.strip_action(&mut f.comp.state, action),
            changed,
            "{action:?} to column {column}"
        );
        assert_eq!(reported_strip(&f), (lone([a, b, c]), Some(column)));
        assert_eq!(f.manager.model().focused(), Some(focused));
    }

    // The focused column moves and keeps the focus.
    for (action, changed, order, column) in [
        (MoveColumnLeft, false, [a, b, c], 0),
        (MoveColumnRight, true, [b, a, c], 1),
        (MoveColumnRight, true, [b, c, a], 2),
        (MoveColumnRight, false, [b, c, a], 2),
        (MoveColumnLeft, true, [b, a, c], 1),
    ] {
        assert_eq!(
            f.manager.strip_action(&mut f.comp.state, action),
            changed,
            "{action:?} to column {column}"
        );
        assert_eq!(reported_strip(&f), (lone(order), Some(column)));
        assert_eq!(f.manager.model().focused(), Some(a));
    }

    // Widths clamp to 120px and to the work area less a gap on each side.
    // Asking for the width a column has, or for more than it can take twice,
    // changes nothing.
    for (asked, changed, width) in [
        (616, false, 616),
        (700, true, 700),
        (700, false, 700),
        (1, true, 120),
        (u32::MAX, true, 1248),
        (2000, false, 1248),
        (640, true, 640),
    ] {
        let action = SetColumnWidth { width: asked };
        assert_eq!(
            f.manager.strip_action(&mut f.comp.state, action),
            changed,
            "{action:?}"
        );
        let columns = vec![(vec![b], 616), (vec![a], width), (vec![c], 616)];
        assert_eq!(reported_strip(&f), (columns, Some(1)));
        assert_eq!(f.manager.geometry(a).unwrap().size.w, width as i32);
    }
}

/// A strip action while Super is held ends the navigation first, as other
/// chords do, and a shared column is reported and moved whole.
#[test]
fn strip_protocol_actions_commit_a_navigation_and_carry_shared_columns() {
    use tuna_shell_control::StripAction::{FocusColumnLeft, MoveColumnRight};
    let mut f = three_windows();
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    // Super+I takes beta into alpha's column.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, I_KEYCODE);
    release(&mut f.manager, &mut f.comp, I_KEYCODE);
    let columns = vec![(vec![a, b], 616), (vec![c], 616)];
    assert_eq!(reported_strip(&f), (columns, Some(0)));

    // Selected with Super held, gamma is not focused yet.
    press(&mut f.manager, &mut f.comp, ARROW_RIGHT_KEYCODE);
    release(&mut f.manager, &mut f.comp, ARROW_RIGHT_KEYCODE);
    assert_eq!(f.manager.strip_selected(), Some(c));
    assert_eq!(reported_strip(&f).1, Some(0));
    assert!(f.manager.strip_action(&mut f.comp.state, FocusColumnLeft));
    assert_eq!(f.manager.model().focused(), Some(a));

    assert!(f.manager.strip_action(&mut f.comp.state, MoveColumnRight));
    let columns = vec![(vec![c], 616), (vec![a, b], 616)];
    assert_eq!(reported_strip(&f), (columns, Some(1)));
    // Super's release leaves the focus where the action put it.
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(a));
}

/// PaperWM's navigation: while Super is held the arrows only move the
/// selection, and the keyboard stays with the window it started on.
/// Releasing Super focuses the selected window; Escape goes back.
#[test]
fn strip_navigation_commits_on_super_release_and_escape_cancels() {
    let keyboard_focus = |f: &ThreeFixture| {
        let surface = f.comp.test_seat().get_keyboard().unwrap().current_focus();
        [f.id_a, f.id_b, f.id_c]
            .into_iter()
            .find(|id| surface.is_some() && f.manager.surface_of(*id) == surface)
    };
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    sync_three(&mut f);
    clear_three(&mut f);

    // Two steps right select gamma and scroll to it; alpha keeps focus.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    tap3(&mut f, ARROW_RIGHT_KEYCODE);
    assert_eq!(f.manager.strip_selected(), Some(f.id_b));
    tap3(&mut f, ARROW_RIGHT_KEYCODE);
    assert_eq!(f.manager.strip_selected(), Some(f.id_c));
    assert_eq!(f.manager.strip_offset(), 632.0);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    assert_eq!(keyboard_focus(&f), Some(f.id_a));
    // A tick leaves it so.
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.strip_selected(), Some(f.id_c));
    assert_eq!(f.manager.model().focused(), Some(f.id_a));

    // Escape: alpha again, in view, and no client hears the Escape.
    tap3(&mut f, ESCAPE_KEYCODE);
    assert_eq!(f.manager.strip_selected(), Some(f.id_a));
    assert_eq!(f.manager.strip_offset(), 0.0);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    assert_eq!(keyboard_focus(&f), Some(f.id_a));
    sync_three(&mut f);
    for client in [&f.client_a, &f.client_b, &f.client_c] {
        assert!(!client.keys.iter().any(|(key, _)| *key == ESCAPE_KEYCODE));
    }

    // Releasing Super commits.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    tap3(&mut f, ARROW_RIGHT_KEYCODE);
    tap3(&mut f, ARROW_RIGHT_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(f.id_c));
    assert_eq!(keyboard_focus(&f), Some(f.id_c));
    assert_eq!(f.manager.strip_offset(), 632.0);

    // With nothing to cancel, Escape is the client's.
    clear_three(&mut f);
    tap3(&mut f, ESCAPE_KEYCODE);
    sync_three(&mut f);
    assert!(f.client_c.keys.contains(&(ESCAPE_KEYCODE, true)));
}

/// Up and Down inside a shared, tabbed column: the selected tab shows,
/// and Escape brings the first one back.
#[test]
fn strip_navigation_previews_tabs_and_columns_remember_the_selection() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, W_KEYCODE]);
    assert_eq!(f.manager.tab_hidden_ids(), vec![f.id_b]);

    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    tap3(&mut f, ARROW_DOWN_KEYCODE);
    assert_eq!(f.manager.tab_hidden_ids(), vec![f.id_a]);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    // Away and back selects the tab that was selected last.
    tap3(&mut f, ARROW_RIGHT_KEYCODE);
    assert_eq!(f.manager.strip_selected(), Some(f.id_c));
    tap3(&mut f, ARROW_LEFT_KEYCODE);
    assert_eq!(f.manager.strip_selected(), Some(f.id_b));
    tap3(&mut f, ESCAPE_KEYCODE);
    assert_eq!(f.manager.tab_hidden_ids(), vec![f.id_b]);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));

    tap3(&mut f, ARROW_DOWN_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    assert_eq!(f.manager.tab_hidden_ids(), vec![f.id_a]);
}

/// Another chord acts on the selected window, so it commits first; a
/// window closing elsewhere leaves the navigation alone; and a Super
/// release the manager never routed (the lock took it) still commits.
#[test]
fn strip_navigation_commits_before_other_chords_and_survives_a_close() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_a));

    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    tap3(&mut f, ARROW_RIGHT_KEYCODE);
    let width = f.manager.geometry(f.id_b).unwrap().size.w;
    tap3(&mut f, EQUAL_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    assert!(f.manager.geometry(f.id_b).unwrap().size.w > width);

    // Beta is focused now; gamma is selected when alpha closes.
    tap3(&mut f, ARROW_RIGHT_KEYCODE);
    f.client_a.toplevel.as_ref().unwrap().destroy();
    f.client_a.xdg_surface.as_ref().unwrap().destroy();
    f.client_a.surface.as_ref().unwrap().destroy();
    sync_three(&mut f);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.geometry(f.id_a).is_none());
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    assert_eq!(f.manager.strip_selected(), Some(f.id_c));

    f.manager.note_modifiers(&ManagerInput::Key {
        keycode: SUPER_LEFT_KEYCODE,
        pressed: false,
        time: 5000,
    });
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.model().focused(), Some(f.id_c));
}

/// Three columns in scroll mode, alpha focused, with Super held.
fn navigating() -> ThreeFixture {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    f
}

/// The minimap (#2010): there from the first step with Super held, and
/// following every further one; gone on commit, cancel, lock and overview.
#[test]
fn strip_minimap_shows_only_during_a_strip_navigation() {
    let mut f = navigating();
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);
    let shown = |f: &ThreeFixture| f.manager.strip_minimap(&f.comp.state);
    // Super alone shows nothing.
    assert_eq!(shown(&f), None);
    for (selected, view) in [(1, (0, 669)), (2, (331, 1000))] {
        tap3(&mut f, ARROW_RIGHT_KEYCODE);
        let map = shown(&f).unwrap();
        assert!(map.is_valid(), "{map:?}");
        assert_eq!(Some(map.view), f.manager.strip_view_position(&f.comp.state));
        assert_eq!(map.view.focused, Some(selected));
        assert_eq!((map.view.start, map.view.end), view);
        let columns: Vec<_> = map
            .columns
            .iter()
            .map(|column| (column.start, column.end, column.windows.clone()))
            .collect();
        assert_eq!(
            columns,
            [(8, 331, vec![a]), (339, 661, vec![b]), (669, 992, vec![c])]
        );
    }
    // Back on the first column it stays, until Super's release.
    tap3(&mut f, ARROW_LEFT_KEYCODE);
    tap3(&mut f, ARROW_LEFT_KEYCODE);
    assert_eq!(shown(&f).unwrap().view.focused, Some(0));
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(shown(&f), None);

    let mut f = navigating();
    tap3(&mut f, ARROW_RIGHT_KEYCODE);
    assert!(shown(&f).is_some());
    tap3(&mut f, ESCAPE_KEYCODE);
    assert_eq!(shown(&f), None);

    for hide in [
        WindowManager::set_session_locked as fn(&mut WindowManager),
        |manager| manager.set_overview_open(true),
    ] {
        let mut f = navigating();
        tap3(&mut f, ARROW_RIGHT_KEYCODE);
        assert!(shown(&f).is_some());
        hide(&mut f.manager);
        assert_eq!(shown(&f), None);
    }

    // The panel wheel commits at once.
    let mut f = navigating();
    assert!(f.manager.focus_strip_column(&mut f.comp.state, 1));
    assert_eq!(shown(&f), None);
}

/// Columns shared by several windows list them, and a lone column has no
/// minimap.
#[test]
fn strip_minimap_lists_a_shared_columns_windows_from_two_columns_on() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    let navigate = |f: &mut ThreeFixture| {
        press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
        tap3(f, ARROW_DOWN_KEYCODE);
        assert_eq!(f.manager.strip_selected(), Some(f.id_b));
        let map = f.manager.strip_minimap(&f.comp.state);
        tap3(f, ESCAPE_KEYCODE);
        release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
        map.map(|map| map.columns.into_iter().map(|c| c.windows).collect())
    };
    let shared = vec![f.id_a, f.id_b];
    assert_eq!(navigate(&mut f), Some(vec![shared, vec![f.id_c]]));
    assert!(f.manager.move_to_workspace(&mut f.comp.state, f.id_c, 1));
    assert_eq!(navigate(&mut f), None);
}

/// Super+Ctrl+wheel moves the selected column, sideways or to another
/// workspace, not the one the navigation began on.
#[test]
fn strip_navigation_commits_before_a_wheel_moves_the_column() {
    let mut f = navigating();
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);
    tap3(&mut f, ARROW_RIGHT_KEYCODE);
    press(&mut f.manager, &mut f.comp, CTRL_LEFT_KEYCODE);
    axis(&mut f.manager, &mut f.comp, 120.0, 0.0);
    assert_eq!(strip_order(&f), [a, c, b]);
    assert_eq!(f.manager.model().focused(), Some(b));
    release(&mut f.manager, &mut f.comp, CTRL_LEFT_KEYCODE);

    tap3(&mut f, ARROW_LEFT_KEYCODE);
    assert_eq!(f.manager.strip_selected(), Some(c));
    press(&mut f.manager, &mut f.comp, CTRL_LEFT_KEYCODE);
    axis(&mut f.manager, &mut f.comp, 0.0, 120.0);
    let workspaces = [a, b, c].map(|id| f.manager.model().window(id).unwrap().workspace);
    assert_eq!(workspaces, [0, 0, 1]);
    assert_eq!(f.manager.model().focused(), Some(c));
}

/// Committing leaves the view where the selection put it, both on another
/// window and back on the one the navigation began on.
#[test]
fn strip_navigation_commit_keeps_the_previewed_view() {
    let mut f = navigating();
    for keycode in [ARROW_RIGHT_KEYCODE, ARROW_RIGHT_KEYCODE, ARROW_LEFT_KEYCODE] {
        tap3(&mut f, keycode);
    }
    assert_eq!(f.manager.strip_selected(), Some(f.id_b));
    assert_eq!(f.manager.strip_offset(), 632.0);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    assert_eq!(f.manager.strip_offset(), 632.0);

    // Beta to alpha and back: whole in view at the strip's start too.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    tap3(&mut f, ARROW_LEFT_KEYCODE);
    tap3(&mut f, ARROW_RIGHT_KEYCODE);
    assert_eq!(f.manager.strip_offset(), 0.0);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    assert_eq!(f.manager.strip_offset(), 0.0);
}

/// An open switcher owns Super's release and Escape: a wheel step under it
/// starts no navigation, and a switcher chord ends one under way.
#[test]
fn strip_navigation_leaves_super_release_and_escape_to_an_open_switcher() {
    for (keycode, action) in [
        (SUPER_LEFT_KEYCODE, SwitcherAction::Commit),
        (ESCAPE_KEYCODE, SwitcherAction::Cancel),
    ] {
        let mut f = navigating();
        tap3(&mut f, TAB_KEYCODE);
        assert_eq!(
            f.manager.take_switcher_queue(),
            vec![SwitcherAction::Step { forward: true }]
        );
        axis(&mut f.manager, &mut f.comp, 120.0, 0.0);
        assert_eq!(f.manager.model().focused(), Some(f.id_b));
        if keycode == ESCAPE_KEYCODE {
            press(&mut f.manager, &mut f.comp, keycode);
        } else {
            release(&mut f.manager, &mut f.comp, keycode);
        }
        assert_eq!(f.manager.take_switcher_queue(), vec![action]);
    }

    // The shell may bind a switcher to a navigation key.
    let mut f = navigating();
    f.manager
        .set_switcher_keys(vec![tuna_shell_control::SwitcherKey {
            kind: tuna_shell_control::SwitcherKeyKind::Applications,
            keysym: 0xff53, // Right
            mods: tuna_shell_control::MOD_LOGO,
        }]);
    axis(&mut f.manager, &mut f.comp, 120.0, 0.0);
    assert_eq!(f.manager.strip_selected(), Some(f.id_b));
    tap3(&mut f, ARROW_RIGHT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(
        f.manager.take_switcher_queue(),
        vec![
            SwitcherAction::Step { forward: true },
            SwitcherAction::Commit
        ]
    );
}

/// A selected window that is minimized or leaves the workspace is dropped
/// for the one selected before it, or the starting window.
#[test]
fn strip_navigation_drops_a_selected_window_that_goes_away() {
    // Minimized: back to alpha, in view, and beta stays minimized.
    let mut f = navigating();
    tap3(&mut f, ARROW_RIGHT_KEYCODE);
    assert!(f.manager.minimize(&mut f.comp.state, f.id_b));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.strip_selected(), Some(f.id_a));
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    assert!(f.manager.is_minimized(f.id_b));

    // Choosing the column of a window already minimized restores it, as
    // focusing it does.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    tap3(&mut f, ARROW_RIGHT_KEYCODE);
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.strip_selected(), Some(f.id_b));
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    assert!(!f.manager.is_minimized(f.id_b));

    // The one selected before it comes first.
    let mut f = navigating();
    tap3(&mut f, ARROW_RIGHT_KEYCODE);
    tap3(&mut f, ARROW_RIGHT_KEYCODE);
    assert!(f.manager.minimize(&mut f.comp.state, f.id_c));
    assert_eq!(f.manager.strip_selected(), Some(f.id_b));

    // Moved to another workspace, with and without a tick before the
    // release.
    for tick in [true, false] {
        let mut f = navigating();
        tap3(&mut f, ARROW_RIGHT_KEYCODE);
        tap3(&mut f, ARROW_RIGHT_KEYCODE);
        tap3(&mut f, ARROW_RIGHT_KEYCODE);
        assert!(f.manager.move_to_workspace(&mut f.comp.state, f.id_b, 1));
        assert!(f.manager.move_to_workspace(&mut f.comp.state, f.id_c, 1));
        if tick {
            f.manager.reconcile(&mut f.comp.state);
        }
        assert_eq!(f.manager.strip_selected(), Some(f.id_a));
        release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
        assert_eq!(f.manager.model().focused(), Some(f.id_a));
        assert_eq!(f.manager.strip_offset(), 0.0);
    }
}

/// When the starting window is minimized or leaves the workspace, focus
/// goes to the selected window, not to the top of the stack.
#[test]
fn strip_navigation_focuses_the_selection_when_the_starting_window_goes_away() {
    for minimize in [true, false] {
        let mut f = navigating();
        tap3(&mut f, ARROW_RIGHT_KEYCODE);
        if minimize {
            assert!(f.manager.minimize(&mut f.comp.state, f.id_a));
        } else {
            assert!(f.manager.move_to_workspace(&mut f.comp.state, f.id_a, 1));
        }
        assert_eq!(f.manager.model().focused(), Some(f.id_b));
        f.manager.reconcile(&mut f.comp.state);
        release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
        assert_eq!(f.manager.model().focused(), Some(f.id_b));
    }
}

/// Beta selected from alpha, with the view drawn where it settles: the
/// stylus and the pointer hit what is drawn.
fn beta_selected() -> ThreeFixture {
    let mut f = navigating();
    tap3(&mut f, ARROW_RIGHT_KEYCODE);
    while f.manager.step_strip_view(1.0 / 60.0) {}
    assert_eq!(f.manager.strip_selected(), Some(f.id_b));
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    assert_eq!(f.manager.window_at((200.0, 400.0).into()), Some(f.id_a));
    f
}

/// A stylus tip going down at `pos`, or one of its other presses.
fn stylus_events(pos: (f64, f64)) -> [TabletEvent; 3] {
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
    [
        TabletEvent::Tip {
            tablet: tablet.clone(),
            tool: tool.clone(),
            down: true,
            pos: pos.into(),
            time: 5000,
        },
        TabletEvent::Button {
            tablet,
            tool,
            button: 0x14b, // BTN_STYLUS
            pressed: true,
            time: 5000,
        },
        TabletEvent::PadButton {
            pad: TabletPadDescriptor {
                name: "pad".into(),
                syspath: None,
                buttons: 1,
                groups: Vec::new(),
            },
            button: 0,
            pressed: true,
            mode: None,
            time: 5000,
        },
    ]
}

/// A stylus or pad press ends a navigation as a click does: Super's
/// release must not take the focus from what was tapped.
#[test]
fn strip_navigation_commits_on_a_stylus_or_pad_press() {
    // The tip on the starting window keeps the focus there.
    let mut f = beta_selected();
    let [tip, button, pad] = stylus_events((200.0, 400.0));
    // Under the lock only the lock surface hears the stylus.
    let lock = f.manager.surface_of(f.id_c).unwrap();
    f.manager
        .tablet_input(&mut f.comp.state, tip.clone(), Some(&lock));
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    assert_eq!(f.manager.strip_selected(), Some(f.id_b));
    f.manager.tablet_input(&mut f.comp.state, tip, None);
    assert_eq!(f.manager.strip_selected(), Some(f.id_a));
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));

    // The other buttons focus nothing themselves; they act with the
    // selected window focused.
    for event in [button, pad] {
        let mut f = beta_selected();
        f.manager.tablet_input(&mut f.comp.state, event, None);
        assert_eq!(f.manager.model().focused(), Some(f.id_b));
    }

    // A panel menu tapped with the stylus keeps the keyboard.
    let mut f = beta_selected();
    let (_conn, _queue, _client, _surface, _layer) =
        shell_layer(&mut f.comp, "tuna-panel", KeyboardInteractivity::OnDemand);
    let [tip, ..] = stylus_events((200.0, 100.0));
    f.manager.tablet_input(&mut f.comp.state, tip, None);
    let keyboard = f.comp.test_seat().get_keyboard().unwrap();
    let held = keyboard.current_focus();
    assert!(held.is_some());
    assert!([f.id_a, f.id_b, f.id_c]
        .into_iter()
        .all(|id| f.manager.surface_of(id) != held));
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(keyboard.current_focus(), held);
}

/// Activating or hovering the window a navigation began on ends it there,
/// in view, as focus moving to any other window does.
#[test]
fn strip_navigation_ends_when_the_starting_window_is_chosen_again() {
    // Activated: the shell, or the application's own xdg-activation.
    let mut f = navigating();
    tap3(&mut f, ARROW_RIGHT_KEYCODE);
    tap3(&mut f, ARROW_RIGHT_KEYCODE);
    assert_eq!(f.manager.strip_offset(), 632.0);
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    assert_eq!(f.manager.strip_selected(), Some(f.id_a));
    assert_eq!(f.manager.strip_offset(), 0.0);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));

    // Hovered, where focus follows the pointer.
    for mode in [FocusMode::Sloppy, FocusMode::Mouse] {
        let mut f = beta_selected();
        f.manager.set_focus_policy(policy(mode));
        hover(&mut f, 200.0, 400.0);
        assert_eq!(f.manager.strip_selected(), Some(f.id_a));
        release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
        assert_eq!(f.manager.model().focused(), Some(f.id_a));
    }
}

#[test]
fn scroll_shift_arrow_moves_focused_slot() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    sync_three(&mut f);
    clear_three(&mut f);

    // Super+Shift+Right swaps beta one slot right: gamma takes 632,
    // beta takes 1264, and focus follows beta.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, ARROW_RIGHT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    assert_eq!(column_xs(&f), (0, 1264, 632));
    release(&mut f.manager, &mut f.comp, ARROW_RIGHT_KEYCODE);
    for id in [f.id_a, f.id_b, f.id_c] {
        let geo = f.manager.geometry(id).unwrap();
        assert_eq!((geo.loc.y, geo.size.w, geo.size.h), (48, 616, 736));
        assert_eq!(f.manager.window_layout(id), Some(WindowLayout::Strip));
    }

    // Super+Shift+Left reverses the swap exactly.
    press(&mut f.manager, &mut f.comp, ARROW_LEFT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    assert_eq!(column_xs(&f), (0, 632, 1264));
    release(&mut f.manager, &mut f.comp, ARROW_LEFT_KEYCODE);

    // End-clamped moves are no-ops keeping geometry.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    press(&mut f.manager, &mut f.comp, ARROW_LEFT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    assert_eq!(column_xs(&f), (0, 632, 1264));
    release(&mut f.manager, &mut f.comp, ARROW_LEFT_KEYCODE);
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_c)));
    press(&mut f.manager, &mut f.comp, ARROW_RIGHT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(f.id_c));
    assert_eq!(column_xs(&f), (0, 632, 1264));
    release(&mut f.manager, &mut f.comp, ARROW_RIGHT_KEYCODE);
    release(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);

    sync_three(&mut f);
    assert_no_arrow_press(&f);
}

/// Super+Ctrl+Left/Right move the focused column with any number of
/// monitors; Super+Shift+arrows are to focus monitors (#2005).
#[test]
fn super_ctrl_arrows_move_the_focused_column() {
    fn move_right_and_back(f: &mut ThreeFixture) {
        chord3(
            f,
            &[SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, ARROW_RIGHT_KEYCODE],
        );
        assert_eq!(f.manager.model().focused(), Some(f.id_b));
        assert_eq!(column_xs(f), (0, 1264, 632));
        chord3(
            f,
            &[SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, ARROW_LEFT_KEYCODE],
        );
        assert_eq!(f.manager.model().focused(), Some(f.id_b));
        assert_eq!(column_xs(f), (0, 632, 1264));
    }

    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    sync_three(&mut f);
    clear_three(&mut f);
    assert_eq!(column_xs(&f), (0, 632, 1264));
    move_right_and_back(&mut f);

    f.comp.state.add_output("secondary", None, 1024, 768);
    f.manager.reapply_derived_layouts(&mut f.comp.state);
    move_right_and_back(&mut f);

    sync_three(&mut f);
    assert_no_arrow_press(&f);
}

#[test]
fn gnome_shift_arrows_still_tile_and_consume() {
    let mut f = layout_windows();
    assert_eq!(f.manager.session_mode(), SessionMode::Gnome);
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_b.keys.clear();

    // Shift is ignored by the gnome arrow chords (as today): a
    // shifted Left tiles left exactly like the bare chord.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, ARROW_LEFT_KEYCODE);
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Tiled(TileSide::Left))
    );
    release(&mut f.manager, &mut f.comp, ARROW_LEFT_KEYCODE);
    release(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    // Back to floating, then the bare chord tiles left too.
    press(&mut f.manager, &mut f.comp, ARROW_DOWN_KEYCODE);
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Floating)
    );
    release(&mut f.manager, &mut f.comp, ARROW_DOWN_KEYCODE);
    press(&mut f.manager, &mut f.comp, ARROW_LEFT_KEYCODE);
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Tiled(TileSide::Left))
    );
    release(&mut f.manager, &mut f.comp, ARROW_LEFT_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.session_mode(), SessionMode::Gnome);

    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert!(
        !f.client_b.keys.iter().any(|(key, pressed)| [
            ARROW_UP_KEYCODE,
            ARROW_DOWN_KEYCODE,
            ARROW_LEFT_KEYCODE,
            ARROW_RIGHT_KEYCODE
        ]
        .contains(key)
            && *pressed),
        "arrow presses must be consumed, got: {:?}",
        f.client_b.keys
    );
}

#[test]
fn scroll_up_down_stay_columns_in_scroll() {
    let mut f = layout_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_b.keys.clear();
    f.client_b.configure_sizes.clear();
    f.client_b.configure_states.clear();

    let original = f.manager.geometry(f.id_b).unwrap();
    // Super+Up makes the column full width without leaving the strip.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, ARROW_UP_KEYCODE);
    assert_eq!(f.manager.window_layout(f.id_b), Some(WindowLayout::Strip));
    let col = f.manager.geometry(f.id_b).unwrap();
    assert_eq!((col.loc.x, col.loc.y), (16, 48));
    assert_eq!((col.size.w, col.size.h), (1248, 736));
    assert!(f.manager.is_maximized(f.id_b));
    release(&mut f.manager, &mut f.comp, ARROW_UP_KEYCODE);
    // Super+Down clears maximize but does not restore floating geometry.
    press(&mut f.manager, &mut f.comp, ARROW_DOWN_KEYCODE);
    assert_eq!(f.manager.window_layout(f.id_b), Some(WindowLayout::Strip));
    let restored = f.manager.geometry(f.id_b).unwrap();
    assert_eq!(restored.size, original.size);
    assert_eq!(restored.loc.y, original.loc.y);
    assert!(!f.manager.is_maximized(f.id_b));
    release(&mut f.manager, &mut f.comp, ARROW_DOWN_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);

    // The restored column no longer advertises the maximized state.
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.configure_sizes.last() == Some(&(original.size.w, original.size.h))
    });
    let states = f
        .client_b
        .configure_states
        .last()
        .expect("strip configure must advertise state");
    assert!(
        !has_state(states, 1) && !has_state(states, 2),
        "scroll column advertised a managed state: {states:?}"
    );
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert!(
        !f.client_b
            .keys
            .iter()
            .any(|(key, pressed)| [ARROW_UP_KEYCODE, ARROW_DOWN_KEYCODE].contains(key) && *pressed),
        "arrow presses must be consumed, got: {:?}",
        f.client_b.keys
    );
}

/// One scroll straight into the manager (no backend): the axis unit is
/// whatever the backend reported (value120 for a wheel, else pixels).
fn scroll(
    manager: &mut WindowManager,
    comp: &mut TestCompositor,
    source: ScrollSource,
    horizontal: f64,
    vertical: f64,
    time: u32,
) {
    manager.on_input(
        &mut comp.state,
        ManagerInput::Axis {
            horizontal,
            vertical,
            source,
            inverted: false,
            stop: AxisStop::NONE,
            time,
        },
    );
}

/// One mouse-wheel scroll.
fn axis(manager: &mut WindowManager, comp: &mut TestCompositor, horizontal: f64, vertical: f64) {
    scroll(
        manager,
        comp,
        ScrollSource::Wheel,
        horizontal,
        vertical,
        6000,
    );
}

/// The pointer over the middle of `id`'s column.
fn point_into(f: &mut ThreeFixture, id: u64, time: u32) {
    let g = f.manager.geometry(id).unwrap();
    let pos: Point<f64, Logical> = (
        f64::from(g.loc.x + g.size.w / 2),
        f64::from(g.loc.y + g.size.h / 2),
    )
        .into();
    f.manager.pointer_motion(&mut f.comp.state, pos, time);
}

/// niri sends plain scrolling to the client under the pointer: in
/// scroll mode no wheel, touchpad or continuous scroll moves the strip,
/// and a touchpad scroll reaches the client even with Super held (niri
/// binds only `Mod+WheelScroll*`).
#[test]
fn scroll_mode_scrolling_reaches_the_client_and_leaves_the_strip() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    let offset = f.manager.strip_offset();
    let xs = screen_xs(&f);
    let id = f.id_b;
    point_into(&mut f, id, 5990);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    let before = f.client_b.pointer_axes;
    let mut time = 6000;
    for (source, amount) in [
        (ScrollSource::Wheel, 120.0),
        (ScrollSource::Finger, 15.0),
        (ScrollSource::Continuous, 15.0),
    ] {
        for (horizontal, vertical) in [(0.0, amount), (amount, 0.0), (0.0, -amount)] {
            time += 1;
            scroll(
                &mut f.manager,
                &mut f.comp,
                source,
                horizontal,
                vertical,
                time,
            );
        }
    }
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.pointer_axes >= before + 9
    });
    assert_eq!(f.manager.strip_offset(), offset);
    assert_eq!(f.manager.strip_view(), offset);
    assert_eq!(screen_xs(&f), xs);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));

    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    scroll(
        &mut f.manager,
        &mut f.comp,
        ScrollSource::Finger,
        40.0,
        0.0,
        6100,
    );
    scroll(
        &mut f.manager,
        &mut f.comp,
        ScrollSource::Finger,
        0.0,
        40.0,
        6101,
    );
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.pointer_axes >= before + 11
    });
    assert_eq!(f.manager.strip_offset(), offset);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
}

/// niri 26.04's default wheel binds: Super+wheel right/left and
/// Super+Shift+wheel down/up focus the next/previous column, one per
/// whole detent; none reaches the client.
#[test]
fn super_wheel_focuses_columns_like_niri() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    let id = f.id_a;
    point_into(&mut f, id, 5990);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    let before = f.client_a.pointer_axes;
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    axis(&mut f.manager, &mut f.comp, 120.0, 0.0);
    assert_eq!(f.manager.strip_selected(), Some(f.id_b));
    // A high-resolution wheel: half a detent does nothing yet.
    axis(&mut f.manager, &mut f.comp, 60.0, 0.0);
    assert_eq!(f.manager.strip_selected(), Some(f.id_b));
    axis(&mut f.manager, &mut f.comp, 60.0, 0.0);
    assert_eq!(f.manager.strip_selected(), Some(f.id_c));
    // Past the last column focus stays.
    axis(&mut f.manager, &mut f.comp, 120.0, 0.0);
    assert_eq!(f.manager.strip_selected(), Some(f.id_c));
    axis(&mut f.manager, &mut f.comp, -120.0, 0.0);
    assert_eq!(f.manager.strip_selected(), Some(f.id_b));
    press(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    axis(&mut f.manager, &mut f.comp, 0.0, -120.0);
    assert_eq!(f.manager.strip_selected(), Some(f.id_a));
    axis(&mut f.manager, &mut f.comp, 0.0, 240.0);
    assert_eq!(f.manager.strip_selected(), Some(f.id_c));
    // A Shift+wheel click that arrives on both axes (nested X11) is still
    // one column, not two: c -> b, then b -> a is one click each way.
    axis(&mut f.manager, &mut f.comp, -120.0, -120.0);
    assert_eq!(f.manager.strip_selected(), Some(f.id_b));
    axis(&mut f.manager, &mut f.comp, 120.0, 120.0);
    assert_eq!(f.manager.strip_selected(), Some(f.id_c));
    // A device that turns Shift+wheel into horizontal scrolling moves one.
    axis(&mut f.manager, &mut f.comp, -120.0, 0.0);
    assert_eq!(f.manager.strip_selected(), Some(f.id_b));
    axis(&mut f.manager, &mut f.comp, 120.0, 0.0);
    assert_eq!(f.manager.strip_selected(), Some(f.id_c));
    release(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(f.id_c));
    // The view followed focus, as for Super+arrows.
    assert_eq!(f.manager.strip_offset(), 632.0);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(
        f.client_a.pointer_axes, before,
        "bound wheel reached the client"
    );
    // Without Super the wheel is the client's again.
    let id = f.id_c;
    point_into(&mut f, id, 6200);
    sync_client(&mut f.comp, &f.conn_c, &mut f.queue_c, &mut f.client_c);
    let before_c = f.client_c.pointer_axes;
    axis(&mut f.manager, &mut f.comp, 120.0, 0.0);
    pump(&mut f.comp, &mut f.queue_c, &mut f.client_c, |c| {
        c.pointer_axes > before_c
    });
    assert_eq!(f.manager.model().focused(), Some(f.id_c));
}

/// The wheel over the top bar (#2010): each step focuses the neighbouring
/// column at once, with no Super held, stops at both ends of the strip, and
/// does nothing in the overview or outside scroll mode.
#[test]
fn panel_wheel_steps_focus_the_neighbouring_column() {
    let mut f = three_windows();
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);
    assert_eq!(f.manager.model().focused(), Some(c));
    assert!(!f.manager.focus_strip_column(&mut f.comp.state, -1));
    assert_eq!(f.manager.model().focused(), Some(c));

    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    for (step, focused, offset) in [
        (1, b, 0.0),
        (1, c, 632.0),
        (1, c, 632.0),
        (-1, b, 632.0),
        (-1, a, 0.0),
        (-1, a, 0.0),
        // Steps that arrived together.
        (2, c, 632.0),
        (-9, a, 0.0),
    ] {
        assert!(f.manager.focus_strip_column(&mut f.comp.state, step));
        assert_eq!(f.manager.model().focused(), Some(focused), "step {step}");
        assert_eq!(f.manager.strip_selected(), Some(focused), "step {step}");
        assert_eq!(f.manager.strip_offset(), offset, "step {step}");
    }

    // Nothing is left as a preview for Escape to take back.
    assert!(f.manager.focus_strip_column(&mut f.comp.state, 1));
    tap3(&mut f, ESCAPE_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(b));

    f.manager.set_overview_open(true);
    assert!(!f.manager.focus_strip_column(&mut f.comp.state, 1));
    assert_eq!(f.manager.model().focused(), Some(b));
}

/// Super+wheel down/up focuses the workspace below/above, at most once
/// per niri's 150 ms cooldown.
#[test]
fn super_wheel_switches_workspaces_with_niris_cooldown() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    let home = f.manager.model().active_workspace();
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    scroll(
        &mut f.manager,
        &mut f.comp,
        ScrollSource::Wheel,
        0.0,
        120.0,
        7000,
    );
    let next = f.manager.model().active_workspace();
    assert_ne!(next, home);
    // 50 ms later: still cooling down.
    scroll(
        &mut f.manager,
        &mut f.comp,
        ScrollSource::Wheel,
        0.0,
        -120.0,
        7050,
    );
    assert_eq!(f.manager.model().active_workspace(), next);
    scroll(
        &mut f.manager,
        &mut f.comp,
        ScrollSource::Wheel,
        0.0,
        -120.0,
        7200,
    );
    assert_eq!(f.manager.model().active_workspace(), home);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.session_mode(), SessionMode::Scroll);
}

/// The windows left to right.
fn strip_order(f: &ThreeFixture) -> Vec<u64> {
    let mut ids = vec![f.id_a, f.id_b, f.id_c];
    ids.sort_by_key(|id| f.manager.geometry(*id).unwrap().loc.x);
    ids
}

/// niri's Mod+Ctrl+Home/End: the focused column goes to either end, the
/// others keep their order, and focus and the view follow.
#[test]
fn super_ctrl_home_and_end_move_the_column_to_the_ends() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    clear_three(&mut f);
    let to_first = [SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, HOME_KEYCODE];
    let to_last = [SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, END_KEYCODE];
    chord3(&mut f, &to_last);
    assert_eq!(strip_order(&f), [b, c, a]);
    assert_eq!(f.manager.model().focused(), Some(a));
    assert_eq!(f.manager.strip_offset(), 632.0);
    // Already last: nothing to do, still consumed.
    chord3(&mut f, &to_last);
    assert_eq!(strip_order(&f), [b, c, a]);
    chord3(&mut f, &to_first);
    assert_eq!(strip_order(&f), [a, b, c]);
    assert_eq!(f.manager.model().focused(), Some(a));
    assert_eq!(f.manager.strip_offset(), 0.0);
    sync_three(&mut f);
    for key in [HOME_KEYCODE, END_KEYCODE] {
        assert!(!f.client_a.keys.contains(&(key, true)));
    }
}

/// niri's Mod+Ctrl+wheel right/left and Mod+Ctrl+Shift+wheel down/up move
/// the focused column one slot per detent; none reaches the client.
#[test]
fn super_ctrl_wheel_moves_the_column_like_niri() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    point_into(&mut f, a, 5990);
    sync_three(&mut f);
    let axes = |f: &ThreeFixture| {
        f.client_a.pointer_axes + f.client_b.pointer_axes + f.client_c.pointer_axes
    };
    let before = axes(&f);
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, CTRL_LEFT_KEYCODE);
    axis(&mut f.manager, &mut f.comp, 120.0, 0.0);
    assert_eq!(strip_order(&f), [b, a, c]);
    axis(&mut f.manager, &mut f.comp, -120.0, 0.0);
    assert_eq!(strip_order(&f), [a, b, c]);
    // Two detents in one event pass two columns, which keep their order.
    axis(&mut f.manager, &mut f.comp, 240.0, 0.0);
    assert_eq!(strip_order(&f), [b, c, a]);
    press(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    axis(&mut f.manager, &mut f.comp, 0.0, -120.0);
    assert_eq!(strip_order(&f), [b, a, c]);
    axis(&mut f.manager, &mut f.comp, 0.0, 120.0);
    assert_eq!(strip_order(&f), [b, c, a]);
    for key in [SHIFT_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, SUPER_LEFT_KEYCODE] {
        release(&mut f.manager, &mut f.comp, key);
    }
    assert_eq!(f.manager.model().focused(), Some(a));
    assert_eq!(f.manager.model().active_workspace(), 0);
    sync_three(&mut f);
    assert_eq!(axes(&f), before, "bound wheel reached a client");
}

/// One vertical Super+Ctrl+wheel scroll.
fn super_ctrl_wheel(f: &mut ThreeFixture, vertical: f64, time: u32) {
    let (manager, comp) = (&mut f.manager, &mut f.comp);
    press(manager, comp, SUPER_LEFT_KEYCODE);
    press(manager, comp, CTRL_LEFT_KEYCODE);
    scroll(manager, comp, ScrollSource::Wheel, 0.0, vertical, time);
    release(manager, comp, CTRL_LEFT_KEYCODE);
    release(manager, comp, SUPER_LEFT_KEYCODE);
}

/// niri's Mod+Ctrl+wheel down/up: the whole column, dialogs included,
/// goes to the workspace below/above and focus follows, at most once per
/// 150 ms. It lands right of the column focused last there.
#[test]
fn super_ctrl_wheel_moves_the_column_between_workspaces() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    // B shares A's column, which is 2/3 wide, and A has a dialog.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, R_KEYCODE]);
    let (dialog, _surface, _xdg, _top) = map_strip_dialog(&mut f, "column dialog");
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    let shared = rects3(&f);
    assert_eq!((shared[0].size.w, shared[0].size.h), (826, 360));

    let workspaces = |f: &ThreeFixture| {
        [a, b, dialog, c].map(|id| f.manager.model().window(id).unwrap().workspace)
    };
    // Nothing above the first workspace.
    super_ctrl_wheel(&mut f, -120.0, 7000);
    assert_eq!(workspaces(&f), [0, 0, 0, 0]);
    assert_eq!(rects3(&f), shared);

    super_ctrl_wheel(&mut f, 120.0, 7200);
    assert_eq!(workspaces(&f), [1, 1, 1, 0]);
    assert_eq!(f.manager.model().active_workspace(), 1);
    assert_eq!(f.manager.model().focused(), Some(a));
    let moved = rects3(&f);
    assert_eq!(moved[..2], shared[..2], "the column keeps its shape");
    assert_centered_on(&f.manager, dialog, a);

    // 50 ms later: still cooling down.
    super_ctrl_wheel(&mut f, -120.0, 7250);
    assert_eq!(workspaces(&f), [1, 1, 1, 0]);

    // Back up it lands right of C, the column focused last there.
    super_ctrl_wheel(&mut f, -120.0, 7400);
    assert_eq!(workspaces(&f), [0, 0, 0, 0]);
    assert_eq!(f.manager.model().active_workspace(), 0);
    assert_eq!(f.manager.model().focused(), Some(a));
    let [a_rect, b_rect, c_rect] = rects3(&f);
    assert_eq!(a_rect.loc.x, c_rect.loc.x + c_rect.size.w + 16);
    assert_eq!((b_rect.loc.x, b_rect.size.w), (a_rect.loc.x, 826));
}

/// niri's Mod+Ctrl+Page_Down/Up: every window of a shared column goes to
/// the next/previous workspace, focus follows, and the first and last
/// workspace stop it. The keys never reach the client.
#[test]
fn super_ctrl_page_keys_move_the_whole_column_between_workspaces() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    f.manager.model_mut().set_fixed_workspace_count(Some(2));
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    // B shares A's column.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    let shared = rects3(&f);
    clear_three(&mut f);
    let down = [SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, PAGE_DOWN_KEYCODE];
    let up = [SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, PAGE_UP_KEYCODE];
    // Workspaces of A, B and C, after a chord that keeps A focused.
    let after = |f: &mut ThreeFixture, chord: &[u32]| {
        chord3(f, chord);
        assert_eq!(f.manager.model().focused(), Some(a));
        let on = [a, b, c].map(|id| f.manager.model().window(id).unwrap().workspace);
        assert_eq!(f.manager.model().active_workspace(), on[0]);
        on
    };

    assert_eq!(after(&mut f, &up), [0, 0, 0], "nothing above the first");
    assert_eq!(rects3(&f), shared);
    assert_eq!(after(&mut f, &down), [1, 1, 0]);
    assert_eq!(rects3(&f)[..2], shared[..2], "the column keeps its shape");
    assert_eq!(after(&mut f, &down), [1, 1, 0], "nothing below the last");
    assert_eq!(rects3(&f)[..2], shared[..2]);
    assert_eq!(after(&mut f, &up), [0, 0, 0]);

    sync_three(&mut f);
    for key in [PAGE_UP_KEYCODE, PAGE_DOWN_KEYCODE] {
        assert!(!f.client_a.keys.contains(&(key, true)));
    }
}

const WORKSPACE_DOWN_CHORD: [u32; 3] = [SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, PAGE_DOWN_KEYCODE];
const WORKSPACE_UP_CHORD: [u32; 3] = [SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, PAGE_UP_KEYCODE];

/// The workspaces of A, B and C, and the active one.
fn workspaces3(f: &ThreeFixture) -> ([u32; 3], u32) {
    let model = f.manager.model();
    let on = [f.id_a, f.id_b, f.id_c].map(|id| model.window(id).unwrap().workspace);
    (on, model.active_workspace())
}

/// Scroll mode with A and B on workspace 0, A focused, and C on
/// workspace 1.
fn two_strips() -> ThreeFixture {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    let c = f.id_c;
    assert!(f.manager.move_to_workspace(&mut f.comp.state, c, 1));
    let a = f.id_a;
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    tick_compaction(&mut f.manager);
    assert_eq!(workspaces3(&f), ([0, 0, 1], 0));
    f
}

/// niri's Mod+Shift+Page_Down/Up (#2003): the active workspace trades
/// places with its neighbour. Each keeps its windows, columns and view, the
/// moved one stays active, focus stays, and nothing slides.
#[test]
fn super_shift_page_keys_reorder_workspaces_in_scroll_mode() {
    let mut f = two_strips();
    let a = f.id_a;
    f.manager
        .set_strip_preferences(&mut f.comp.state, 24, vec![1.0], CenterFocusedColumn::Never);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, R_KEYCODE]);
    assert!(f.manager.scroll_strip_view(&mut f.comp.state, 128.0));
    assert_eq!(f.manager.strip_offset(), 128.0);
    let slide = |f: &mut ThreeFixture, at: u64| {
        f.manager.observe_workspace_slide(
            1280,
            tuna_shell_control::motion::MotionPolicy::default(),
            false,
            std::time::Duration::from_millis(at),
        );
        f.manager.workspace_slide().running()
    };
    assert!(!slide(&mut f, 0));
    f.manager.take_workspace_popups();
    let before = rects3(&f);
    clear_three(&mut f);

    for (at, chord, on, active) in [
        (16, WORKSPACE_DOWN_CHORD, [1, 1, 0], 1),
        (32, WORKSPACE_UP_CHORD, [0, 0, 1], 0),
        (48, WORKSPACE_DOWN_CHORD, [1, 1, 0], 1),
    ] {
        chord3(&mut f, &chord);
        for _ in 0..2 {
            assert_eq!(workspaces3(&f), (on, active));
            assert_eq!(f.manager.model().focused(), Some(a));
            assert_eq!(f.manager.strip_offset(), 128.0);
            assert_eq!(rects3(&f), before);
            assert!(!slide(&mut f, at), "nothing slides");
            // Nor does the next tick undo it.
            tick_compaction(&mut f.manager);
            f.manager.reconcile(&mut f.comp.state);
        }
        assert_eq!(f.manager.take_workspace_popups(), [(active, 3)]);
    }
    // C's view went with it.
    assert!(f.manager.switch_workspace(&mut f.comp.state, 0));
    assert_eq!(f.manager.strip_offset(), 0.0);
    assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
    assert_eq!(f.manager.strip_offset(), 128.0);

    sync_three(&mut f);
    for key in [PAGE_UP_KEYCODE, PAGE_DOWN_KEYCODE] {
        assert!(!f.client_a.keys.contains(&(key, true)));
    }
}

/// With dynamic workspaces the first workspace does not move up, the last
/// occupied one not down, and the empty one after it not at all. The chord
/// is still consumed and shows the popup.
#[test]
fn reordering_stops_at_the_ends_of_dynamic_workspaces() {
    let mut f = two_strips();
    let (a, c) = (f.id_a, f.id_c);
    let stays = |f: &mut ThreeFixture, chord: &[u32], why: &str| {
        let before = workspaces3(f);
        let listed = f.manager.model().workspaces().to_vec();
        let revision = f.manager.model().revision();
        f.manager.take_workspace_popups();
        chord3(f, chord);
        assert_eq!(f.manager.model().revision(), revision, "{why}");
        assert_eq!(f.manager.take_workspace_popups().len(), 1, "{why}");
        tick_compaction(&mut f.manager);
        assert_eq!(workspaces3(f), before, "{why}");
        assert_eq!(f.manager.model().workspaces(), listed, "{why}");
    };
    clear_three(&mut f);
    stays(&mut f, &WORKSPACE_UP_CHORD, "the first");
    assert!(f.manager.focus(&mut f.comp.state, Some(c)));
    assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
    tick_compaction(&mut f.manager);
    stays(&mut f, &WORKSPACE_DOWN_CHORD, "the last occupied");
    assert!(f.manager.switch_workspace(&mut f.comp.state, 2));
    tick_compaction(&mut f.manager);
    stays(&mut f, &WORKSPACE_UP_CHORD, "the empty tail");
    stays(&mut f, &WORKSPACE_DOWN_CHORD, "the empty tail");

    // A window on all workspaces occupies none.
    assert!(f.manager.switch_workspace(&mut f.comp.state, 0));
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    f.manager.model_mut().update(
        c,
        tuna_compositor::state::WindowUpdate {
            on_all_workspaces: Some(true),
            ..Default::default()
        },
    );
    tick_compaction(&mut f.manager);
    stays(&mut f, &WORKSPACE_DOWN_CHORD, "beside a sticky window");
    sync_three(&mut f);
    for key in [PAGE_UP_KEYCODE, PAGE_DOWN_KEYCODE] {
        assert!(!f.client_a.keys.contains(&(key, true)));
    }
}

/// A kept named workspace counts as occupied, so another one swaps with it
/// while it is empty.
#[test]
fn a_workspace_swaps_with_an_empty_kept_one() {
    let mut f = two_strips();
    assert!(f.manager.set_kept_workspaces(3));
    assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
    tick_compaction(&mut f.manager);
    for (on, active) in [([0, 0, 2], 2), ([0, 0, 2], 2)] {
        chord3(&mut f, &WORKSPACE_DOWN_CHORD);
        tick_compaction(&mut f.manager);
        assert_eq!(workspaces3(&f), (on, active));
        assert_eq!(f.manager.model().workspaces(), &[0, 1, 2, 3]);
    }
}

/// With a fixed count every workspace is a place, empty or not: any two
/// neighbours swap, and only the ends stop a move.
#[test]
fn reordering_swaps_empty_workspaces_of_a_fixed_count() {
    let mut f = two_strips();
    f.manager.model_mut().set_fixed_workspace_count(Some(3));
    let c = f.id_c;
    assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
    assert!(f.manager.focus(&mut f.comp.state, Some(c)));
    for (chord, on, active) in [
        (WORKSPACE_DOWN_CHORD, [0, 0, 2], 2),
        (WORKSPACE_DOWN_CHORD, [0, 0, 2], 2),
        (WORKSPACE_UP_CHORD, [0, 0, 1], 1),
        (WORKSPACE_UP_CHORD, [1, 1, 0], 0),
        (WORKSPACE_UP_CHORD, [1, 1, 0], 0),
    ] {
        chord3(&mut f, &chord);
        tick_compaction(&mut f.manager);
        assert_eq!(workspaces3(&f), (on, active));
        assert_eq!(f.manager.model().focused(), Some(c));
        assert_eq!(f.manager.model().workspaces(), &[0, 1, 2]);
    }
}

/// Outside scroll mode the chord is GNOME's: the focused window alone.
#[test]
fn super_shift_page_down_moves_one_window_outside_scroll_mode() {
    let mut f = two_strips();
    let a = f.id_a;
    assert!(f.manager.set_scroll(&mut f.comp.state, false));
    chord3(&mut f, &WORKSPACE_DOWN_CHORD);
    assert_eq!(workspaces3(&f), ([1, 0, 1], 1));
    assert_eq!(f.manager.model().focused(), Some(a));
}

/// With the shell's keys grabbed, GNOME's Alt chords for switching
/// workspace and moving one window reach the shell in scroll mode, and
/// Super+Shift+Page_Down/Up stays the strip's.
#[test]
fn scroll_mode_leaves_alt_arrows_to_the_shell_and_keeps_shift_page_keys() {
    use tuna_shell_control::{Accelerator, MODE_NORMAL, MOD_ALT, MOD_LOGO, MOD_SHIFT};
    const LEFT: u32 = 0xff51;
    const RIGHT: u32 = 0xff53;
    const PAGE_UP: u32 = 0xff55;
    const PAGE_DOWN: u32 = 0xff56;
    let mut f = two_strips();
    let grabs = [
        (1, LEFT, MOD_LOGO | MOD_ALT),
        (2, RIGHT, MOD_LOGO | MOD_ALT),
        (3, LEFT, MOD_LOGO | MOD_SHIFT | MOD_ALT),
        (4, RIGHT, MOD_LOGO | MOD_SHIFT | MOD_ALT),
        (5, PAGE_UP, MOD_LOGO | MOD_SHIFT),
        (6, PAGE_DOWN, MOD_LOGO | MOD_SHIFT),
    ];
    f.manager.set_accelerators(
        grabs
            .map(|(action, keysym, mods)| Accelerator {
                action,
                keysym,
                mods,
                modes: MODE_NORMAL,
            })
            .to_vec(),
    );
    let order = |f: &ThreeFixture| {
        let [a, b, _] = rects3(f);
        (a, b, f.manager.model().focused())
    };
    let before = order(&f);
    for (action, shift, key) in [
        (1, false, ARROW_LEFT_KEYCODE),
        (2, false, ARROW_RIGHT_KEYCODE),
        (3, true, ARROW_LEFT_KEYCODE),
        (4, true, ARROW_RIGHT_KEYCODE),
    ] {
        let mut chord = vec![SUPER_LEFT_KEYCODE, ALT_LEFT_KEYCODE];
        if shift {
            chord.push(SHIFT_LEFT_KEYCODE);
        }
        chord.push(key);
        chord3(&mut f, &chord);
        let fired = f.manager.take_accelerators_fired();
        assert_eq!(fired.iter().map(|f| f.0).collect::<Vec<_>>(), [action]);
        assert_eq!(order(&f), before, "the strip did not act too");
    }
    chord3(&mut f, &WORKSPACE_DOWN_CHORD);
    assert_eq!(workspaces3(&f), ([1, 1, 0], 1));
    // At the end too, where nothing moves.
    chord3(&mut f, &WORKSPACE_DOWN_CHORD);
    assert_eq!(workspaces3(&f), ([1, 1, 0], 1));
    chord3(&mut f, &WORKSPACE_UP_CHORD);
    assert_eq!(workspaces3(&f), ([0, 0, 1], 0));
    assert!(f.manager.take_accelerators_fired().is_empty());
}

/// Moves windows to workspace 1 one by one, the last ending up focused
/// there, and goes back to workspace 0.
fn send_to_second_workspace(f: &mut ThreeFixture, ids: &[u64]) {
    for id in ids {
        assert!(f.manager.switch_workspace(&mut f.comp.state, 0));
        assert!(f.manager.focus(&mut f.comp.state, Some(*id)));
        assert!(f.manager.move_focused_relative(&mut f.comp.state, 1));
        f.manager.reconcile(&mut f.comp.state);
    }
    assert!(f.manager.switch_workspace(&mut f.comp.state, 0));
    f.manager.reconcile(&mut f.comp.state);
}

/// A dialog alone on the target workspace is a column there until its
/// parent's column arrives: it floats at once and the columns are in order
/// before the next reconcile.
#[test]
fn super_ctrl_wheel_moves_a_column_to_its_dialogs_workspace() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    let (dialog, _surface, _xdg, _top) = map_strip_dialog(&mut f, "sent ahead");
    send_to_second_workspace(&mut f, &[dialog, c, b]);
    assert_eq!(f.manager.window_layout(dialog), Some(WindowLayout::Strip));
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));

    super_ctrl_wheel(&mut f, 120.0, 7000);
    assert_eq!(f.manager.model().active_workspace(), 1);
    assert_eq!(f.manager.model().focused(), Some(a));
    assert_eq!(
        f.manager.window_layout(dialog),
        Some(WindowLayout::Floating)
    );
    // Right of B, the column focused last there.
    assert_eq!(strip_order(&f), [b, a, c]);
    let [a_rect, b_rect, c_rect] = rects3(&f);
    assert_eq!(a_rect.loc.x, b_rect.loc.x + b_rect.size.w + 16);
    assert_eq!(c_rect.loc.x, a_rect.loc.x + a_rect.size.w + 16);
    assert_centered_on(&f.manager, dialog, a);
    let offset = f.manager.strip_offset();
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(rects3(&f), [a_rect, b_rect, c_rect]);
    assert_eq!(f.manager.strip_offset(), offset);
}

/// The reverse: a column holding a dialog arrives where the dialog's
/// parent is. The dialog floats, the rest of the column stays a column.
#[test]
fn super_ctrl_wheel_moves_a_dialogs_column_to_its_parents_workspace() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    let full_height = f.manager.geometry(a).unwrap().size.h;
    let (dialog, _surface, _xdg, _top) = map_strip_dialog(&mut f, "comes back");
    send_to_second_workspace(&mut f, &[dialog, c]);
    assert!(f.manager.focus(&mut f.comp.state, Some(b)));
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    // C and the dialog share a column on workspace 1.
    assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
    assert!(f.manager.focus(&mut f.comp.state, Some(dialog)));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    assert!(f.manager.geometry(c).unwrap().size.h < full_height);
    // C's own height goes with the column it shared.
    assert!(f.manager.focus(&mut f.comp.state, Some(c)));
    chord3(&mut f, &SHORTER_CHORD);
    assert_eq!(height_of(&f, c), 284);
    assert!(f.manager.focus(&mut f.comp.state, Some(dialog)));

    super_ctrl_wheel(&mut f, -120.0, 7000);
    assert_eq!(f.manager.model().active_workspace(), 0);
    assert_eq!(f.manager.model().focused(), Some(dialog));
    assert_eq!(
        f.manager.window_layout(dialog),
        Some(WindowLayout::Floating)
    );
    assert_eq!(strip_order(&f), [a, c, b]);
    let [a_rect, b_rect, c_rect] = rects3(&f);
    assert_eq!(c_rect.loc.x, a_rect.loc.x + a_rect.size.w + 16);
    assert_eq!(b_rect.loc.x, c_rect.loc.x + c_rect.size.w + 16);
    assert_eq!(c_rect.size.h, full_height);
    assert_centered_on(&f.manager, dialog, a);
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(rects3(&f), [a_rect, b_rect, c_rect]);
}

/// Focus on a dialog counts as focus on its parent's column when a column
/// arrives.
#[test]
fn super_ctrl_wheel_lands_right_of_the_column_whose_dialog_had_focus() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    let (dialog, _surface, _xdg, _top) = map_strip_dialog(&mut f, "focused last");
    for id in [c, dialog, b] {
        assert!(f.manager.focus(&mut f.comp.state, Some(id)));
    }
    super_ctrl_wheel(&mut f, 120.0, 7000);
    assert_eq!(f.manager.model().active_workspace(), 1);
    super_ctrl_wheel(&mut f, -120.0, 7200);
    assert_eq!(f.manager.model().active_workspace(), 0);
    assert_eq!(f.manager.model().focused(), Some(b));
    assert_eq!(strip_order(&f), [a, b, c]);
}

/// Outside scroll mode the column binds are the focused client's.
#[test]
fn gnome_mode_forwards_super_ctrl_home_end_and_wheel() {
    let mut f = three_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    let id = f.id_a;
    let before = rects3(&f);
    clear_three(&mut f);
    for key in [HOME_KEYCODE, END_KEYCODE] {
        chord3(&mut f, &[SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, key]);
    }
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, CTRL_LEFT_KEYCODE);
    axis(&mut f.manager, &mut f.comp, 120.0, 0.0);
    axis(&mut f.manager, &mut f.comp, 0.0, 120.0);
    release(&mut f.manager, &mut f.comp, CTRL_LEFT_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    sync_three(&mut f);
    assert_eq!(rects3(&f), before);
    assert_eq!(f.manager.model().active_workspace(), 0);
    assert_eq!(f.manager.model().focused(), Some(id));
    for key in [HOME_KEYCODE, END_KEYCODE] {
        assert!(f.client_a.keys.contains(&(key, true)));
    }
}

#[test]
fn strip_view_springs_to_target_while_geometry_jumps() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    // Entering the strip lays it out in place: nothing to animate.
    assert_eq!(f.manager.strip_view(), f.manager.strip_offset());
    assert!(!f.manager.strip_animating());
    // Start from the strip's end, settled.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_c)));
    while f.manager.step_strip_view(1.0 / 60.0) {}
    assert_eq!(f.manager.strip_offset(), 632.0);
    assert_eq!(f.manager.strip_view(), 632.0);

    // Focusing alpha moves the target at once: geometry, configure and
    // the reported offset are all at the target.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    assert_eq!(f.manager.strip_offset(), 0.0);
    assert_eq!(screen_xs(&f), (16, 648, 1280));
    // Only the drawn view trails, still where it was.
    assert_eq!(f.manager.strip_view(), 632.0);
    assert!(f.manager.strip_animating());
    assert_eq!(f.manager.render_geometry(f.id_a).unwrap().loc.x, -616);

    // 60 Hz frames: the view glides monotonically onto the target and
    // settles in niri's time; geometry never moves meanwhile.
    let mut last = f.manager.strip_view();
    let mut frames = 0;
    while f.manager.step_strip_view(1.0 / 60.0) {
        frames += 1;
        let view = f.manager.strip_view();
        assert!(view <= last && view >= 0.0, "view {view} after {last}");
        last = view;
        assert_eq!(screen_xs(&f), (16, 648, 1280));
        let drawn = f.manager.render_geometry(f.id_a).unwrap().loc.x;
        assert_eq!(drawn, 16 - view.round() as i32);
        assert!(frames < 60, "never settled");
    }
    // ~0.42 s at 60 Hz, a little past niri's 0.33 s envelope estimate.
    assert!((18..=28).contains(&frames), "settled after {frames} frames");
    assert_eq!(f.manager.strip_view(), 0.0);
    assert!(!f.manager.strip_animating());
    assert_eq!(
        f.manager.render_geometry(f.id_a),
        f.manager.geometry(f.id_a)
    );

    // Retargeting mid-flight continues from where the view is drawn,
    // with no jump.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_c)));
    for _ in 0..5 {
        f.manager.step_strip_view(1.0 / 60.0);
    }
    let mid = f.manager.strip_view();
    assert!(mid > 0.0 && mid < 632.0);
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    assert_eq!(f.manager.strip_offset(), 0.0);
    f.manager.step_strip_view(1.0 / 60.0);
    assert_eq!(f.manager.strip_view(), mid);
    f.manager.step_strip_view(1.0 / 60.0);
    // Still carrying its rightward velocity a moment, then turning.
    assert!((f.manager.strip_view() - mid).abs() < 80.0);
    while f.manager.step_strip_view(1.0 / 60.0) {}
    assert_eq!(f.manager.strip_view(), 0.0);

    // Direct view scrolling follows without a spring.
    f.manager.scroll_strip_view(&mut f.comp.state, 120.0);
    assert_eq!(f.manager.strip_view(), 120.0);
    assert!(!f.manager.step_strip_view(1.0 / 60.0));
}

#[test]
fn strip_terminal_frame_is_exact_without_another_input_or_tick() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(!f.manager.strip_animating());
    // Entering scroll mode already lands on C. Moving to A must create
    // a real target change before measuring or disabling its animation.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    assert_ne!(f.manager.strip_view(), f.manager.strip_offset());
    assert!(f.manager.strip_animating());
    let mut observed_terminal = false;
    for _ in 0..60 {
        let old_view = f.manager.strip_view();
        let old_running = f.manager.strip_animating();
        f.manager.step_strip_view(1.0 / 60.0);
        if old_running && !f.manager.strip_animating() {
            // This is the one final frame. A pre-render publication preserves
            // old_view; the post-render publication must expose the exact snap.
            assert_ne!(old_view, f.manager.strip_offset());
            assert_eq!(f.manager.strip_view(), f.manager.strip_offset());
            assert_eq!(
                f.manager.render_geometry(f.id_a),
                f.manager.geometry(f.id_a)
            );
            observed_terminal = true;
            break;
        }
    }
    assert!(
        observed_terminal,
        "actual manager must expose its terminal frame"
    );
    // No extra input, fake tick, or unrelated wake completes this observation.
    assert!(!f.manager.strip_animating());
    assert_eq!(f.manager.strip_view(), f.manager.strip_offset());
}

#[test]
fn paperwm_selection_springs_to_the_focused_column_and_follows_it() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    let settle = |f: &mut ThreeFixture| {
        for _ in 0..400 {
            if !f.manager.step_strip_view(0.016) && !f.manager.strip_animating() {
                return;
            }
        }
        panic!("the strip never settled");
    };
    settle(&mut f);
    let focused = f.manager.model().focused().unwrap();
    // At rest it frames the focused window exactly (the drawn shape
    // reaches 10px past this rectangle).
    assert_eq!(f.manager.focus_indicator(), FocusIndicator::PaperWm);
    assert_eq!(
        f.manager.selection_rect(),
        f.manager.render_geometry(focused)
    );
    // A focus change springs it across: one frame in, it lies between
    // the old and the new column, then lands on the new one.
    let from = f.manager.selection_rect().unwrap();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    assert!(f.manager.strip_animating());
    f.manager.step_strip_view(0.016);
    let mid = f.manager.selection_rect().unwrap();
    assert_ne!(mid, from);
    assert_ne!(Some(mid), f.manager.render_geometry(f.id_a));
    settle(&mut f);
    assert_eq!(
        f.manager.selection_rect(),
        f.manager.render_geometry(f.id_a)
    );
    // Reduced motion jumps.
    f.manager.set_motion_allowed(false);
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_c)));
    f.manager.step_strip_view(0.016);
    assert_eq!(
        f.manager.selection_rect(),
        f.manager.render_geometry(f.id_c)
    );
    assert!(!f.manager.strip_animating());
    // Other indicators draw no selection; floating mode none at all.
    f.manager.set_focus_indicator(FocusIndicator::Ring);
    assert_eq!(f.manager.selection_rect(), None);
    f.manager.set_focus_indicator(FocusIndicator::PaperWm);
    assert!(f.manager.set_scroll(&mut f.comp.state, false));
    assert_eq!(f.manager.selection_rect(), None);
    assert_eq!(FocusIndicator::from_nick("ring"), FocusIndicator::Ring);
    assert_eq!(FocusIndicator::from_nick("none"), FocusIndicator::None);
    assert_eq!(FocusIndicator::from_nick("bogus"), FocusIndicator::PaperWm);
}

/// #2027: niri's `active-color` while the column has the keyboard and
/// `inactive-color` while a shell menu holds it, live from the settings.
#[test]
fn focus_ring_color_follows_the_settings_and_the_keyboard() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    let ring = FocusRing::from_keys(8, "#ff0000", "#00ff00", "#0000ff").with_gradients(
        "#ff0000 #0000ff",
        "#00ff00 #0000ff 90",
        "",
    );
    let angle = |f: &ThreeFixture| {
        f.manager
            .focus_ring_gradient(&f.comp.state)
            .map(|gradient| gradient.angle)
    };
    assert_eq!(angle(&f), None);
    assert_eq!(
        f.manager.focus_ring_color(&f.comp.state),
        Some(FocusRing::default().active)
    );
    f.manager.set_focus_ring(ring);
    assert_eq!(f.manager.focus_ring().width, 8);
    assert_eq!(
        f.manager.focus_ring_color(&f.comp.state),
        Some([1.0, 0.0, 0.0])
    );
    assert_eq!(angle(&f), Some(180));

    let (conn, mut queue, mut client, surface, layer) = shell_layer(
        &mut f.comp,
        "tuna-shell-quick-settings",
        KeyboardInteractivity::Exclusive,
    );
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    assert_eq!(
        f.manager.focus_ring_color(&f.comp.state),
        Some([0.0, 1.0, 0.0])
    );
    assert_eq!(angle(&f), Some(90));

    set_layer_keyboard(
        &mut f.comp,
        &conn,
        &mut queue,
        &mut client,
        (&surface, &layer),
        KeyboardInteractivity::None,
    );
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(
        f.manager.focus_ring_color(&f.comp.state),
        Some([1.0, 0.0, 0.0])
    );
}

#[test]
fn super_shift_t_asks_for_the_mode_to_be_saved() {
    let mut f = three_windows();
    assert!(f.manager.take_mode_writes().is_empty());
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, T_KEYCODE);
    release(&mut f.manager, &mut f.comp, T_KEYCODE);
    assert_eq!(f.manager.session_mode(), SessionMode::Scroll);
    assert_eq!(f.manager.take_mode_writes(), vec![LayoutMode::Scrolling]);
    press(&mut f.manager, &mut f.comp, T_KEYCODE);
    release(&mut f.manager, &mut f.comp, T_KEYCODE);
    release(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.session_mode(), SessionMode::Gnome);
    assert_eq!(f.manager.take_mode_writes(), vec![LayoutMode::Windowed]);
    // Setting the mode directly (the key, read back) writes nothing.
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.take_mode_writes().is_empty());
}

/// Super+Shift+T returns to the layout scrolling replaced (#2039).
#[test]
fn super_shift_t_returns_to_the_previous_layout() {
    let mut f = three_windows();
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    for previous in [LayoutMode::Mosaic, LayoutMode::Windowed] {
        f.manager.set_layout_mode(&mut f.comp.state, previous);
        assert_eq!(f.manager.layout_mode(), previous);
        for expected in [LayoutMode::Scrolling, previous] {
            press(&mut f.manager, &mut f.comp, T_KEYCODE);
            release(&mut f.manager, &mut f.comp, T_KEYCODE);
            f.manager.reconcile(&mut f.comp.state);
            assert_eq!(f.manager.layout_mode(), expected);
            assert_eq!(f.manager.previous_layout_mode(), previous);
            assert_eq!(f.manager.take_mode_writes(), vec![expected]);
            assert_eq!(
                f.manager.mosaic_summary()["active"],
                expected == LayoutMode::Mosaic
            );
        }
    }
    // Choosing a layout by the key leaves scrolling for that layout, not
    // for the previous one.
    f.manager
        .set_layout_mode(&mut f.comp.state, LayoutMode::Mosaic);
    f.manager
        .set_layout_mode(&mut f.comp.state, LayoutMode::Scrolling);
    f.manager
        .set_layout_mode(&mut f.comp.state, LayoutMode::Windowed);
    assert_eq!(f.manager.layout_mode(), LayoutMode::Windowed);
    assert_eq!(f.manager.session_mode(), SessionMode::Gnome);
    assert!(f.manager.take_mode_writes().is_empty());
}

/// The two `enabled` keys `layout-mode` replaced (#2039): scrolling wins
/// when both were on, and Mosaic is then the layout to go back to.
#[test]
fn layout_mode_migrates_the_two_enabled_keys() {
    use LayoutMode::{Mosaic, Scrolling, Windowed};
    for (strip, mosaic, expected) in [
        (None, None, None),
        (Some(true), Some(true), Some((Scrolling, Mosaic))),
        (Some(true), None, Some((Scrolling, Windowed))),
        (Some(true), Some(false), Some((Scrolling, Windowed))),
        (None, Some(true), Some((Mosaic, Mosaic))),
        (Some(false), Some(true), Some((Mosaic, Mosaic))),
        (Some(false), Some(false), Some((Windowed, Windowed))),
    ] {
        assert_eq!(
            LayoutMode::migrate(strip, mosaic),
            expected,
            "strip {strip:?}, mosaic {mosaic:?}"
        );
    }
    for mode in [Windowed, Mosaic, Scrolling] {
        assert_eq!(LayoutMode::from_nick(mode.nick()), mode);
    }
    assert_eq!(LayoutMode::from_nick("bogus"), Windowed);
}

#[test]
fn strip_relayout_configures_only_columns_that_change() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    sync_client(&mut f.comp, &f.conn_c, &mut f.queue_c, &mut f.client_c);
    let focused = f.manager.model().focused().unwrap();
    assert_eq!(focused, f.id_c);
    f.client_a.configure_sizes.clear();
    f.client_b.configure_sizes.clear();
    f.client_c.configure_sizes.clear();
    // Super+R widens the focused column only: the others move, but keep
    // their size and states, so they get no configure (#1494).
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    let widened = f.manager.geometry(f.id_c).unwrap().size;
    pump(&mut f.comp, &mut f.queue_c, &mut f.client_c, |c| {
        c.configure_sizes.last() == Some(&(widened.w, widened.h))
    });
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert!(
        f.client_a.configure_sizes.is_empty() && f.client_b.configure_sizes.is_empty(),
        "unchanged columns were configured again: {:?} {:?}",
        f.client_a.configure_sizes,
        f.client_b.configure_sizes
    );
}

#[test]
fn strip_off_policy_lands_without_waiting_for_a_motion_timer() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(!f.manager.strip_animating());
    // Entering scroll mode already lands on C. Moving to A must create
    // a real target change before measuring or disabling its animation.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    assert_ne!(f.manager.strip_view(), f.manager.strip_offset());
    assert!(f.manager.strip_animating());
    f.manager.set_motion_allowed(false);
    assert_eq!(f.manager.strip_view(), f.manager.strip_offset());
    assert!(!f.manager.step_strip_view(0.0));
    assert!(!f.manager.strip_animating());
}

/// `org.tuna.shell.strip strip-swipe-fingers` (#2028): the sideways swipe
/// it names moves the strip's view and no other one does.
#[test]
fn strip_swipe_fingers_choose_which_swipe_scrolls_the_strip() {
    use tuna_compositor::touchpad_swipe::{
        ScrollModeSwipe, Step, StripSwipeFingers, TouchpadSwipe,
    };
    for (nick, fingers, scrolls) in [
        ("three", 3, true),
        ("three", 4, false),
        ("four", 3, false),
        ("four", 4, true),
        ("disabled", 3, false),
        ("disabled", 4, false),
    ] {
        let mut f = three_windows();
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
        while f.manager.step_strip_view(1.0 / 60.0) {}
        let mut swipe = TouchpadSwipe::default();
        assert!(swipe.begin(fingers));
        let Some(Step::Update {
            orientation, delta, ..
        }) = swipe.update(-150.0, 0.0, true, false)
        else {
            panic!("the swipe did not commit to an axis");
        };
        let strip = StripSwipeFingers::from_nick(nick);
        let workspace = StripSwipeFingers::default();
        if ScrollModeSwipe::of(orientation, swipe.fingers(), strip, workspace)
            == ScrollModeSwipe::Strip
        {
            assert!(f
                .manager
                .strip_swipe_begin(&mut f.comp.state, 1000, SwipeTuning::default()));
            f.manager.strip_swipe_update(&mut f.comp.state, delta, 1010);
        }
        let view = if scrolls { 160.0 } else { 0.0 };
        assert_eq!(f.manager.strip_view(), view, "{nick}, {fingers} fingers");
    }
}

/// niri's three-finger horizontal swipe in scroll mode (#1648): the view
/// follows the fingers (1200 units per work-area width) without moving
/// focus, then settles on the nearest column edge with the fingers'
/// momentum and focuses the furthest column wholly shown toward the
/// swipe.
#[test]
fn three_finger_strip_swipe_follows_snaps_and_focuses_like_niri() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    while f.manager.step_strip_view(1.0 / 60.0) {}
    assert_eq!(f.manager.strip_view(), 0.0);

    assert!(f
        .manager
        .strip_swipe_begin(&mut f.comp.state, 1000, SwipeTuning::default()));
    assert!(f.manager.strip_swiping());
    f.manager.strip_swipe_update(&mut f.comp.state, 150.0, 1010);
    assert_eq!(f.manager.strip_offset(), 160.0);
    assert_eq!(f.manager.strip_view(), 160.0);
    assert_eq!(screen_xs(&f), (-144, 488, 1120));
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    // Held still, then lifted: no momentum. The strip start is the
    // nearest edge, where alpha and beta are whole; beta is furthest
    // toward the swipe.
    f.manager.strip_swipe_end(&mut f.comp.state, 1600);
    assert!(!f.manager.strip_swiping());
    assert_eq!(f.manager.strip_offset(), 0.0);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    assert_eq!(
        f.manager.strip_view(),
        160.0,
        "the view springs from the fingers"
    );
    while f.manager.step_strip_view(1.0 / 60.0) {}
    assert_eq!(f.manager.strip_view(), 0.0);

    // A flick: 120 units in 40 ms carries past the end; gamma is focused
    // and the view leaves with the fingers' velocity.
    assert!(f
        .manager
        .strip_swipe_begin(&mut f.comp.state, 2000, SwipeTuning::default()));
    f.manager.strip_swipe_update(&mut f.comp.state, 60.0, 2020);
    f.manager.strip_swipe_update(&mut f.comp.state, 60.0, 2040);
    assert_eq!(f.manager.strip_view(), 128.0);
    f.manager.strip_swipe_end(&mut f.comp.state, 2040);
    assert_eq!(f.manager.strip_offset(), 632.0);
    assert_eq!(f.manager.model().focused(), Some(f.id_c));
    f.manager.step_strip_view(1.0 / 60.0);
    let carried = f.manager.strip_view();
    // From rest the spring covers about 9% of 504px in the first frame;
    // the fingers' 3200px/s carry it further.
    assert!(carried > 128.0 + 60.0, "{carried}");
    while f.manager.step_strip_view(1.0 / 60.0) {}
    assert_eq!(f.manager.strip_view(), 632.0);
    assert_eq!(screen_xs(&f), (-616, 16, 648));

    // Back the other way to the start: alpha, furthest left.
    assert!(f
        .manager
        .strip_swipe_begin(&mut f.comp.state, 3000, SwipeTuning::default()));
    f.manager
        .strip_swipe_update(&mut f.comp.state, -300.0, 3020);
    f.manager.strip_swipe_end(&mut f.comp.state, 3020);
    assert_eq!(f.manager.strip_offset(), 0.0);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
}

/// `org.tuna.shell.strip strip-swipe-friction` (#2028): the flick that
/// carries on to the last column settles back at the strip's start when
/// the view stops sooner; the fingers move it as far either way.
#[test]
fn strip_swipe_friction_decides_where_a_flick_lands() {
    for (friction, offset, column) in [(1.0, 632.0, 2), (10.0, 0.0, 1)] {
        let mut f = three_windows();
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
        while f.manager.step_strip_view(1.0 / 60.0) {}
        let tuning = SwipeTuning {
            friction,
            ..Default::default()
        };
        assert!(f.manager.strip_swipe_begin(&mut f.comp.state, 2000, tuning));
        f.manager.strip_swipe_update(&mut f.comp.state, 60.0, 2020);
        f.manager.strip_swipe_update(&mut f.comp.state, 60.0, 2040);
        assert_eq!(f.manager.strip_view(), 128.0, "friction {friction}");
        f.manager.strip_swipe_end(&mut f.comp.state, 2040);
        assert_eq!(f.manager.strip_offset(), offset, "friction {friction}");
        let landed = [f.id_a, f.id_b, f.id_c][column];
        assert_eq!(
            f.manager.model().focused(),
            Some(landed),
            "friction {friction}"
        );
    }
}

/// Fingers past an end stop the view there, and turning back moves it at
/// once; the release still snaps.
#[test]
fn strip_swipe_clamps_at_the_ends_without_storing_overscroll() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    while f.manager.step_strip_view(1.0 / 60.0) {}
    assert!(f
        .manager
        .strip_swipe_begin(&mut f.comp.state, 1000, SwipeTuning::default()));
    f.manager
        .strip_swipe_update(&mut f.comp.state, -600.0, 1010);
    assert_eq!(f.manager.strip_offset(), 0.0);
    f.manager.strip_swipe_update(&mut f.comp.state, 30.0, 1020);
    assert_eq!(f.manager.strip_offset(), 32.0);
    f.manager.strip_swipe_end(&mut f.comp.state, 1500);
    assert_eq!(f.manager.strip_offset(), 0.0);
}

/// Outside scroll mode, or with no column, the swipe is not the strip's.
#[test]
fn strip_swipe_needs_scroll_mode_and_a_column() {
    let mut f = three_windows();
    assert!(!f
        .manager
        .strip_swipe_begin(&mut f.comp.state, 1000, SwipeTuning::default()));
    assert!(!f.manager.strip_swiping());
    f.manager.strip_swipe_update(&mut f.comp.state, 300.0, 1010);
    f.manager.strip_swipe_end(&mut f.comp.state, 1020);
    assert_eq!(f.manager.strip_offset(), 0.0);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f
        .manager
        .strip_swipe_begin(&mut f.comp.state, 1100, SwipeTuning::default()));
    // Leaving scroll mode drops the held swipe.
    f.manager.set_scroll(&mut f.comp.state, false);
    assert!(!f.manager.strip_swiping());
}

#[test]
fn super_wheel_is_the_clients_in_gnome_mode() {
    let mut f = three_windows();
    assert_eq!(f.manager.session_mode(), SessionMode::Gnome);
    let before_a = f.manager.geometry(f.id_a).unwrap();
    let before_b = f.manager.geometry(f.id_b).unwrap();
    let before_c = f.manager.geometry(f.id_c).unwrap();
    let focused = f.manager.model().focused();
    let home = f.manager.model().active_workspace();
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    axis(&mut f.manager, &mut f.comp, 0.0, 120.0);
    axis(&mut f.manager, &mut f.comp, 120.0, 0.0);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.strip_offset(), 0.0);
    assert_eq!(f.manager.model().focused(), focused);
    assert_eq!(f.manager.model().active_workspace(), home);
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), before_a);
    assert_eq!(f.manager.geometry(f.id_b).unwrap(), before_b);
    assert_eq!(f.manager.geometry(f.id_c).unwrap(), before_c);
}

#[test]
fn reentering_scroll_resets_strip_offset() {
    let mut f = three_windows();
    // Entering follows the focused column (gamma, at the end).
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert_eq!(f.manager.strip_offset(), 632.0);
    f.manager.scroll_strip_view(&mut f.comp.state, -120.0);
    assert_eq!(f.manager.strip_offset(), 512.0);
    assert_eq!(screen_xs(&f), (-496, 136, 768));
    // Re-entering forgets the scroll and follows focus afresh.
    f.manager.set_scroll(&mut f.comp.state, false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert_eq!(f.manager.strip_offset(), 632.0);
    assert_eq!(screen_xs(&f), (-616, 16, 648));
}

/// #1674: a window on another workspace was laid out at the active
/// workspace's view offset, so the overview drew it off its own card
/// (and in the active one). Another workspace's strip is laid out at
/// the view it shows once active, whatever the active offset is.
#[test]
fn another_workspaces_strip_is_laid_out_at_its_own_view() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    for id in [f.id_a, f.id_b, f.id_c] {
        assert!(f.manager.move_to_workspace(&mut f.comp.state, id, 1));
    }
    // Workspace 0 is active and empty: its view offset is 0.
    f.manager.set_scroll(&mut f.comp.state, false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert_eq!(f.manager.strip_offset(), 0.0);
    let resting = screen_xs(&f);
    // Becoming active scrolls to the focused column (gamma, at the end).
    assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
    assert_eq!(f.manager.strip_offset(), 632.0);
    assert_eq!(screen_xs(&f), (-616, 16, 648));
    assert_eq!(
        resting,
        (-616, 16, 648),
        "workspace 1's strip drawn at workspace 0's offset"
    );
    // The overview reports the same geometry for its card and thumbnail.
    let mut overview: Vec<_> = f
        .manager
        .overview_windows()
        .into_iter()
        .map(|w| (w.workspace, w.geometry.loc.x))
        .collect();
    overview.sort_by_key(|(_, x)| *x);
    assert_eq!(overview, vec![(1, -616), (1, 16), (1, 648)]);
}

#[test]
fn scroll_view_offset_is_restored_per_workspace() {
    let mut f = three_windows();
    let (conn_d, mut queue_d, mut client_d) = connect(&mut f.comp);
    map_toplevel(&mut f.comp, &conn_d, &mut queue_d, &mut client_d, "delta");
    f.manager.reconcile(&mut f.comp.state);
    sync_client(&mut f.comp, &conn_d, &mut queue_d, &mut client_d);
    let id_d = f
        .manager
        .model()
        .windows()
        .find(|window| window.title == "delta")
        .unwrap()
        .id;
    let (conn_e, mut queue_e, mut client_e) = connect(&mut f.comp);
    map_toplevel(&mut f.comp, &conn_e, &mut queue_e, &mut client_e, "epsilon");
    f.manager.reconcile(&mut f.comp.state);
    sync_client(&mut f.comp, &conn_e, &mut queue_e, &mut client_e);

    f.manager
        .set_strip_preferences(&mut f.comp.state, 24, vec![1.0], CenterFocusedColumn::Never);
    assert!(f.manager.move_to_workspace(&mut f.comp.state, f.id_c, 1));
    assert!(f.manager.move_to_workspace(&mut f.comp.state, id_d, 1));
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, R_KEYCODE]);

    assert!(f.manager.scroll_strip_view(&mut f.comp.state, 128.0));
    assert_eq!(f.manager.strip_offset(), 128.0);
    assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, R_KEYCODE]);
    assert!(f
        .manager
        .scroll_strip_view(&mut f.comp.state, 200.0 - f.manager.strip_offset()));
    assert_eq!(f.manager.strip_offset(), 200.0);

    assert!(f.manager.switch_workspace(&mut f.comp.state, 0));
    assert_eq!(f.manager.strip_offset(), 128.0);
    assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
    assert_eq!(f.manager.strip_offset(), 200.0);

    // Inserting before the active workspace shifts it to 2, where it must
    // keep the saved view it had at 1.
    assert!(f
        .manager
        .insert_workspace_and_move(&mut f.comp.state, f.id_a, 1));
    assert_eq!(f.manager.strip_offset(), 200.0);
    assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
    assert_eq!(f.manager.strip_offset(), 0.0);
    assert!(f.manager.switch_workspace(&mut f.comp.state, 2));
    assert_eq!(f.manager.strip_offset(), 200.0);
}

/// The top bar's position bar (#2010): the view's range and the focused
/// column follow a multi-column strip, per workspace, in scroll mode only.
#[test]
fn strip_view_position_follows_the_focused_column_and_the_view() {
    let mut f = three_windows();
    assert_eq!(f.manager.strip_view_position(&f.comp.state), None);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    let seen = |f: &ThreeFixture| {
        let view = f.manager.strip_view_position(&f.comp.state).unwrap();
        assert!(view.is_valid(), "{view:?}");
        (view.columns, view.focused, view.start, view.end)
    };
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    assert_eq!(seen(&f), (3, Some(0), 0, 669));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_c)));
    assert_eq!(seen(&f), (3, Some(2), 331, 1000));
    // Scrolling moves the view and leaves the focus.
    assert!(f.manager.scroll_strip_view(&mut f.comp.state, -316.0));
    assert_eq!(seen(&f), (3, Some(2), 165, 835));
    // A border counts toward the strip's width on both sides of each column
    // (#2027): the last one still ends the bar.
    let border = |f: &mut ThreeFixture, width| {
        f.manager.set_strip_border(
            &mut f.comp.state,
            FocusRing {
                width,
                ..FocusRing::border_default()
            },
        )
    };
    assert!(border(&mut f, 40));
    assert!(f.manager.scroll_strip_view(&mut f.comp.state, 5000.0));
    assert_eq!(seen(&f), (3, Some(2), 317, 1000));
    assert!(f.manager.scroll_strip_view(&mut f.comp.state, -5000.0));
    assert_eq!(seen(&f), (3, Some(2), 0, 683));
    assert!(border(&mut f, 0));
    // Two half-width columns fit; the other workspace has its own strip.
    assert!(f.manager.move_to_workspace(&mut f.comp.state, f.id_c, 1));
    let (columns, _, start, end) = seen(&f);
    assert_eq!((columns, start, end), (2, 0, 1000));
    assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
    let (columns, _, start, end) = seen(&f);
    assert_eq!((columns, start, end), (1, 0, 1000));
    assert!(f.manager.set_scroll(&mut f.comp.state, false));
    assert_eq!(f.manager.strip_view_position(&f.comp.state), None);
}

#[test]
fn leaving_scroll_raises_focus_and_reentering_keeps_columns() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    // Focus in the strip never reorders it: alpha stays the first column.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    let (a, b, c) = screen_xs(&f);
    assert!(a < b && b < c, "columns out of order: {:?}", (a, b, c));
    // Back in floating, the focused window is on top (#1675).
    assert!(f.manager.set_scroll(&mut f.comp.state, false));
    assert_eq!(f.manager.stacking_order().last(), Some(&f.id_a));
    // Re-entering brings the columns back in their order, not the
    // floating stack's.
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    let (a2, b2, c2) = screen_xs(&f);
    assert!(a2 < b2 && b2 < c2, "columns reordered: {:?}", (a2, b2, c2));
    assert_eq!((b2 - a2, c2 - b2), (b - a, c - b));
}

#[test]
fn scroll_maximize_joins_strip_as_column() {
    let mut f = layout_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_b.configure_sizes.clear();
    f.client_b.configure_states.clear();

    let original = f.manager.geometry(f.id_b).unwrap();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_b, true));
    assert_eq!(f.manager.window_layout(f.id_b), Some(WindowLayout::Strip));
    let col = f.manager.geometry(f.id_b).unwrap();
    assert_eq!((col.loc.x, col.loc.y), (16, 48));
    assert_eq!((col.size.w, col.size.h), (1248, 736));
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.configure_sizes.last() == Some(&(1248, 736))
    });
    assert!(has_state(f.client_b.configure_states.last().unwrap(), 1));

    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_b, false));
    assert_eq!(f.manager.window_layout(f.id_b), Some(WindowLayout::Strip));
    let restored = f.manager.geometry(f.id_b).unwrap();
    assert_eq!(restored.size, original.size);
    assert_eq!(restored.loc.y, original.loc.y);
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.configure_sizes.last() == Some(&(original.size.w, original.size.h))
    });
    assert!(!has_state(f.client_b.configure_states.last().unwrap(), 1));
    assert!(!f.manager.set_maximized(&mut f.comp.state, 999, true));

    // The column size is advertised with no Maximized state.
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.configure_sizes.last() == Some(&(616, 736))
    });
    let states = f
        .client_b
        .configure_states
        .last()
        .expect("strip configure must advertise state");
    assert!(
        !has_state(states, 1),
        "scroll column advertised Maximized: {states:?}"
    );
}

#[test]
fn scroll_fullscreen_covers_output_and_restores_column() {
    let mut f = layout_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_b.configure_sizes.clear();
    f.client_b.configure_states.clear();

    // Fullscreen covers the output, including the panel strip.
    assert!(f.manager.set_fullscreen(&mut f.comp.state, f.id_b, true));
    assert!(f.manager.is_fullscreen(f.id_b));
    let fullscreen = f.manager.geometry(f.id_b).unwrap();
    assert_eq!((fullscreen.loc.x, fullscreen.loc.y), (0, 0));
    assert_eq!((fullscreen.size.w, fullscreen.size.h), (1280, 800));
    assert_eq!(
        f.manager
            .fullscreen_outputs(&f.comp.state.output_slices())
            .len(),
        1
    );
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.configure_sizes.last() == Some(&(1280, 800))
    });
    assert!(has_state(
        f.client_b
            .configure_states
            .last()
            .expect("fullscreen configure must advertise state"),
        2
    ));
    // Un-fullscreen restores the column and its previous preset width.
    assert!(f.manager.set_fullscreen(&mut f.comp.state, f.id_b, false));
    assert_eq!(f.manager.window_layout(f.id_b), Some(WindowLayout::Strip));
    let col = f.manager.geometry(f.id_b).unwrap();
    assert_eq!((col.loc.x, col.loc.y), (648, 48));
    assert_eq!((col.size.w, col.size.h), (616, 736));
    assert!(!f.manager.is_fullscreen(f.id_b));
    assert!(f
        .manager
        .fullscreen_outputs(&f.comp.state.output_slices())
        .is_empty());
    assert!(!f.manager.set_fullscreen(&mut f.comp.state, 999, true));

    // Fullscreen is advertised, then withdrawn after restoring the column.
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.configure_sizes.last() == Some(&(616, 736))
    });
    let states = f
        .client_b
        .configure_states
        .last()
        .expect("strip configure must advertise state");
    assert!(
        !has_state(states, 2),
        "restored scroll column still advertises Fullscreen: {states:?}"
    );
}

#[test]
fn scroll_super_shift_f_toggles_fullscreen_and_restores_column() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    let column = f.manager.geometry(f.id_b).unwrap();

    chord3(&mut f, &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, F_KEYCODE]);
    assert!(f.manager.is_fullscreen(f.id_b));
    let fullscreen = f.manager.geometry(f.id_b).unwrap();
    assert_eq!((fullscreen.loc.x, fullscreen.loc.y), (0, 0));
    assert_eq!((fullscreen.size.w, fullscreen.size.h), (1280, 800));
    assert!(f.manager.is_fullscreen(f.id_b));
    assert!(!f.client_b.keys.contains(&(F_KEYCODE, true)));

    chord3(&mut f, &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, F_KEYCODE]);
    assert_eq!(f.manager.window_layout(f.id_b), Some(WindowLayout::Strip));
    assert_eq!(f.manager.geometry(f.id_b).unwrap(), column);
    assert!(!f.manager.is_fullscreen(f.id_b));
}

/// niri's `toggle-windowed-fullscreen` (#2029): Super+Ctrl+Shift+F tells
/// the client it is fullscreen while its window stays the same column.
#[test]
fn scroll_windowed_fullscreen_tells_the_client_and_keeps_the_column() {
    const CHORD: [u32; 4] = [
        SUPER_LEFT_KEYCODE,
        CTRL_LEFT_KEYCODE,
        SHIFT_LEFT_KEYCODE,
        F_KEYCODE,
    ];
    /// Whether B's last configure said Fullscreen, once B is synced.
    fn told(f: &mut ThreeFixture) -> bool {
        sync_three(f);
        has_state(f.client_b.configure_states.last().unwrap(), 2)
    }
    /// B is an ordinary column, whatever its client was told.
    fn assert_column(f: &ThreeFixture, rects: [Rectangle<i32, Logical>; 3]) {
        assert_eq!(f.manager.window_layout(f.id_b), Some(WindowLayout::Strip));
        assert_eq!(rects3(f), rects);
        assert!(!f.manager.is_fullscreen(f.id_b));
        assert!(f
            .manager
            .fullscreen_outputs(&f.comp.state.output_slices())
            .is_empty());
    }
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    let floating = rects3(&f);

    // Floating windows have no windowed fullscreen: the keys are theirs.
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    clear_three(&mut f);
    chord3(&mut f, &CHORD);
    sync_three(&mut f);
    assert!(f.client_b.keys.contains(&(F_KEYCODE, true)));
    assert!(!f.manager.is_windowed_fullscreen(f.id_b));

    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    let columns = rects3(&f);
    assert!(!told(&mut f));
    clear_three(&mut f);

    // On: Fullscreen at the column's own size, and only for B.
    chord3(&mut f, &CHORD);
    assert!(told(&mut f));
    assert!(f.manager.is_windowed_fullscreen(f.id_b));
    assert_column(&f, columns);
    assert_eq!(
        f.client_b.configure_sizes.last(),
        Some(&(columns[1].size.w, columns[1].size.h))
    );
    assert!(!f.client_b.keys.contains(&(F_KEYCODE, true)));
    assert!(!f.manager.is_windowed_fullscreen(f.id_a));

    // Losing focus and re-laying out the strip keep it.
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    assert!(told(&mut f));
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, F_KEYCODE]);
    assert!(told(&mut f));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, F_KEYCODE]);
    assert!(told(&mut f));
    assert_column(&f, columns);

    // Off again.
    chord3(&mut f, &CHORD);
    assert!(!told(&mut f));
    assert!(!f.manager.is_windowed_fullscreen(f.id_b));
    assert_column(&f, columns);

    // The client's own unfullscreen request clears it.
    chord3(&mut f, &CHORD);
    assert!(told(&mut f));
    f.client_b.toplevel.as_ref().unwrap().unset_fullscreen();
    f.queue_b.flush().unwrap();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    assert!(!told(&mut f));
    assert!(!f.manager.is_windowed_fullscreen(f.id_b));
    assert_column(&f, columns);

    // Real fullscreen replaces it, and leaves an ordinary column; from
    // real fullscreen the chord goes straight to the windowed one.
    chord3(&mut f, &CHORD);
    for _ in 0..2 {
        chord3(&mut f, &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, F_KEYCODE]);
        assert!(!f.manager.is_windowed_fullscreen(f.id_b));
    }
    assert!(!told(&mut f));
    assert_column(&f, columns);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, F_KEYCODE]);
    assert!(f.manager.is_fullscreen(f.id_b));
    chord3(&mut f, &CHORD);
    assert!(told(&mut f));
    assert!(f.manager.is_windowed_fullscreen(f.id_b));
    assert_column(&f, columns);

    // Leaving scroll mode clears it for good.
    assert!(f.manager.set_scroll(&mut f.comp.state, false));
    assert!(!told(&mut f));
    assert!(!f.manager.is_windowed_fullscreen(f.id_b));
    assert_eq!(rects3(&f), floating);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(!told(&mut f));
    assert!(!f.manager.is_windowed_fullscreen(f.id_b));

    // Unknown windows have none.
    assert!(!f
        .manager
        .set_windowed_fullscreen(&mut f.comp.state, 999, true));
}

/// The blur behind a windowed fullscreen column has square corners, as a
/// client told it is fullscreen draws them; an ordinary column's are
/// rounded (#2029, #1871).
#[test]
fn scroll_windowed_fullscreen_squares_the_blur_behind_the_column() {
    use tuna_compositor::background_effect::WindowBlurPolicy;
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    // The policy blurs behind windows with an app id only.
    let toplevel = f.client_b.toplevel.as_ref().unwrap();
    toplevel.set_app_id("org.tuna.Blurred".into());
    f.queue_b.flush().unwrap();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    let policy = WindowBlurPolicy {
        all: true,
        ..WindowBlurPolicy::default()
    };
    // The number of rectangles in B's blur region: one when it is square.
    let pieces = |f: &ThreeFixture| {
        let surface = f.manager.surface_of(f.id_b).unwrap();
        let blurred = f.manager.blurred_windows(&policy);
        let (_, region) = blurred.iter().find(|(s, _)| *s == surface).unwrap();
        region.len()
    };
    assert!(pieces(&f) > 1);
    for (on, square) in [(true, true), (false, false)] {
        assert!(f
            .manager
            .set_windowed_fullscreen(&mut f.comp.state, f.id_b, on));
        assert_eq!(pieces(&f) == 1, square);
    }
}

/// B as a windowed fullscreen column whose client then named A its parent;
/// the strip has not followed the change yet.
fn windowed_fullscreen_column_gaining_a_parent() -> ThreeFixture {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f
        .manager
        .set_windowed_fullscreen(&mut f.comp.state, f.id_b, true));
    sync_three(&mut f);
    assert!(has_state(f.client_b.configure_states.last().unwrap(), 2));
    // The fixture's clients are separate connections, so set the parent
    // as an xdg-foreign import would.
    let surface = |f: &ThreeFixture, id| f.manager.surface_of(id).unwrap();
    let (parent, child) = (surface(&f, f.id_a), surface(&f, f.id_b));
    set_toplevel_parent(&child, Some(parent));
    f
}

/// Set or clear a toplevel's parent, across clients.
fn set_toplevel_parent(
    child: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    parent: Option<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
) {
    smithay::wayland::compositor::with_states(child, |states| {
        states
            .data_map
            .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
            .unwrap()
            .lock()
            .unwrap()
            .parent = parent;
    });
}

/// B is no longer told Fullscreen, and does not become so again as a column.
fn assert_windowed_fullscreen_ended(f: &mut ThreeFixture) {
    sync_three(f);
    assert!(!has_state(f.client_b.configure_states.last().unwrap(), 2));
    assert!(!f.manager.is_windowed_fullscreen(f.id_b));
    let child = f.manager.surface_of(f.id_b).unwrap();
    set_toplevel_parent(&child, None);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_b, false));
    sync_three(f);
    assert_eq!(f.manager.window_layout(f.id_b), Some(WindowLayout::Strip));
    assert!(!has_state(f.client_b.configure_states.last().unwrap(), 2));
    assert!(!f.manager.is_windowed_fullscreen(f.id_b));
}

/// A column that gains a parent leaves the strip as a floating dialog, and
/// its windowed fullscreen ends there (#2029).
#[test]
fn scroll_windowed_fullscreen_ends_when_the_column_becomes_a_dialog() {
    let mut f = windowed_fullscreen_column_gaining_a_parent();
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Floating)
    );
    assert_windowed_fullscreen_ended(&mut f);
}

/// Maximized or tiled before the strip follows its new parent, the column
/// goes straight to that layout, without the windowed fullscreen (#2029).
#[test]
fn scroll_windowed_fullscreen_ends_when_the_column_is_maximized_or_tiled() {
    for layout in [WindowLayout::Maximized, WindowLayout::Tiled(TileSide::Left)] {
        let mut f = windowed_fullscreen_column_gaining_a_parent();
        assert!(match layout {
            WindowLayout::Tiled(side) => f.manager.set_tiled(&mut f.comp.state, f.id_b, side),
            _ => f.manager.set_maximized(&mut f.comp.state, f.id_b, true),
        });
        assert_eq!(f.manager.window_layout(f.id_b), Some(layout));
        assert_windowed_fullscreen_ended(&mut f);
    }
}

#[test]
fn scroll_tile_reresolves_to_column() {
    let mut f = layout_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));

    // Tiling mid-scroll is already a column, so both sides re-resolve
    // to the strip instead of splitting the work area into halves.
    assert!(f
        .manager
        .set_tiled(&mut f.comp.state, f.id_b, TileSide::Left));
    assert_eq!(f.manager.window_layout(f.id_b), Some(WindowLayout::Strip));
    let col = f.manager.geometry(f.id_b).unwrap();
    assert_eq!((col.loc.x, col.loc.y), (648, 48));
    assert_eq!((col.size.w, col.size.h), (616, 736));
    assert!(f
        .manager
        .set_tiled(&mut f.comp.state, f.id_b, TileSide::Right));
    assert_eq!(f.manager.window_layout(f.id_b), Some(WindowLayout::Strip));
    assert_eq!(f.manager.geometry(f.id_b).unwrap(), col);
    assert!(!f.manager.set_tiled(&mut f.comp.state, 999, TileSide::Left));
}

#[test]
fn scroll_map_lands_directly_in_strip() {
    let mut f = layout_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);

    // Mapping mid-scroll lands directly in the strip: the third
    // window extends the column sequence instead of cascading.
    let (conn_c, mut queue_c, mut client_c) = connect(&mut f.comp);
    map_toplevel(&mut f.comp, &conn_c, &mut queue_c, &mut client_c, "gamma");
    f.manager.reconcile(&mut f.comp.state);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    sync_client(&mut f.comp, &conn_c, &mut queue_c, &mut client_c);
    let id_c = f
        .manager
        .model()
        .windows()
        .find(|w| w.title == "gamma")
        .unwrap()
        .id;
    for id in [f.id_a, f.id_b, id_c] {
        assert_eq!(f.manager.window_layout(id), Some(WindowLayout::Strip));
        let geo = f.manager.geometry(id).unwrap();
        assert_eq!((geo.loc.y, geo.size.w, geo.size.h), (48, 616, 736));
    }
    let mut xs: Vec<i32> = [f.id_a, f.id_b, id_c]
        .into_iter()
        .map(|id| f.manager.geometry(id).unwrap().loc.x)
        .collect();
    xs.sort();
    assert_eq!(xs, vec![-616, 16, 648]);

    // The strip size is advertised with no managed xdg state.
    pump(&mut f.comp, &mut queue_c, &mut client_c, |c| {
        c.configure_sizes.last() == Some(&(616, 736))
    });
    let states = client_c
        .configure_states
        .last()
        .expect("strip configure must advertise state");
    assert!(
        !has_state(states, 1) && !has_state(states, 2),
        "mapped strip column advertised a managed state: {states:?}"
    );
}

#[test]
fn scroll_client_maximize_keeps_column_and_fullscreen_restores_it() {
    let mut f = layout_windows();
    let floating = f.manager.geometry(f.id_b).unwrap();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_b.configure_sizes.clear();
    f.client_b.configure_states.clear();

    let original = f.manager.geometry(f.id_b).unwrap();
    f.client_b.toplevel.as_ref().unwrap().set_maximized();
    f.queue_b.flush().unwrap();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.window_layout(f.id_b), Some(WindowLayout::Strip));
    let col = f.manager.geometry(f.id_b).unwrap();
    assert_eq!((col.loc.x, col.loc.y), (16, 48));
    assert_eq!((col.size.w, col.size.h), (1248, 736));
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.configure_sizes.last() == Some(&(1248, 736))
    });
    assert!(has_state(
        f.client_b
            .configure_states
            .last()
            .expect("client maximize request must advertise state"),
        1
    ));

    f.client_b.toplevel.as_ref().unwrap().unset_maximized();
    f.queue_b.flush().unwrap();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.window_layout(f.id_b), Some(WindowLayout::Strip));
    let restored = f.manager.geometry(f.id_b).unwrap();
    assert_eq!(restored.size, original.size);
    assert_eq!(restored.loc.y, original.loc.y);
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.configure_sizes.last() == Some(&(original.size.w, original.size.h))
    });
    assert!(
        !has_state(
            f.client_b
                .configure_states
                .last()
                .expect("client unmaximize request must advertise state"),
            1
        ),
        "restored scroll column still advertises Maximized"
    );

    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_b, true));
    let maximized = f.manager.geometry(f.id_b).unwrap();
    assert!(f.manager.set_scroll(&mut f.comp.state, false));
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Floating)
    );
    assert_eq!(f.manager.geometry(f.id_b).unwrap(), floating);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert_eq!(f.manager.window_layout(f.id_b), Some(WindowLayout::Strip));
    assert_eq!(f.manager.geometry(f.id_b).unwrap(), maximized);
    assert!(f.manager.is_maximized(f.id_b));
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_b, false));
    let restored = f.manager.geometry(f.id_b).unwrap();
    assert_eq!(restored.size, original.size);
    assert_eq!(restored.loc.y, original.loc.y);

    f.client_b
        .toplevel
        .as_ref()
        .unwrap()
        .set_fullscreen(None::<&wayland_client::protocol::wl_output::WlOutput>);
    f.queue_b.flush().unwrap();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.is_fullscreen(f.id_b));
    let fullscreen = f.manager.geometry(f.id_b).unwrap();
    assert_eq!((fullscreen.loc.x, fullscreen.loc.y), (0, 0));
    assert_eq!((fullscreen.size.w, fullscreen.size.h), (1280, 800));
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.configure_sizes.last() == Some(&(1280, 800))
    });
    assert!(has_state(
        f.client_b
            .configure_states
            .last()
            .expect("client fullscreen request must advertise state"),
        2
    ));

    f.client_b.toplevel.as_ref().unwrap().unset_fullscreen();
    f.queue_b.flush().unwrap();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.window_layout(f.id_b), Some(WindowLayout::Strip));
    let restored = f.manager.geometry(f.id_b).unwrap();
    assert_eq!(restored.size, original.size);
    assert_eq!(restored.loc.y, original.loc.y);
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.configure_sizes.last() == Some(&(original.size.w, original.size.h))
    });
    assert!(
        !has_state(
            f.client_b
                .configure_states
                .last()
                .expect("unfullscreen configure must advertise state"),
            2
        ),
        "restored scroll column still advertises Fullscreen"
    );
}

#[test]
fn gnome_maximized_toggle_scroll_restores_floating_exact() {
    let mut f = layout_windows();
    let before_a = f.manager.geometry(f.id_a).unwrap();
    let before_b = f.manager.geometry(f.id_b).unwrap();

    // Maximizing in gnome stashes the floating geometry; toggling to
    // scroll keeps that stash alive underneath the strip column.
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, true));
    assert_eq!(
        f.manager.window_layout(f.id_a),
        Some(WindowLayout::Maximized)
    );
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert_eq!(f.manager.session_mode(), SessionMode::Scroll);
    assert_eq!(f.manager.window_layout(f.id_a), Some(WindowLayout::Strip));
    let col = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((col.loc.x, col.loc.y), (16, 48));
    assert_eq!((col.size.w, col.size.h), (616, 736));

    // Toggling back restores the exact floating geometry stashed
    // before the gnome maximize.
    assert!(f.manager.set_scroll(&mut f.comp.state, false));
    assert_eq!(f.manager.session_mode(), SessionMode::Gnome);
    assert_eq!(
        f.manager.window_layout(f.id_a),
        Some(WindowLayout::Floating)
    );
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), before_a);
    assert_eq!(f.manager.geometry(f.id_b).unwrap(), before_b);
}

#[test]
fn gnome_client_fullscreen_request_applies_on_reconcile() {
    let mut f = layout_windows();
    f.client_b
        .toplevel
        .as_ref()
        .unwrap()
        .set_fullscreen(None::<&wayland_client::protocol::wl_output::WlOutput>);
    f.queue_b.flush().unwrap();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Fullscreen)
    );
    let full = f.manager.geometry(f.id_b).unwrap();
    assert_eq!((full.loc.x, full.loc.y), (0, 0));
    assert_eq!((full.size.w, full.size.h), (1280, 800));
    // And back off again through the protocol.
    f.client_b.toplevel.as_ref().unwrap().unset_fullscreen();
    f.queue_b.flush().unwrap();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Floating)
    );
}

#[test]
fn fullscreen_corner_guard_tracks_real_requests_visibility_and_geometry() {
    let mut f = layout_windows();
    let corner = (1.0, 1.0).into();
    assert!(!f.manager.fullscreen_at(corner));
    f.client_b
        .toplevel
        .as_ref()
        .unwrap()
        .set_fullscreen(None::<&wayland_client::protocol::wl_output::WlOutput>);
    f.queue_b.flush().unwrap();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.fullscreen_at(corner));
    for pos in [(-1.0, 1.0), (1280.0, 1.0), (1.0, 800.0), (f64::NAN, 1.0)] {
        assert!(!f.manager.fullscreen_at(pos.into()));
    }
    f.client_b.toplevel.as_ref().unwrap().unset_fullscreen();
    f.queue_b.flush().unwrap();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    assert!(!f.manager.fullscreen_at(corner));
    f.client_b
        .toplevel
        .as_ref()
        .unwrap()
        .set_fullscreen(None::<&wayland_client::protocol::wl_output::WlOutput>);
    f.queue_b.flush().unwrap();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.fullscreen_at(corner));
    assert!(f.manager.move_to_workspace(&mut f.comp.state, f.id_b, 1));
    assert!(!f.manager.fullscreen_at(corner));
    assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
    assert!(f.manager.fullscreen_at(corner));
    assert!(f.manager.minimize(&mut f.comp.state, f.id_b));
    assert!(!f.manager.fullscreen_at(corner));
}

/// The outputs whose top bar hides (#1894): the topmost window there is
/// fullscreen. A window raised over it, un-fullscreening, another
/// workspace and minimizing each bring the bar back.
#[test]
fn fullscreen_outputs_follow_the_topmost_window_on_each_output() {
    let mut f = layout_windows();
    let outputs = f.comp.state.output_slices();
    assert_eq!(outputs.len(), 1);
    let name = outputs[0].0.clone();
    assert!(f.manager.fullscreen_outputs(&outputs).is_empty());
    f.client_b
        .toplevel
        .as_ref()
        .unwrap()
        .set_fullscreen(None::<&wayland_client::protocol::wl_output::WlOutput>);
    f.queue_b.flush().unwrap();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    assert_eq!(f.manager.fullscreen_outputs(&outputs), vec![name.clone()]);
    // An output it does not reach stays out.
    let away = [(
        "away".to_owned(),
        smithay::utils::Rectangle::new((1280, 0).into(), (800, 600).into()),
    )];
    assert!(f.manager.fullscreen_outputs(&away).is_empty());
    // A normal window raised over it shows the bar again.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    assert!(f.manager.fullscreen_outputs(&outputs).is_empty());
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    assert_eq!(f.manager.fullscreen_outputs(&outputs), vec![name.clone()]);
    assert!(f.manager.move_to_workspace(&mut f.comp.state, f.id_b, 1));
    assert!(f.manager.fullscreen_outputs(&outputs).is_empty());
    assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
    assert_eq!(f.manager.fullscreen_outputs(&outputs), vec![name.clone()]);
    f.client_b.toplevel.as_ref().unwrap().unset_fullscreen();
    f.queue_b.flush().unwrap();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.fullscreen_outputs(&outputs).is_empty());
}

/// No R press reached any client: preset-cycle presses are consumed
/// and only releases (plus bare modifiers) are observed.
fn assert_no_r_press(f: &ThreeFixture) {
    for (name, client) in [
        ("alpha", &f.client_a),
        ("beta", &f.client_b),
        ("gamma", &f.client_c),
    ] {
        assert!(
            !client
                .keys
                .iter()
                .any(|(key, pressed)| *key == R_KEYCODE && *pressed),
            "{name} observed a consumed R press: {:?}",
            client.keys
        );
    }
    assert!(
        [&f.client_a, &f.client_b, &f.client_c]
            .iter()
            .any(|c| c.keys.contains(&(R_KEYCODE, false))),
        "R release must still reach a client",
    );
}

#[test]
fn scroll_preset_forward_cycles_and_wraps() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    sync_three(&mut f);
    clear_three(&mut f);
    // Preset widths on the 1280px work area via the gaps-twice
    // formula (((1280 - 16) * p) as i32 - 16): 1/3 -> 405,
    // 1/2 -> 616, 2/3 -> 826.
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.w, 616);

    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    // 1/2 -> 2/3: the focused column widens and later columns shift
    // right (beta 826 + 16 = 842, gamma 842 + 616 + 16 = 1474).
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.w, 826);
    assert_eq!(column_xs(&f), (0, 842, 1474));
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    // 2/3 -> 1/3: beta 405 + 16 = 421, gamma 421 + 616 + 16 = 1053.
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.w, 405);
    assert_eq!(column_xs(&f), (0, 421, 1053));
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    // 1/3 -> 1/2 wraps back to the default strip geometry.
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.w, 616);
    assert_eq!(column_xs(&f), (0, 632, 1264));
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);

    // Full work height throughout the cycle.
    for id in [f.id_a, f.id_b, f.id_c] {
        let geo = f.manager.geometry(id).unwrap();
        assert_eq!((geo.loc.y, geo.size.h), (48, 736));
        assert_eq!(f.manager.window_layout(id), Some(WindowLayout::Strip));
    }
    sync_three(&mut f);
    assert_no_r_press(&f);
}

#[test]
fn scroll_preset_backward_cycles() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    sync_three(&mut f);
    clear_three(&mut f);

    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    // 1/2 -> 1/3 backward from the default.
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.w, 405);
    assert_eq!(column_xs(&f), (0, 421, 1053));
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    // 1/3 -> 2/3 wraps backward past the start.
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.w, 826);
    assert_eq!(column_xs(&f), (0, 842, 1474));
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    // 2/3 -> 1/2 returns to the default.
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.w, 616);
    assert_eq!(column_xs(&f), (0, 632, 1264));
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);

    sync_three(&mut f);
    assert_no_r_press(&f);
}

#[test]
fn scroll_preset_cycle_keeps_other_columns() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    sync_three(&mut f);
    clear_three(&mut f);

    // Give beta a 2/3 preset first: alpha 616 at 0, beta 826 at 632,
    // gamma 616 at 632 + 826 + 16 = 1474.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(f.manager.geometry(f.id_b).unwrap().size.w, 826);
    assert_eq!(column_xs(&f), (0, 632, 1474));
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);

    // Cycling alpha leaves beta's preset (and gamma's default) alone:
    // alpha 826 at 0, beta 826 at 842, gamma 616 at 842 + 826 + 16.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.w, 826);
    assert_eq!(f.manager.geometry(f.id_b).unwrap().size.w, 826);
    assert_eq!(f.manager.geometry(f.id_c).unwrap().size.w, 616);
    assert_eq!(column_xs(&f), (0, 842, 1684));
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);

    sync_three(&mut f);
    assert_no_r_press(&f);
}

#[test]
fn gnome_super_r_forwards_to_client() {
    let mut f = layout_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_b.keys.clear();
    let before_a = f.manager.geometry(f.id_a).unwrap();
    let before_b = f.manager.geometry(f.id_b).unwrap();

    // No R binding in gnome mode: the press forwards untouched and
    // nothing re-lays out.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(f.manager.session_mode(), SessionMode::Gnome);
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Floating)
    );
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), before_a);
    assert_eq!(f.manager.geometry(f.id_b).unwrap(), before_b);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);

    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(
        f.client_b
            .keys
            .iter()
            .filter(|(key, _)| *key == R_KEYCODE)
            .copied()
            .collect::<Vec<_>>(),
        vec![(R_KEYCODE, true), (R_KEYCODE, false)],
        "gnome R must reach the client whole, got: {:?}",
        f.client_b.keys
    );
}

#[test]
fn scroll_preset_survives_toggle_and_restores_floating() {
    let mut f = layout_windows();
    let before_a = f.manager.geometry(f.id_a).unwrap();
    let before_b = f.manager.geometry(f.id_b).unwrap();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_a.keys.clear();

    // Cycle the focused column to 2/3 through the real chord.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.w, 826);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);

    // Toggling back restores the exact floating geometry cycled
    // columns stashed on entry.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, T_KEYCODE);
    assert_eq!(f.manager.session_mode(), SessionMode::Gnome);
    release(&mut f.manager, &mut f.comp, T_KEYCODE);
    release(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(
        f.manager.window_layout(f.id_a),
        Some(WindowLayout::Floating)
    );
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), before_a);
    assert_eq!(f.manager.geometry(f.id_b).unwrap(), before_b);

    // Re-entering scroll remembers the preset choice: alpha is still
    // 2/3 wide with beta at 16 + 826 + 16 = 858.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, T_KEYCODE);
    assert_eq!(f.manager.session_mode(), SessionMode::Scroll);
    release(&mut f.manager, &mut f.comp, T_KEYCODE);
    release(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.w, 826);
    assert_eq!(f.manager.geometry(f.id_b).unwrap().size.w, 616);
    assert_eq!(
        (
            f.manager.geometry(f.id_a).unwrap().loc.x,
            f.manager.geometry(f.id_b).unwrap().loc.x
        ),
        (16, 858)
    );
}

#[test]
fn new_columns_open_right_of_focus_and_the_view_follows_like_niri() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    assert_eq!(f.manager.strip_offset(), 0.0);

    // A window mapped mid-strip opens right of the focused column (niri),
    // takes focus, and shows whole without the view moving.
    let (conn_d, mut queue_d, mut client_d) = connect(&mut f.comp);
    map_toplevel(&mut f.comp, &conn_d, &mut queue_d, &mut client_d, "delta");
    f.manager.reconcile(&mut f.comp.state);
    let id_d = f
        .manager
        .model()
        .windows()
        .find(|w| w.title == "delta")
        .unwrap()
        .id;
    assert_eq!(f.manager.model().focused(), Some(id_d));
    let along = |f: &ThreeFixture, id| {
        f.manager.geometry(id).unwrap().loc.x + f.manager.strip_offset() as i32 - 16
    };
    assert_eq!(
        [f.id_a, id_d, f.id_b, f.id_c].map(|id| along(&f, id)),
        [0, 632, 1264, 1896]
    );
    assert_eq!(f.manager.strip_offset(), 0.0);
    assert_eq!(f.manager.geometry(id_d).unwrap().loc.x, 648);

    // Focusing the far column scrolls the least that shows it whole: it
    // ends a gap from the right edge.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_c)));
    assert_eq!(f.manager.strip_offset(), 1264.0);
    let gamma = f.manager.geometry(f.id_c).unwrap();
    assert_eq!(gamma.loc.x + gamma.size.w, 1280 - 16);
    // And back to the first: it starts a gap from the left edge.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    assert_eq!(f.manager.strip_offset(), 0.0);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().loc.x, 16);
}

#[test]
fn scroll_preset_shrink_reclamps_offset() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_c)));
    // Three 616-wide columns with 16px gaps between and at both ends
    // total 1912px on a 1280px work area: the view sits at the 632px
    // max, following gamma.
    f.manager.scroll_strip_view(&mut f.comp.state, 100_000.0);
    assert_eq!(f.manager.strip_offset(), 632.0);
    assert_eq!(screen_xs(&f), (-616, 16, 648));
    sync_three(&mut f);
    clear_three(&mut f);

    // Cycling the focused last column narrower (1/2 -> 1/3 = 405)
    // shrinks the strip to 616 + 616 + 405 + 4 * 16 = 1701px, so the
    // max scroll drops to 421px and the stranded offset re-clamps:
    // alpha 16 - 421, beta 648 - 421 = 227, gamma 1280 - 421.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(f.manager.geometry(f.id_c).unwrap().size.w, 405);
    assert_eq!(f.manager.strip_offset(), 421.0);
    assert_eq!(screen_xs(&f), (-405, 227, 859));
    assert_eq!(f.manager.model().focused(), Some(f.id_c));
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);

    // No blank tail: the last column ends a gap from the work edge.
    let gamma = f.manager.geometry(f.id_c).unwrap();
    assert_eq!((gamma.loc.y, gamma.size.h), (48, 736));
    assert_eq!(gamma.loc.x + gamma.size.w, 1280 - 16);
    sync_three(&mut f);
    assert_no_r_press(&f);
}

/// Unified handles: every managed entry holds the toolkit's `Window`
/// on its native variant, one distinct live surface per client.
#[test]
fn managed_entries_hold_unified_window_handles() {
    let f = two_windows();
    let visible = f.manager.visible_windows();
    assert_eq!(visible.len(), 2);
    for (window, _geometry) in &visible {
        assert!(window.is_wayland());
        assert!(window.alive());
        assert!(window.wl_surface().is_some());
        assert!(window.toplevel().is_some());
        assert!(matches!(
            window.underlying_surface(),
            WindowSurface::Wayland(_)
        ));
    }
    // One distinct underlying surface per entry: the handles track
    // alpha's and beta's own surfaces, not one shared handle.
    let ids: Vec<_> = visible
        .iter()
        .map(|(window, _)| window.toplevel().unwrap().wl_surface().id())
        .collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
}

/// One reconcile path end to end for native entries through the
/// unified type: reconcile maps, focus targets, polite close asks,
/// and the next reconcile after client exit drops the entry with
/// focus falling back to the sibling.
#[test]
fn unified_round_trip_reconcile_focus_close_reconcile() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    assert_eq!(f.manager.model().focused(), Some(f.id_a));

    // Polite close through the unified handle: the client observes
    // the request, but the live entry stays managed until it exits.
    assert!(f.manager.close_window(f.id_a));
    pump(&mut f.comp, &mut f.queue_a, &mut f.client_a, |c| {
        c.close_requested
    });
    assert!(f.client_a.close_requested);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.model().window(f.id_a).is_some());

    // Client exit: the alive sweep drops the entry on the next
    // reconcile and focus falls back to beta.
    drop((f.conn_a, f.queue_a, f.client_a));
    f.comp.pump();
    f.comp.pump();
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.model().window(f.id_a).is_none());
    assert!(f.manager.geometry(f.id_a).is_none());
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    assert_eq!(f.manager.visible_windows().len(), 1);
    assert!(!f.manager.close_window(f.id_a));
}

#[test]
fn picking_a_window_in_the_overview_survives_the_close() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));

    // Third client: the shell overview layer surface.
    let (conn_c, mut queue_c, mut client_c) = connect_shell(&mut f.comp);
    let qh_c = queue_c.handle();
    let surface_c = client_c
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh_c, ());
    let layer_c = client_c.layer_shell.as_ref().unwrap().get_layer_surface(
        &surface_c,
        None,
        Layer::Top,
        OVERVIEW_NAMESPACE.to_owned(),
        &qh_c,
        (),
    );
    layer_c.set_size(0, 200);
    layer_c.set_anchor(Anchor::Top | Anchor::Left | Anchor::Right);
    layer_c.set_exclusive_zone(0);
    surface_c.commit();
    client_c.overview_layer = Some(layer_c);
    client_c.synced = false;
    conn_c.display().sync(&qh_c, ());
    pump(&mut f.comp, &mut queue_c, &mut client_c, |c| c.synced);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.comp.state.overview_surface().is_some());
    assert!(client_c.overview_layer.is_some());
    assert!(!f.manager.overview_focus_held());

    // Opening the overview parks focus: the model unfocuses and keys
    // reach the overview surface owner, not the windows.
    f.manager.set_overview_open(true);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.overview_focus_held());
    assert_eq!(f.manager.model().focused(), None);
    // A preview pick (or dash/search activation) while parked: the
    // chosen window, not the pre-overview one, is focused on close.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    assert_eq!(f.manager.model().focused(), None, "still parked while open");
    f.manager.set_overview_open(false);
    f.manager.reconcile(&mut f.comp.state);
    assert!(!f.manager.overview_focus_held());
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    drop((conn_c, queue_c, client_c));
}

#[test]
fn a_window_launched_from_the_overview_is_focused_when_it_closes() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));

    // Third client: the shell overview layer surface.
    let (conn_c, mut queue_c, mut client_c) = connect_shell(&mut f.comp);
    let qh_c = queue_c.handle();
    let surface_c = client_c
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh_c, ());
    let layer_c = client_c.layer_shell.as_ref().unwrap().get_layer_surface(
        &surface_c,
        None,
        Layer::Top,
        OVERVIEW_NAMESPACE.to_owned(),
        &qh_c,
        (),
    );
    layer_c.set_size(0, 200);
    layer_c.set_anchor(Anchor::Top | Anchor::Left | Anchor::Right);
    layer_c.set_exclusive_zone(0);
    surface_c.commit();
    client_c.overview_layer = Some(layer_c);
    client_c.synced = false;
    conn_c.display().sync(&qh_c, ());
    pump(&mut f.comp, &mut queue_c, &mut client_c, |c| c.synced);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.comp.state.overview_surface().is_some());
    assert!(client_c.overview_layer.is_some());
    assert!(!f.manager.overview_focus_held());

    f.manager.set_overview_open(true);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.overview_focus_held());

    // An app launched from search maps while the overview still holds
    // focus (the launch outruns the close): it, not the pre-overview
    // window, is focused once the overview closes (GNOME shape).
    let (conn_d, mut queue_d, mut client_d) = connect(&mut f.comp);
    map_toplevel(
        &mut f.comp,
        &conn_d,
        &mut queue_d,
        &mut client_d,
        "launched",
    );
    f.manager.reconcile(&mut f.comp.state);
    let launched = f
        .manager
        .model()
        .windows()
        .find(|w| w.title == "launched")
        .map(|w| w.id)
        .expect("launched window mapped");
    f.manager.set_overview_open(false);
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.model().focused(), Some(launched));
    drop((conn_c, queue_c, client_c, conn_d, queue_d, client_d));
}

#[test]
fn shell_activation_deactivates_the_previous_window() {
    // The shell's ActivateWindow sets the model's focus first, then the
    // runtime applies it: the window that had focus must still hear it
    // lost activation (one activated window, as under Mutter).
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert!(f
        .client_b
        .configure_states
        .last()
        .is_some_and(|s| has_state(s, 4)));
    let _ = f.manager.model_mut().set_focused(Some(f.id_a));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert!(
        f.client_a
            .configure_states
            .last()
            .is_some_and(|s| has_state(s, 4)),
        "the activated window hears it"
    );
    assert!(
        f.client_b
            .configure_states
            .last()
            .is_some_and(|s| !has_state(s, 4)),
        "the previous window is deactivated"
    );
}

#[test]
fn strip_columns_resize_on_primary_output_failover_without_losing_focus() {
    let mut f = layout_windows();
    f.comp.state.add_output("secondary", None, 1024, 768);
    f.manager.set_scroll(&mut f.comp.state, true);
    let focused = f.manager.model().focused();
    let workspace = f.manager.model().active_workspace();
    assert!(f.comp.state.remove_output("tuna-0"));
    f.manager.reapply_derived_layouts(&mut f.comp.state);
    for id in [f.id_a, f.id_b] {
        let geometry = f.manager.geometry(id).unwrap();
        assert_eq!((geometry.size.w, geometry.size.h), (488, 704));
        assert_eq!(f.manager.window_layout(id), Some(WindowLayout::Strip));
    }
    assert_eq!(f.manager.model().focused(), focused);
    assert_eq!(f.manager.model().active_workspace(), workspace);
}

/// Direct scanout keeps a window's dmabuf hint for as long as this holds
/// (#1045), whether or not the window shows.
#[test]
fn a_window_is_fullscreen_on_its_own_output_until_it_leaves() {
    let mut f = layout_windows();
    f.comp.state.add_output("secondary", None, 1024, 768);
    let surface = f.manager.surface_of(f.id_b).unwrap();
    let on = |f: &Fixture, name: &str| {
        f.manager
            .is_fullscreen_on(&surface, name, &f.comp.state.output_slices())
    };
    assert!(!on(&f, "tuna-0") && !on(&f, "secondary"));
    assert!(f.manager.set_fullscreen(&mut f.comp.state, f.id_b, true));
    assert!(on(&f, "tuna-0") && !on(&f, "secondary"));
    assert!(f.manager.minimize(&mut f.comp.state, f.id_b));
    assert!(on(&f, "tuna-0"), "hidden, but still fullscreen");
    assert!(f.manager.set_fullscreen(&mut f.comp.state, f.id_b, false));
    assert!(!on(&f, "tuna-0") && !on(&f, "secondary"));
}

#[test]
fn a_fullscreen_window_moved_to_another_output_is_fullscreen_only_there() {
    use tuna_shell_control::{Direction, WindowAction};
    let mut f = layout_windows();
    f.comp.state.add_output("secondary", None, 1024, 768);
    let surface = f.manager.surface_of(f.id_b).unwrap();
    assert!(f.manager.set_fullscreen(&mut f.comp.state, f.id_b, true));
    for (direction, here, left) in [
        (Direction::Right, "secondary", "tuna-0"),
        (Direction::Left, "tuna-0", "secondary"),
    ] {
        let action = WindowAction::MoveToMonitor { direction };
        assert!(f.manager.window_action(&mut f.comp.state, f.id_b, action));
        assert!(f.manager.is_fullscreen(f.id_b));
        let outputs = f.comp.state.output_slices();
        assert!(f.manager.is_fullscreen_on(&surface, here, &outputs));
        assert!(!f.manager.is_fullscreen_on(&surface, left, &outputs));
    }
}

/// Such a window can be scanned out too, so its client must not reallocate
/// for every notification over it.
#[test]
fn a_floating_window_that_covers_its_output_counts_as_fullscreen_there() {
    let mut f = layout_windows();
    f.comp.state.add_output("secondary", None, 1024, 768);
    let surface = f.manager.surface_of(f.id_b).unwrap();
    let outputs = f.comp.state.output_slices();
    let loc = f.manager.geometry(f.id_b).unwrap().loc;
    assert!(f.manager.move_window(f.id_b, -loc.x, -loc.y));
    // One pixel short, exact, and spilling onto the other output.
    for (width, covers) in [(1279, false), (1280, true), (1300, true)] {
        assert!(f.manager.resize_window(f.id_b, width, 800));
        assert!(!f.manager.is_fullscreen(f.id_b));
        let on = |name| f.manager.is_fullscreen_on(&surface, name, &outputs);
        assert_eq!(on("tuna-0"), covers, "{width}");
        assert!(!on("secondary"), "{width}");
    }
    assert!(f.manager.resize_window(f.id_b, 1280, 799));
    assert!(!f.manager.is_fullscreen_on(&surface, "tuna-0", &outputs));
}

#[test]
fn a_fullscreen_column_stays_fullscreen_on_its_output_wherever_the_strip_scrolls() {
    let mut f = three_windows();
    f.comp.state.add_output("secondary", None, 1024, 768);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    let first = [f.id_a, f.id_b, f.id_c]
        .into_iter()
        .min_by_key(|id| f.manager.geometry(*id).unwrap().loc.x)
        .unwrap();
    let surface = f.manager.surface_of(first).unwrap();
    assert!(f.manager.set_fullscreen(&mut f.comp.state, first, true));
    assert_eq!(
        f.manager.window_layout(first),
        Some(WindowLayout::StripFullscreen)
    );
    let outputs = f.comp.state.output_slices();
    // To either end: at the far one, the other two columns fill the output.
    let mut offsets = Vec::new();
    for amount in [-10_000.0, 10_000.0] {
        assert!(f.manager.scroll_strip_view(&mut f.comp.state, amount));
        offsets.push(f.manager.strip_offset());
        assert!(f.manager.is_fullscreen_on(&surface, "tuna-0", &outputs));
        assert!(!f.manager.is_fullscreen_on(&surface, "secondary", &outputs));
    }
    assert!(
        offsets[1] - offsets[0] > 600.0,
        "it did scroll: {offsets:?}"
    );
}

#[test]
fn exclusive_overlay_receives_navigation_and_retains_popup_system_accelerators() {
    use tuna_shell_control::{Accelerator, MODE_NORMAL, MODE_POPUP, MOD_ALT, MOD_CTRL};
    let mut f = two_windows();
    let (conn, mut queue, mut client) = connect_shell(&mut f.comp);
    let qh = queue.handle();
    let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
    let layer = client.layer_shell.as_ref().unwrap().get_layer_surface(
        &surface,
        None,
        Layer::Overlay,
        tuna_shell_control::SCREENSHOT_NAMESPACE.into(),
        &qh,
        (),
    );
    layer.set_size(0, 0);
    layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
    layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    surface.commit();
    client.synced = false;
    conn.display().sync(&qh, ());
    pump(&mut f.comp, &mut queue, &mut client, |c| c.synced);
    // Configure acknowledgements are sent while dispatching the first sync.
    // Commit that acknowledged size before asking the compositor for focus.
    surface.commit();
    client.synced = false;
    conn.display().sync(&qh, ());
    pump(&mut f.comp, &mut queue, &mut client, |c| c.synced);
    f.manager.set_overview_open(true);
    f.manager.reconcile(&mut f.comp.state);
    assert!(tuna_compositor::layer::exclusive_keyboard_layer(&f.comp.state).is_some());
    f.manager.set_accelerators(vec![
        Accelerator {
            action: 1,
            keysym: 0xff53,
            mods: MOD_CTRL | MOD_ALT,
            modes: MODE_NORMAL,
        },
        Accelerator {
            action: 2,
            keysym: u32::from(b'r'),
            mods: 0,
            modes: MODE_NORMAL | MODE_POPUP,
        },
    ]);
    client.keys.clear();
    f.client_a.keys.clear();
    f.client_b.keys.clear();
    let workspace = f.manager.model().active_workspace();
    for key in [ALT_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, ARROW_RIGHT_KEYCODE] {
        press(&mut f.manager, &mut f.comp, key);
    }
    for key in [ARROW_RIGHT_KEYCODE, CTRL_LEFT_KEYCODE, ALT_LEFT_KEYCODE] {
        release(&mut f.manager, &mut f.comp, key);
    }
    assert!(f.manager.take_accelerators_fired().is_empty());
    assert_eq!(f.manager.model().active_workspace(), workspace);
    press(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, TAB_KEYCODE);
    release(&mut f.manager, &mut f.comp, TAB_KEYCODE);
    release(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    assert!(f.manager.take_switcher_queue().is_empty());
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(f.manager.take_accelerators_fired(), [(2, 5000, MODE_POPUP)]);
    for _ in 0..3 {
        drain3(
            &mut f.comp,
            &mut f.queue_a,
            &mut f.client_a,
            &mut f.queue_b,
            &mut f.client_b,
            &mut queue,
            &mut client,
        );
    }
    assert!(client.keys.contains(&(ARROW_RIGHT_KEYCODE, true)));
    assert!(client.keys.contains(&(ARROW_RIGHT_KEYCODE, false)));
    assert!(client.keys.contains(&(TAB_KEYCODE, true)));
    assert!(client.keys.contains(&(TAB_KEYCODE, false)));
    assert!(!client.keys.iter().any(|(key, _)| *key == R_KEYCODE));
    assert!(f.client_a.keys.is_empty());
    assert!(f.client_b.keys.is_empty());
    f.manager.set_overview_open(false);
    // Unmapping returns normal desktop accelerators to their original mode.
    layer.destroy();
    surface.destroy();
    client.synced = false;
    conn.display().sync(&qh, ());
    pump(&mut f.comp, &mut queue, &mut client, |c| c.synced);
    f.manager.reconcile(&mut f.comp.state);
    press(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, CTRL_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, ARROW_RIGHT_KEYCODE);
    assert_eq!(
        f.manager.take_accelerators_fired(),
        [(1, 5000, MODE_NORMAL)]
    );
}

#[test]
fn panel_dynamic_exclusive_hold_suppresses_normal_accelerators() {
    use tuna_shell_control::{
        Accelerator, GTK_PANEL_NAMESPACE, MODE_NORMAL, MODE_OVERVIEW, MOD_LOGO,
    };
    // Evdev `s` (KEY_S): the Super+S quick-settings chord shape.
    const S_KEYCODE: u32 = 31;
    let mut f = two_windows();
    let (conn, mut queue, mut client) = connect_shell(&mut f.comp);
    let qh = queue.handle();
    let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
    let layer = client.layer_shell.as_ref().unwrap().get_layer_surface(
        &surface,
        None,
        Layer::Top,
        GTK_PANEL_NAMESPACE.into(),
        &qh,
        (),
    );
    layer.set_size(0, 48);
    layer.set_anchor(Anchor::Top | Anchor::Left | Anchor::Right);
    layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
    for _ in 0..2 {
        surface.commit();
        client.synced = false;
        conn.display().sync(&qh, ());
        pump(&mut f.comp, &mut queue, &mut client, |c| c.synced);
    }
    f.manager.reconcile(&mut f.comp.state);
    assert!(tuna_compositor::layer::exclusive_popup_keyboard_layer(&f.comp.state).is_none());
    // The shell's Super+S: NORMAL|OVERVIEW, like toggle-quick-settings.
    f.manager.set_accelerators(vec![Accelerator {
        action: 7,
        keysym: u32::from(b's'),
        mods: MOD_LOGO,
        modes: MODE_NORMAL | MODE_OVERVIEW,
    }]);
    let tap_super_s = |manager: &mut WindowManager, comp: &mut TestCompositor| {
        press(manager, comp, SUPER_LEFT_KEYCODE);
        press(manager, comp, S_KEYCODE);
        release(manager, comp, S_KEYCODE);
        release(manager, comp, SUPER_LEFT_KEYCODE);
    };
    tap_super_s(&mut f.manager, &mut f.comp);
    assert_eq!(
        f.manager.take_accelerators_fired(),
        [(7, 5000, MODE_NORMAL)]
    );
    // Ctrl+Alt+Tab: the mapped bar takes exclusive keyboard.
    layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    surface.commit();
    client.synced = false;
    conn.display().sync(&qh, ());
    pump(&mut f.comp, &mut queue, &mut client, |c| c.synced);
    f.manager.reconcile(&mut f.comp.state);
    assert!(tuna_compositor::layer::exclusive_popup_keyboard_layer(&f.comp.state).is_some());
    tap_super_s(&mut f.manager, &mut f.comp);
    assert!(f.manager.take_accelerators_fired().is_empty());
    // Final Escape: the bar hands the keyboard back, chords resume.
    layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
    surface.commit();
    client.synced = false;
    conn.display().sync(&qh, ());
    pump(&mut f.comp, &mut queue, &mut client, |c| c.synced);
    f.manager.reconcile(&mut f.comp.state);
    assert!(tuna_compositor::layer::exclusive_popup_keyboard_layer(&f.comp.state).is_none());
    tap_super_s(&mut f.manager, &mut f.comp);
    assert_eq!(
        f.manager.take_accelerators_fired(),
        [(7, 5000, MODE_NORMAL)]
    );
}

/// A focused notification banner holds the keyboard without being modal:
/// GNOME's tray only moves the stage's key focus (messageTray.js
/// FocusGrabber), so the session's shortcuts still work.
#[test]
fn a_focused_banner_keeps_normal_accelerators() {
    use tuna_shell_control::{Accelerator, GTK_BANNERS_NAMESPACE, MODE_NORMAL, MOD_LOGO};
    // Evdev `v` (KEY_V): the Super+V message-tray chord.
    const V_KEYCODE: u32 = 47;
    let mut f = two_windows();
    let (conn, mut queue, mut client) = connect_shell(&mut f.comp);
    let qh = queue.handle();
    let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
    let layer = client.layer_shell.as_ref().unwrap().get_layer_surface(
        &surface,
        None,
        Layer::Overlay,
        GTK_BANNERS_NAMESPACE.into(),
        &qh,
        (),
    );
    layer.set_size(400, 80);
    layer.set_anchor(Anchor::Top);
    layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    for _ in 0..2 {
        surface.commit();
        client.synced = false;
        conn.display().sync(&qh, ());
        pump(&mut f.comp, &mut queue, &mut client, |c| c.synced);
    }
    f.manager.reconcile(&mut f.comp.state);
    assert!(tuna_compositor::layer::exclusive_keyboard_layer(&f.comp.state).is_some());
    f.manager.set_accelerators(vec![Accelerator {
        action: 9,
        keysym: u32::from(b'v'),
        mods: MOD_LOGO,
        modes: MODE_NORMAL,
    }]);
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, V_KEYCODE);
    release(&mut f.manager, &mut f.comp, V_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(
        f.manager.take_accelerators_fired(),
        [(9, 5000, MODE_NORMAL)]
    );
}

#[test]
fn exclusive_overview_keeps_overview_accelerators() {
    use tuna_shell_control::{Accelerator, MODE_OVERVIEW, MOD_LOGO, OVERVIEW_NAMESPACE};
    let mut f = two_windows();
    let (conn, mut queue, mut client) = connect_shell(&mut f.comp);
    let qh = queue.handle();
    let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
    let layer = client.layer_shell.as_ref().unwrap().get_layer_surface(
        &surface,
        None,
        Layer::Overlay,
        OVERVIEW_NAMESPACE.into(),
        &qh,
        (),
    );
    layer.set_size(0, 0);
    layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
    layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    for _ in 0..2 {
        surface.commit();
        client.synced = false;
        conn.display().sync(&qh, ());
        pump(&mut f.comp, &mut queue, &mut client, |c| c.synced);
    }
    f.manager.set_overview_open(true);
    f.manager.reconcile(&mut f.comp.state);
    assert!(tuna_compositor::layer::exclusive_keyboard_layer(&f.comp.state).is_some());
    assert!(tuna_compositor::layer::exclusive_popup_keyboard_layer(&f.comp.state).is_none());
    f.manager.set_accelerators(vec![Accelerator {
        action: 17,
        keysym: u32::from(b'a'),
        mods: MOD_LOGO,
        modes: MODE_OVERVIEW,
    }]);
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, 30);
    release(&mut f.manager, &mut f.comp, 30);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(
        f.manager.take_accelerators_fired(),
        [(17, 5000, MODE_OVERVIEW)]
    );
}

#[test]
fn modifier_releases_during_lock_do_not_turn_unlocked_clicks_into_moves() {
    for mapped_lock in [true, false] {
        let mut f = two_windows();
        press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
        let release = ManagerInput::Key {
            keycode: SUPER_LEFT_KEYCODE,
            pressed: false,
            time: 5001,
        };
        if mapped_lock {
            let surface = f.manager.surface_of(f.id_a).unwrap();
            f.manager.lock_input(&mut f.comp.state, &surface, release);
        } else {
            // The runtime observes releases even before a lock surface maps;
            // no client receives this otherwise-consumed event.
            f.manager.discard_key_input(&mut f.comp.state, &release);
        }
        assert!(f.comp.state.pressed_key_count() == 0);
        f.manager
            .pointer_motion(&mut f.comp.state, beta_only(), 5002);
        f.manager
            .pointer_button(&mut f.comp.state, BTN_LEFT, true, 5003);
        f.manager
            .pointer_button(&mut f.comp.state, BTN_LEFT, false, 5004);
        pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
            c.pointer_buttons.len() >= 2
        });
        assert_eq!(
            f.client_b.pointer_buttons,
            vec![(BTN_LEFT, true), (BTN_LEFT, false)]
        );
        assert_eq!(f.manager.model().focused(), Some(f.id_b));
    }
}

#[test]
fn swallowed_accelerator_release_clears_physical_pressed_state() {
    use tuna_shell_control::{Accelerator, MODE_NORMAL};
    let mut f = two_windows();
    f.manager.set_accelerators(vec![Accelerator {
        action: 23,
        keysym: u32::from(b'r'),
        mods: 0,
        modes: MODE_NORMAL,
    }]);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(
        f.manager.take_accelerators_fired(),
        [(23, 5000, MODE_NORMAL)]
    );
    assert_eq!(f.comp.state.pressed_key_count(), 1);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert!(f.comp.state.pressed_key_count() == 0);
    assert!(f.manager.take_accelerators_fired().is_empty());
}

#[test]
fn same_focused_window_click_restores_keyboard_after_lock_ownership() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    let lock_surface = f.manager.surface_of(f.id_b).unwrap();
    f.manager.lock_input(
        &mut f.comp.state,
        &lock_surface,
        ManagerInput::Motion {
            pos: beta_only(),
            time: 5001,
        },
    );
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_a.keys.clear();
    f.client_b.keys.clear();
    f.manager
        .pointer_motion(&mut f.comp.state, alpha_only(), 5002);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 5003);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 5004);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(f.client_a.keys, [(R_KEYCODE, true), (R_KEYCODE, false)]);
    assert!(
        f.client_b.keys.is_empty(),
        "the former lock owner hears no unlocked keys"
    );
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
}

#[test]
fn unlock_restores_keyboard_without_raising_and_quarantines_lock_origin_keys() {
    for mapped_lock in [true, false] {
        let mut f = two_windows();
        // Leave beta above alpha: restoring keyboard ownership must not raise.
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
        f.manager.set_focus_policy(policy(FocusMode::Sloppy));
        f.manager
            .pointer_motion(&mut f.comp.state, alpha_only(), 4999);
        assert_eq!(f.manager.model().focused(), Some(f.id_a));
        assert_eq!(top(&f), Some(f.id_b));
        f.manager.set_focus_policy(policy(FocusMode::Click));
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
        f.client_a.keys.clear();
        f.client_b.keys.clear();
        f.client_a.keyboard_enters.clear();
        let held = ManagerInput::Key {
            keycode: R_KEYCODE,
            pressed: true,
            time: 5000,
        };
        if mapped_lock {
            let lock_surface = f.manager.surface_of(f.id_b).unwrap();
            f.manager.lock_input(&mut f.comp.state, &lock_surface, held);
        } else {
            f.manager.discard_key_input(&mut f.comp.state, &held);
        }
        assert_eq!(f.comp.state.pressed_key_count(), 1);
        sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
        assert_eq!(
            f.client_b.keys,
            if mapped_lock {
                vec![(R_KEYCODE, true)]
            } else {
                vec![]
            },
            "only a mapped lock owner hears the lock-origin press"
        );
        f.client_b.keys.clear();

        // No click, refocus, reconcile, or timer tick rescues ownership.
        f.manager.unlock_input(&mut f.comp.state);
        assert_eq!(f.manager.model().focused(), Some(f.id_a));
        assert_eq!(top(&f), Some(f.id_b), "unlock must not raise alpha");
        assert_eq!(f.comp.state.pressed_key_count(), 1);
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        if mapped_lock {
            assert_eq!(f.client_a.keyboard_enters, [Vec::<u32>::new()]);
        }
        press(&mut f.manager, &mut f.comp, KEY_A);
        release(&mut f.manager, &mut f.comp, KEY_A);
        // Exercise both normal manager dispatch and direct keyboard delivery.
        press(&mut f.manager, &mut f.comp, R_KEYCODE);
        f.manager
            .keyboard_key(&mut f.comp.state, R_KEYCODE, true, 5001);
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
        assert_eq!(f.client_a.keys, [(KEY_A, true), (KEY_A, false)]);
        assert!(f.client_b.keys.is_empty(), "unlock never forwards to beta");
        assert_eq!(f.comp.state.pressed_key_count(), 1);

        // A later enter must still omit the physically held quarantined key.
        assert!(f.manager.focus(&mut f.comp.state, None));
        f.client_a.keyboard_enters.clear();
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        assert_eq!(f.client_a.keyboard_enters, [Vec::<u32>::new()]);
        if mapped_lock {
            release(&mut f.manager, &mut f.comp, R_KEYCODE);
        } else {
            f.manager
                .keyboard_key(&mut f.comp.state, R_KEYCODE, false, 5002);
        }
        assert_eq!(f.comp.state.pressed_key_count(), 0);
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
        assert_eq!(f.client_a.keys, [(KEY_A, true), (KEY_A, false)]);
        assert!(
            f.client_b.keys.is_empty(),
            "held release must not reach beta"
        );
        press(&mut f.manager, &mut f.comp, R_KEYCODE);
        release(&mut f.manager, &mut f.comp, R_KEYCODE);
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
        assert_eq!(
            f.client_a.keys,
            [
                (KEY_A, true),
                (KEY_A, false),
                (R_KEYCODE, true),
                (R_KEYCODE, false)
            ]
        );
        assert!(f.client_b.keys.is_empty());
        assert_eq!(f.comp.state.pressed_key_count(), 0);
    }
}

#[test]
fn unlock_without_lock_surface_resets_prelock_client_visible_held_key() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(f.client_a.keys, [(R_KEYCODE, true)]);
    f.client_a.keys.clear();
    f.client_a.keyboard_enters.clear();
    // The shield never mapped a surface or received another input event.
    f.manager.unlock_input(&mut f.comp.state);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(f.client_a.keyboard_enters, [Vec::<u32>::new()]);
    assert_eq!(f.comp.state.pressed_key_count(), 1);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert!(f.client_a.keys.is_empty());
    assert_eq!(f.comp.state.pressed_key_count(), 0);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(f.client_a.keys, [(R_KEYCODE, true), (R_KEYCODE, false)]);
    assert!(f.client_b.keys.is_empty());
}

/// While locked, activating another window updates the model only:
/// no enter reaches it behind the lock, and the focus chosen there
/// applies at unlock.
#[test]
fn activation_while_locked_sends_no_enter_and_applies_at_unlock() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    f.manager.hold_lock_focus(&mut f.comp.state, None);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_a.keyboard_enters.clear();
    f.client_b.keyboard_enters.clear();

    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert!(
        f.client_b.keyboard_enters.is_empty(),
        "activation behind the lock sent an enter"
    );
    assert!(f.client_a.keyboard_enters.is_empty());

    f.manager.unlock_input(&mut f.comp.state);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(
        f.client_b.keyboard_enters,
        [Vec::<u32>::new()],
        "the focus chosen while locked applies at unlock, keys empty"
    );
}

#[test]
fn relock_release_clears_unlock_quarantine_for_the_next_session() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    let lock_surface = f.manager.surface_of(f.id_b).unwrap();
    f.manager.lock_input(
        &mut f.comp.state,
        &lock_surface,
        ManagerInput::Key {
            keycode: R_KEYCODE,
            pressed: true,
            time: 5000,
        },
    );
    f.manager.unlock_input(&mut f.comp.state);
    assert_eq!(f.comp.state.pressed_key_count(), 1);
    // A second shield takes ownership before the first shield's key is up.
    f.manager.lock_input(
        &mut f.comp.state,
        &lock_surface,
        ManagerInput::Key {
            keycode: R_KEYCODE,
            pressed: false,
            time: 5001,
        },
    );
    assert_eq!(f.comp.state.pressed_key_count(), 0);
    f.manager.unlock_input(&mut f.comp.state);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert!(f.client_a.keys.is_empty());
    f.client_b.keys.clear();
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(f.client_a.keys, [(R_KEYCODE, true), (R_KEYCODE, false)]);
    assert!(f.client_b.keys.is_empty());
    assert_eq!(f.comp.state.pressed_key_count(), 0);
}

#[test]
fn unlock_restores_shell_keyboard_owner_before_desktop_windows() {
    for (namespace, keyboard, overview) in [
        (OVERVIEW_NAMESPACE, KeyboardInteractivity::None, true),
        (OVERVIEW_NAMESPACE, KeyboardInteractivity::Exclusive, true),
        (
            tuna_shell_control::SCREENSHOT_NAMESPACE,
            KeyboardInteractivity::Exclusive,
            false,
        ),
    ] {
        let mut f = two_windows();
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
        let (conn, mut queue, mut client, _surface, _layer) =
            shell_layer(&mut f.comp, namespace, keyboard);
        f.manager.set_overview_open(overview);
        f.manager.reconcile(&mut f.comp.state);
        let focused = f.manager.model().focused();
        let lock_surface = f.manager.surface_of(f.id_b).unwrap();
        f.manager.lock_input(
            &mut f.comp.state,
            &lock_surface,
            ManagerInput::Key {
                keycode: R_KEYCODE,
                pressed: true,
                time: 5000,
            },
        );
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        f.client_a.keys.clear();
        f.client_b.keys.clear();
        client.keys.clear();
        client.keyboard_enters.clear();
        f.manager.unlock_input(&mut f.comp.state);
        assert_eq!(f.manager.model().focused(), focused);
        press(&mut f.manager, &mut f.comp, KEY_A);
        release(&mut f.manager, &mut f.comp, KEY_A);
        press(&mut f.manager, &mut f.comp, R_KEYCODE);
        release(&mut f.manager, &mut f.comp, R_KEYCODE);
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
        assert_eq!(client.keyboard_enters, [Vec::<u32>::new()]);
        assert_eq!(client.keys, [(KEY_A, true), (KEY_A, false)]);
        assert!(f.client_a.keys.is_empty());
        assert!(f.client_b.keys.is_empty());
        assert_eq!(f.comp.state.pressed_key_count(), 0);
    }
}

/// A lock surface mapped under a pointer that has not moved since (Super+L
/// with the mouse still) gets the first press, release and scroll: the
/// pointer enters it before the press, so the unlock dialog's click and
/// drag are never lost to a focusless implicit grab (#502).
#[test]
fn stationary_pointer_press_enters_the_lock_surface_before_delivery() {
    let mut f = two_windows();
    f.manager
        .pointer_motion(&mut f.comp.state, alpha_only(), 5000);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_b.pointer_order.clear();
    f.client_b.pointer_buttons.clear();
    let buttons_a = f.client_a.pointer_buttons.len();
    // Beta stands in for the session-lock surface; no motion follows.
    let lock_surface = f.manager.surface_of(f.id_b).unwrap();
    for (pressed, time) in [(true, 5001), (false, 5002)] {
        f.manager.lock_input(
            &mut f.comp.state,
            &lock_surface,
            ManagerInput::Button {
                button: BTN_LEFT,
                pressed,
                time,
            },
        );
    }
    f.manager.lock_input(
        &mut f.comp.state,
        &lock_surface,
        ManagerInput::Axis {
            horizontal: 0.0,
            vertical: 120.0,
            source: ScrollSource::Wheel,
            inverted: false,
            stop: AxisStop::NONE,
            time: 5003,
        },
    );
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.pointer_buttons.len() >= 2 && c.pointer_axes > 0
    });
    assert_eq!(
        f.client_b.pointer_buttons,
        vec![(BTN_LEFT, true), (BTN_LEFT, false)]
    );
    assert_eq!(
        f.client_b.pointer_order.first(),
        Some(&'e'),
        "the lock surface is entered before the press: {:?}",
        f.client_b.pointer_order
    );
    assert_eq!(
        f.client_b
            .pointer_order
            .iter()
            .filter(|e| **e == 'e')
            .count(),
        1,
        "one enter, then the press, release and scroll land on it: {:?}",
        f.client_b.pointer_order
    );
    assert!(f.client_b.pointer_order.ends_with(&['b', 'b', 'a']));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(
        f.client_a.pointer_buttons.len(),
        buttons_a,
        "nothing behind the lock hears the press"
    );
}

/// A button already held on another surface keeps its implicit grab: the
/// lock surface is not entered under it, so a held press is never torn
/// from the surface it began on.
#[test]
fn lock_pointer_enter_never_steals_a_held_grab() {
    let mut f = two_windows();
    f.manager
        .pointer_motion(&mut f.comp.state, alpha_only(), 5000);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 5001);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    let enters_b = f.client_b.pointer_enters;
    let buttons_b = f.client_b.pointer_buttons.len();
    let lock_surface = f.manager.surface_of(f.id_b).unwrap();
    f.manager.lock_input(
        &mut f.comp.state,
        &lock_surface,
        ManagerInput::Axis {
            horizontal: 0.0,
            vertical: 120.0,
            source: ScrollSource::Wheel,
            inverted: false,
            stop: AxisStop::NONE,
            time: 5002,
        },
    );
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(
        f.client_b.pointer_enters, enters_b,
        "no enter while a button is held elsewhere"
    );
    assert_eq!(f.client_b.pointer_buttons.len(), buttons_b);
}

/// GNOME's unlock dialog lifts its curtain with a three-finger touchpad
/// swipe and a two-finger scroll that ends on the axis stop
/// (unlockDialog.js:584-592, swipeTracker.js `TouchpadSwipeGesture` and
/// `ScrollGesture`). While locked the swipe and the stop reach the lock
/// surface, as pointer gestures and `axis_stop`, and nothing else: no
/// window behind the lock hears them (#502).
#[test]
fn lock_surface_alone_hears_touchpad_swipes_and_the_scroll_stop() {
    let mut f = two_windows();
    f.manager
        .pointer_motion(&mut f.comp.state, alpha_only(), 5000);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert!(f.client_a.swipe.is_some() && f.client_b.swipe.is_some());
    let lock_surface = f.manager.surface_of(f.id_b).unwrap();
    let inputs = [
        // The tail of a swipe begun before the lock goes nowhere.
        ManagerInput::SwipeUpdate {
            delta: (0.0, -10.0).into(),
            delta_unaccel: (0.0, -10.0).into(),
            time: 5001,
        },
        ManagerInput::SwipeEnd {
            cancelled: false,
            time: 5002,
        },
        ManagerInput::SwipeBegin {
            fingers: 3,
            time: 5003,
        },
        ManagerInput::SwipeUpdate {
            delta: (0.0, -20.0).into(),
            delta_unaccel: (0.0, -20.0).into(),
            time: 5004,
        },
        ManagerInput::SwipeUpdate {
            delta: (0.0, -20.0).into(),
            delta_unaccel: (0.0, -20.0).into(),
            time: 5005,
        },
        ManagerInput::SwipeEnd {
            cancelled: false,
            time: 5006,
        },
        ManagerInput::Axis {
            horizontal: 0.0,
            vertical: 0.0,
            source: ScrollSource::Finger,
            inverted: false,
            stop: AxisStop {
                horizontal: false,
                vertical: true,
            },
            time: 5007,
        },
    ];
    for input in inputs {
        f.manager
            .lock_input(&mut f.comp.state, &lock_surface, input);
    }
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.swipe_events.len() >= 4 && !c.axis_stops.is_empty()
    });
    assert_eq!(f.client_b.swipe_events, vec!['b', 'u', 'u', 'e']);
    assert_eq!(f.client_b.swipe_fingers, vec![3]);
    assert_eq!(f.client_b.axis_stops, vec![0], "the scroll stop reaches it");
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert!(
        f.client_a.swipe_events.is_empty() && f.client_a.axis_stops.is_empty(),
        "nothing behind the lock hears the swipe or the stop"
    );
}

fn pinch_and_hold(time: u32, fingers: u32) -> [ManagerInput; 6] {
    [
        ManagerInput::HoldBegin { fingers, time },
        ManagerInput::HoldEnd {
            cancelled: true,
            time: time + 1,
        },
        ManagerInput::PinchBegin {
            fingers,
            time: time + 2,
        },
        ManagerInput::PinchUpdate {
            delta: (1.0, 0.0).into(),
            scale: 1.5,
            rotation: 0.0,
            time: time + 3,
        },
        ManagerInput::PinchUpdate {
            delta: (0.0, 0.0).into(),
            scale: 2.0,
            rotation: -5.0,
            time: time + 4,
        },
        ManagerInput::PinchEnd {
            cancelled: false,
            time: time + 5,
        },
    ]
}

/// GNOME 51's shell takes no touchpad pinch or hold (its swipe trackers
/// read only TOUCHPAD_SWIPE), so Mutter hands them, at every finger count,
/// to the client under the pointer (meta-wayland-pointer.c:999-1005): a
/// hold that turns into a pinch ends cancelled, then the pinch carries
/// its scale and rotation. The window not under the pointer hears none.
#[test]
fn pinch_and_hold_reach_the_client_under_the_pointer() {
    let mut f = two_windows();
    f.manager
        .pointer_motion(&mut f.comp.state, alpha_only(), 5000);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert!(f.client_a.pinch.is_some() && f.client_a.hold.is_some());
    for fingers in [2, 3] {
        for input in pinch_and_hold(5001 + fingers * 10, fingers) {
            f.manager.on_input(&mut f.comp.state, input);
        }
    }
    pump(&mut f.comp, &mut f.queue_a, &mut f.client_a, |c| {
        c.pinch_events.len() >= 8 && c.hold_events.len() >= 4
    });
    assert_eq!(f.client_a.hold_events, ['b', 'c', 'b', 'c']);
    assert_eq!(f.client_a.hold_fingers, [2, 3]);
    assert_eq!(
        f.client_a.pinch_events,
        ['b', 'u', 'u', 'e', 'b', 'u', 'u', 'e']
    );
    assert_eq!(f.client_a.pinch_fingers, [2, 3], "three fingers too");
    assert_eq!(f.client_a.pinch_updates[..2], [(1.5, 0.0), (2.0, -5.0)]);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert!(f.client_b.pinch_events.is_empty() && f.client_b.hold_events.is_empty());
}

/// The pinch follows the pointer focus it began under: leaving the
/// surface mid-pinch ends it cancelled there, as Mutter's
/// `meta_wayland_pointer_client_maybe_cancel_gesture` does on a focus
/// change.
#[test]
fn a_pinch_cut_by_a_focus_change_ends_cancelled() {
    let mut f = two_windows();
    f.manager
        .pointer_motion(&mut f.comp.state, alpha_only(), 5000);
    let [_, _, begin, update, ..] = pinch_and_hold(5001, 2);
    f.manager.on_input(&mut f.comp.state, begin);
    f.manager.on_input(&mut f.comp.state, update);
    f.manager
        .pointer_motion(&mut f.comp.state, beta_only(), 5010);
    pump(&mut f.comp, &mut f.queue_a, &mut f.client_a, |c| {
        c.pinch_events.len() >= 3
    });
    assert_eq!(f.client_a.pinch_events, ['b', 'u', 'c']);
}

/// GNOME's lock screen is the shell's own and takes no pinch or hold:
/// while locked neither the lock surface nor a window behind it hears one.
#[test]
fn no_client_hears_a_pinch_or_hold_while_locked() {
    let mut f = two_windows();
    f.manager
        .pointer_motion(&mut f.comp.state, alpha_only(), 5000);
    let lock_surface = f.manager.surface_of(f.id_b).unwrap();
    for input in pinch_and_hold(5001, 2) {
        f.manager
            .lock_input(&mut f.comp.state, &lock_surface, input);
    }
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    for client in [&f.client_a, &f.client_b] {
        assert!(client.pinch_events.is_empty() && client.hold_events.is_empty());
    }
}

#[test]
fn consumed_release_is_absent_from_the_next_keyboard_enter() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(f.client_a.keys, [(R_KEYCODE, true)]);
    f.manager.discard_key_input(
        &mut f.comp.state,
        &ManagerInput::Key {
            keycode: R_KEYCODE,
            pressed: false,
            time: 5001,
        },
    );
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(
        f.client_a.keys,
        [(R_KEYCODE, true)],
        "the shield forwards no release"
    );
    assert_eq!(f.comp.state.pressed_key_count(), 0);
    f.client_b.keyboard_enters.clear();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(
        f.client_b.keyboard_enters,
        [Vec::<u32>::new()],
        "a consumed release cannot reappear as a held key"
    );
    assert!(f.client_b.keys.is_empty());
}

#[test]
fn consumed_modifier_release_updates_the_next_forwarded_key_without_focus_change() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    press(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_ne!(f.client_a.keyboard_modifiers.last().unwrap().0, 0);
    f.client_a.keyboard_modifiers.clear();
    f.client_a.keys.clear();
    f.manager.discard_key_input(
        &mut f.comp.state,
        &ManagerInput::Key {
            keycode: SHIFT_LEFT_KEYCODE,
            pressed: false,
            time: 5001,
        },
    );
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert!(
        f.client_a.keys.is_empty(),
        "consumed modifier release is not client input"
    );
    assert!(
        f.client_a.keyboard_modifiers.is_empty(),
        "the shield emits no modifier event"
    );
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(f.client_a.keys, [(R_KEYCODE, true), (R_KEYCODE, false)]);
    assert_eq!(
        f.client_a.keyboard_modifiers,
        [(0, 0, 0, 0)],
        "the next client event synchronizes the consumed modifier change"
    );
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
}

/// The shell sets the layout by index (#346): from any layout, however the
/// compositor got there, and an index the keymap lacks changes nothing.
#[test]
fn the_shell_sets_the_input_source_from_any_layout() {
    let mut f = two_windows();
    let settings = tuna_shell_control::InputSettings {
        xkb_layout: "us,de,fr".into(),
        ..Default::default()
    };
    f.manager
        .apply_keyboard_settings(&mut f.comp.state, &settings);
    let names = ["English (US)", "German", "French"];
    for from in 0..3 {
        for to in 0..3 {
            f.manager.set_input_source(&mut f.comp.state, from);
            assert_eq!(
                f.manager.input_source_differs(&mut f.comp.state, to),
                from != to
            );
            f.manager.set_input_source(&mut f.comp.state, to);
            assert_eq!(
                f.manager.keyboard_summary(&mut f.comp.state)["layout"],
                names[to as usize],
                "from {from} to {to}"
            );
            assert!(!f.manager.input_source_differs(&mut f.comp.state, 3));
            f.manager.set_input_source(&mut f.comp.state, 3);
            assert_eq!(
                f.manager.keyboard_summary(&mut f.comp.state)["layout"],
                names[to as usize],
                "layout 3 does not exist"
            );
            assert_eq!(
                f.manager.take_input_source_change(&mut f.comp.state),
                None,
                "the shell's own command is not reported"
            );
        }
    }
}

/// An XKB group toggle is reported to the shell once; the shell's commands,
/// keymap reloads and a group held for a moment are not (#346).
#[test]
fn a_group_toggle_reports_the_input_source_once() {
    const CAPS_LOCK_KEYCODE: u32 = 58;
    const LEFT_ALT_KEYCODE: u32 = 56;
    let mut f = two_windows();
    let mut settings = tuna_shell_control::InputSettings {
        xkb_layout: "us,de,fr".into(),
        xkb_options: "grp:caps_toggle,grp:lswitch".into(),
        ..Default::default()
    };
    f.manager
        .apply_keyboard_settings(&mut f.comp.state, &settings);
    assert_eq!(f.manager.take_input_source_change(&mut f.comp.state), None);

    let toggle = |f: &mut Fixture| {
        press(&mut f.manager, &mut f.comp, CAPS_LOCK_KEYCODE);
        release(&mut f.manager, &mut f.comp, CAPS_LOCK_KEYCODE);
    };
    toggle(&mut f);
    assert_eq!(
        f.manager.take_input_source_change(&mut f.comp.state),
        Some(1)
    );
    assert_eq!(f.manager.take_input_source_change(&mut f.comp.state), None);

    // Left Alt switches the group only while it is held.
    press(&mut f.manager, &mut f.comp, LEFT_ALT_KEYCODE);
    assert_eq!(
        f.manager.keyboard_summary(&mut f.comp.state)["layout"],
        "French"
    );
    assert_eq!(f.manager.take_input_source_change(&mut f.comp.state), None);
    release(&mut f.manager, &mut f.comp, LEFT_ALT_KEYCODE);
    assert_eq!(f.manager.take_input_source_change(&mut f.comp.state), None);

    // A command that lands on a toggle wins over it, unreported.
    toggle(&mut f);
    f.manager.set_input_source(&mut f.comp.state, 1);
    assert_eq!(f.manager.take_input_source_change(&mut f.comp.state), None);

    // A reload does not swallow a toggle the shell has not heard of...
    toggle(&mut f);
    settings.xkb_options = "grp:caps_toggle".into();
    f.manager
        .apply_keyboard_settings(&mut f.comp.state, &settings);
    assert_eq!(
        f.manager.take_input_source_change(&mut f.comp.state),
        Some(2)
    );
    // ...nor report the layout it fell back to itself.
    settings.xkb_layout = "us,de".into();
    f.manager
        .apply_keyboard_settings(&mut f.comp.state, &settings);
    assert_eq!(
        f.manager.keyboard_summary(&mut f.comp.state)["layout"],
        "English (US)"
    );
    assert_eq!(f.manager.take_input_source_change(&mut f.comp.state), None);
}

/// GNOME's input sources and remembered Num Lock (#346): a keymap reload
/// (new options, a changed source list) keeps Num Lock and the active
/// layout as mutter does, falling back to the first layout only when the
/// active one no longer exists; the focused client hears the kept state.
#[test]
fn keymap_reload_keeps_num_lock_and_the_active_layout() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    let mut settings = tuna_shell_control::InputSettings {
        xkb_layout: "us,de".into(),
        ..Default::default()
    };
    f.manager
        .apply_keyboard_settings(&mut f.comp.state, &settings);
    f.manager.switch_input_source(&mut f.comp.state, false);
    f.manager.set_num_lock(&mut f.comp.state, true);
    assert_eq!(f.manager.keyboard_num_lock(), Some(true));
    let summary = f.manager.keyboard_summary(&mut f.comp.state);
    assert_eq!(summary["layout"], "German");
    assert_eq!(summary["num_lock"], true);

    // New options reload the keymap: German and Num Lock stay.
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    f.client_a.keyboard_modifiers.clear();
    settings.xkb_options = "compose:ralt".into();
    let before = f.manager.keyboard_summary(&mut f.comp.state)["keymap_generation"].as_u64();
    assert!(
        before.is_some(),
        "the state file reports the keymap generation"
    );
    f.manager
        .apply_keyboard_settings(&mut f.comp.state, &settings);
    let summary = f.manager.keyboard_summary(&mut f.comp.state);
    assert!(
        summary["keymap_generation"].as_u64() > before,
        "an applied keymap bumps the reported generation"
    );
    assert_eq!(
        summary["layout"], "German",
        "the active source survives a reload"
    );
    assert_eq!(summary["num_lock"], true, "Num Lock survives a reload");
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    let &(_, _, locked, group) = f
        .client_a
        .keyboard_modifiers
        .last()
        .expect("the new keymap arrives with its modifiers");
    assert_ne!(locked, 0, "the client sees Num Lock still locked");
    assert_eq!(group, 1, "the client sees the second layout");

    // A shorter source list drops the active layout: the first one.
    settings.xkb_layout = "fr".into();
    f.manager
        .apply_keyboard_settings(&mut f.comp.state, &settings);
    let summary = f.manager.keyboard_summary(&mut f.comp.state);
    assert_eq!(summary["layout"], "French");
    assert_eq!(summary["num_lock"], true);

    // Num Lock off again, through the same locked-modifier path.
    f.manager.set_num_lock(&mut f.comp.state, false);
    assert_eq!(f.manager.keyboard_num_lock(), Some(false));
}

wayland_client::delegate_noop!(Client: ignore XdgWmDialogV1);
wayland_client::delegate_noop!(Client: ignore XdgDialogV1);
wayland_client::delegate_noop!(Client: ignore ZxdgExporterV2);
wayland_client::delegate_noop!(Client: ignore ZxdgImporterV2);
wayland_client::delegate_noop!(Client: ignore ZxdgImportedV2);

impl Dispatch<ZxdgExportedV2, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ZxdgExportedV2,
        event: zxdg_exported_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_exported_v2::Event::Handle { handle } = event {
            state.export_handle = Some(handle);
        }
    }
}

#[test]
fn modal_parent_blocks_pointer_clicks_scroll_and_super_drag_until_unset() {
    let mut f = two_windows();
    let qh = f.queue_b.handle();
    let surface = f
        .client_b
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let xdg = f
        .client_b
        .xdg_base
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, ());
    let top = xdg.get_toplevel(&qh, ());
    top.set_title("modal-pointer-dialog".into());
    top.set_parent(f.client_b.toplevel.as_ref());
    let dialog = f
        .client_b
        .dialogs
        .as_ref()
        .unwrap()
        .get_xdg_dialog(&top, &qh, ());
    dialog.set_modal();
    surface.commit();
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.manager.reconcile(&mut f.comp.state);
    let child = f
        .manager
        .model()
        .windows()
        .find(|w| w.title == "modal-pointer-dialog")
        .unwrap()
        .id;
    assert!(f.manager.resize_window(child, 400, 300));
    assert!(f.manager.move_window(child, 200, 150));
    let parent_geometry = f.manager.geometry(f.id_b).unwrap();
    f.client_b.pointer_buttons.clear();
    f.client_b.pointer_axes = 0;
    // The exposed right edge belongs to the parent, outside its smaller dialog.
    f.manager
        .pointer_motion(&mut f.comp.state, beta_only(), 6000);
    f.manager.pointer_axis(
        &mut f.comp.state,
        Scroll {
            horizontal: 0.0,
            vertical: 120.0,
            source: ScrollSource::Wheel,
            inverted: false,
            stop: AxisStop::NONE,
            time: 6000,
        },
    );
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 6001);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 6002);
    assert_eq!(f.manager.model().focused(), Some(child));
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert!(f.client_b.pointer_buttons.is_empty());
    assert_eq!(f.client_b.pointer_axes, 0);
    // Modifier clicks must not begin moving the blocked parent either.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 6003);
    f.manager
        .pointer_motion(&mut f.comp.state, (900.0, 120.0).into(), 6004);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 6005);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.geometry(f.id_b), Some(parent_geometry));
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert!(f.client_b.pointer_buttons.is_empty());
    // Actual protocol unset restores ordinary parent click delivery.
    dialog.unset_modal();
    surface.commit();
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.manager.reconcile(&mut f.comp.state);
    f.manager
        .pointer_motion(&mut f.comp.state, beta_only(), 6006);
    f.manager.pointer_axis(
        &mut f.comp.state,
        Scroll {
            horizontal: 0.0,
            vertical: 120.0,
            source: ScrollSource::Wheel,
            inverted: false,
            stop: AxisStop::NONE,
            time: 6006,
        },
    );
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 6007);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 6008);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    assert_eq!(f.client_b.pointer_axes, 1);
    assert_eq!(
        f.client_b.pointer_buttons,
        vec![(BTN_LEFT, true), (BTN_LEFT, false)]
    );
}

/// Close a native modal with an unrelated higher-stacked window present.
/// Optional protocol teardown steps are sent in the same dispatch batch,
/// so a cached relationship from an earlier reconcile cannot pass the test.
fn close_native_modal(unset_parent: bool, destroy_parent: bool, focus_other: bool) {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    let qh = f.queue_a.handle();
    let surface = f
        .client_a
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let xdg = f
        .client_a
        .xdg_base
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, ());
    let top = xdg.get_toplevel(&qh, ());
    top.set_title("native-modal-return".into());
    top.set_parent(f.client_a.toplevel.as_ref());
    let dialog = f
        .client_a
        .dialogs
        .as_ref()
        .unwrap()
        .get_xdg_dialog(&top, &qh, ());
    dialog.set_modal();
    surface.commit();
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    f.manager.reconcile(&mut f.comp.state);
    let child = f
        .manager
        .model()
        .windows()
        .find(|w| w.title == "native-modal-return")
        .unwrap()
        .id;
    assert_eq!(f.manager.transient_parent(child), Some(f.id_a));
    assert_eq!(f.manager.model().focused(), Some(child));
    if focus_other {
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    }
    if unset_parent {
        top.set_parent(None);
    }
    if destroy_parent {
        f.client_a.toplevel.take().unwrap().destroy();
        f.client_a.xdg_surface.take().unwrap().destroy();
        f.client_a.surface.take().unwrap().destroy();
    }
    dialog.destroy();
    top.destroy();
    xdg.destroy();
    surface.destroy();
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    f.manager.reconcile(&mut f.comp.state);
    let expected = if unset_parent || destroy_parent || focus_other {
        f.id_b
    } else {
        f.id_a
    };
    assert_eq!(f.manager.model().focused(), Some(expected));
    assert!(!f.manager.model().windows().any(|w| w.id == child));
    if destroy_parent {
        assert!(!f.manager.model().windows().any(|w| w.id == f.id_a));
    }
    // Assert actual wire delivery to the selected app and no delivery to the
    // other connection, rather than accepting only a model-focus change.
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.client_a.keys.clear();
    f.client_b.keys.clear();
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    let expected_keys = [(R_KEYCODE, true), (R_KEYCODE, false)];
    if expected == f.id_a {
        assert_eq!(f.client_a.keys, expected_keys);
        assert!(f.client_b.keys.is_empty());
    } else {
        assert_eq!(f.client_b.keys, expected_keys);
        assert!(f.client_a.keys.is_empty());
    }
}

#[test]
fn native_modal_close_restores_its_parent_and_keyboard_delivery() {
    close_native_modal(false, false, false);
}

#[test]
fn native_modal_unset_parent_immediately_before_close_has_no_stale_focus_return() {
    close_native_modal(true, false, false);
}

#[test]
fn native_modal_close_with_destroyed_parent_focuses_live_window() {
    close_native_modal(false, true, false);
}

#[test]
fn unfocused_native_modal_close_does_not_steal_focus_from_another_app() {
    close_native_modal(false, false, true);
}

/// How the portal provider's picker in [`foreign_picker_provider_exit`]
/// meets its end.
#[derive(Clone, Copy, PartialEq)]
enum PickerExit {
    /// The provider (Nautilus) exits or restarts while its picker holds focus.
    ProviderWhileFocused,
    /// The user moves to another app first; then the provider exits.
    ProviderAfterFocusMoved,
    /// The caller exits (or restarts) first; then the provider exits.
    ParentThenProvider,
}

/// A portal file chooser that belongs to another client (Nautilus in GNOME 51)
/// is parented to the caller's exported window through xdg-foreign. An
/// unrelated application sits above the caller. Then the provider's
/// connection drops without any teardown requests, the way a crashed or
/// restarted provider leaves.
///
/// Mutter 51: `meta_window_unmanage` of the focused window calls
/// `meta_workspace_focus_default_window`, whose `focus_ancestor_or_top_window`
/// focuses the closing window's `transient_for` ancestor before the
/// top window (src/core/window.c, src/core/workspace.c). An imported
/// `set_parent_of` is that `transient_for`
/// (src/wayland/meta-wayland-xdg-foreign.c). So focus returns to the
/// caller. A dead caller is never chosen, and an unfocused picker's exit does
/// not take focus from the app the user moved to. Real keyboard delivery
/// is asserted on both remaining connections.
fn foreign_picker_provider_exit(exit: PickerExit) {
    let Fixture {
        mut comp,
        mut manager,
        conn_a,
        mut queue_a,
        mut client_a,
        conn_b,
        mut queue_b,
        mut client_b,
        id_a,
        id_b,
    } = two_windows();
    // The caller exports its window for the portal request.
    let qa = queue_a.handle();
    let exported = client_a.exporter.as_ref().unwrap().export_toplevel(
        client_a.surface.as_ref().unwrap(),
        &qa,
        (),
    );
    sync_client(&mut comp, &conn_a, &mut queue_a, &mut client_a);
    let handle = client_a.export_handle.clone().expect("export handle");
    // The unrelated application is the topmost window when the picker opens.
    assert!(manager.focus(&mut comp.state, Some(id_b)));

    let (conn_c, mut queue_c, mut client_c) = connect(&mut comp);
    let qc = queue_c.handle();
    let surface = client_c
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qc, ());
    let xdg = client_c
        .xdg_base
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qc, ());
    let top = xdg.get_toplevel(&qc, ());
    top.set_title("provider-picker".into());
    let imported = client_c
        .importer
        .as_ref()
        .unwrap()
        .import_toplevel(handle, &qc, ());
    imported.set_parent_of(&surface);
    let dialog = client_c
        .dialogs
        .as_ref()
        .unwrap()
        .get_xdg_dialog(&top, &qc, ());
    dialog.set_modal();
    surface.commit();
    sync_client(&mut comp, &conn_c, &mut queue_c, &mut client_c);
    manager.reconcile(&mut comp.state);
    sync_client(&mut comp, &conn_c, &mut queue_c, &mut client_c);
    let picker = manager
        .model()
        .windows()
        .find(|w| w.title == "provider-picker")
        .unwrap()
        .id;
    assert_eq!(manager.transient_parent(picker), Some(id_a));
    assert_eq!(manager.model().focused(), Some(picker));

    let parent_alive = exit != PickerExit::ParentThenProvider;
    let mut caller = Some((conn_a, queue_a, client_a, exported));
    match exit {
        PickerExit::ProviderWhileFocused => {}
        PickerExit::ProviderAfterFocusMoved => {
            assert!(manager.focus(&mut comp.state, Some(id_b)));
        }
        PickerExit::ParentThenProvider => {
            // The caller's process ends while its picker is open.
            drop(caller.take());
            comp.pump();
            manager.reconcile(&mut comp.state);
            assert!(!manager.model().windows().any(|w| w.id == id_a));
            assert_eq!(manager.transient_parent(picker), None);
            assert_eq!(
                manager.model().focused(),
                Some(picker),
                "an unfocused parent's exit leaves the picker focused"
            );
        }
    }

    // The provider's connection ends without destroying anything.
    drop((
        conn_c, queue_c, client_c, surface, xdg, top, imported, dialog,
    ));
    comp.pump();
    manager.reconcile(&mut comp.state);
    assert!(!manager.model().windows().any(|w| w.id == picker));
    let expected = if exit == PickerExit::ProviderWhileFocused {
        id_a
    } else {
        id_b
    };
    assert_eq!(manager.model().focused(), Some(expected));

    sync_client(&mut comp, &conn_b, &mut queue_b, &mut client_b);
    client_b.keys.clear();
    if let Some((conn_a, queue_a, client_a, _)) = caller.as_mut() {
        sync_client(&mut comp, conn_a, queue_a, client_a);
        client_a.keys.clear();
    }
    press(&mut manager, &mut comp, R_KEYCODE);
    release(&mut manager, &mut comp, R_KEYCODE);
    sync_client(&mut comp, &conn_b, &mut queue_b, &mut client_b);
    let expected_keys = [(R_KEYCODE, true), (R_KEYCODE, false)];
    if let Some((conn_a, queue_a, client_a, _)) = caller.as_mut() {
        sync_client(&mut comp, conn_a, queue_a, client_a);
        assert!(parent_alive);
        if expected == id_a {
            assert_eq!(client_a.keys, expected_keys);
            assert!(client_b.keys.is_empty());
            return;
        }
        assert!(client_a.keys.is_empty());
    }
    assert_eq!(client_b.keys, expected_keys);
}

#[test]
fn provider_exit_returns_focus_to_the_pickers_foreign_parent() {
    foreign_picker_provider_exit(PickerExit::ProviderWhileFocused);
}

#[test]
fn provider_exit_after_focus_moved_does_not_steal_focus() {
    foreign_picker_provider_exit(PickerExit::ProviderAfterFocusMoved);
}

#[test]
fn caller_exit_then_provider_exit_never_focuses_the_dead_caller() {
    foreign_picker_provider_exit(PickerExit::ParentThenProvider);
}

/// Geometry from the actual actor/render path, never a shell dash icon hint.
fn strip_drawn_geometry(
    manager: &WindowManager,
    id: u64,
) -> Option<smithay::utils::Rectangle<i32, Logical>> {
    manager
        .render_entries()
        .into_iter()
        .find(|entry| entry.0 == id)
        .map(|entry| entry.2)
}

/// Drive the actual compositor modifier/button route, without a private grab API.
fn start_strip_drag(f: &mut ThreeFixture, id: u64) -> Point<f64, Logical> {
    assert!(f.manager.focus(&mut f.comp.state, Some(id)));
    f.manager.set_motion_allowed(false);
    // Runtime runs this actual frame phase after reconciliation/focus and
    // before subsequent input. Retarget columns before sampling the actor.
    assert!(!f.manager.step_strip_view(0.0));
    let geometry = strip_drawn_geometry(&f.manager, id).unwrap();
    let pos: Point<f64, Logical> = (
        f64::from(geometry.loc.x + 60),
        f64::from(geometry.loc.y + 25),
    )
        .into();
    f.manager.pointer_motion(&mut f.comp.state, pos, 10);
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 11);
    assert!(f.manager.grab_active());
    pos
}

#[test]
fn strip_pointer_move_presents_actor_keeps_slots_and_commits_only_own_button() {
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let before = [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap());
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    // Mid-height and past B's middle: the gap after B is the nearest
    // boundary (niri insert position), not B's top window edge.
    let next = (pos.x + 1000.0, pos.y + 340.0).into();
    f.manager.pointer_motion(&mut f.comp.state, next, 12);
    assert_eq!(
        f.manager.geometry(f.id_a).unwrap(),
        before[0],
        "canonical slot stays reserved until drop"
    );
    let drawn = strip_drawn_geometry(&f.manager, f.id_a).unwrap();
    assert_eq!(
        drawn.loc,
        (before[0].loc.x + 1000, before[0].loc.y + 340).into()
    );
    assert_eq!(
        f.manager
            .window_at((drawn.loc.x as f64 + 20.0, drawn.loc.y as f64 + 20.0).into()),
        Some(f.id_a)
    );
    let (_, marker) = f.manager.tile_preview(&f.comp.state).unwrap();
    assert_eq!(
        marker.size.w, 300,
        "insertion marker is distinct from half tiling"
    );
    assert_eq!(f.manager.render_entries().last().unwrap().0, f.id_a);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT + 1, false, 13);
    assert!(f.manager.grab_active(), "unrelated release cannot commit");
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 14);
    assert!(!f.manager.grab_active());
    assert!(f.manager.tile_preview(&f.comp.state).is_none());
    let a = f.manager.geometry(f.id_a).unwrap();
    let b = f.manager.geometry(f.id_b).unwrap();
    assert!(a.loc.x > b.loc.x, "actual drop reorders columns");
    assert_eq!(a.size, before[0].size);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
}

#[test]
fn strip_pointer_move_escape_restores_order_view_and_floating_restore() {
    let mut f = three_windows();
    let floating = [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap());
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let before = [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap());
    let offset = f.manager.strip_offset();
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x + 900.0, pos.y + 30.0).into(), 12);
    press(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    assert!(!f.manager.grab_active());
    assert_eq!(
        [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap()),
        before
    );
    assert_eq!(f.manager.strip_offset(), offset);
    assert!(f.manager.tile_preview(&f.comp.state).is_none());
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 13);
    release(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    f.manager.set_scroll(&mut f.comp.state, false);
    assert_eq!(
        [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap()),
        floating
    );
}

/// Use the genuine wl_pointer serial and xdg_toplevel resize request.
fn start_strip_resize(f: &mut ThreeFixture, left: bool) -> Point<f64, Logical> {
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
    f.manager.set_motion_allowed(false);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    assert!(!f.manager.step_strip_view(0.0));
    let g = strip_drawn_geometry(&f.manager, f.id_a).unwrap();
    let x = if left {
        g.loc.x + 2
    } else {
        g.loc.x + g.size.w - 2
    };
    let pos = (f64::from(x), f64::from(g.loc.y + 30)).into();
    f.manager.pointer_motion(&mut f.comp.state, pos, 20);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 21);
    sync_three(f);
    let serial = f
        .client_a
        .pointer_press_serial
        .expect("actual pointer press serial");
    f.client_a.toplevel.as_ref().unwrap().resize(
        f.client_a.seat.as_ref().unwrap(),
        serial,
        if left {
            ResizeEdge::Left
        } else {
            ResizeEdge::Right
        },
    );
    sync_three(f);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.grab_active());
    pos
}

#[test]
fn strip_resize_configures_continuous_width_neighbors_and_preserves_floating_stash() {
    let mut f = three_windows();
    let floating = [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap());
    f.manager.set_scroll(&mut f.comp.state, true);
    let pos = start_strip_resize(&mut f, false);
    // Baseline the selected owner's view, not Gamma's pre-focus view.
    let before = f.manager.geometry(f.id_a).unwrap();
    let b = f.manager.geometry(f.id_b).unwrap();
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x + 73.0, pos.y + 100.0).into(), 22);
    let after = f.manager.geometry(f.id_a).unwrap();
    assert_eq!(after.size.w, before.size.w + 73);
    assert_eq!(
        after.size.h, before.size.h,
        "vertical motion does not invent stacked rows"
    );
    assert_eq!(f.manager.geometry(f.id_b).unwrap().loc.x, b.loc.x + 73);
    sync_three(&mut f);
    assert_eq!(
        f.client_a.configure_sizes.last(),
        Some(&(after.size.w, after.size.h))
    );
    assert_eq!(
        strip_drawn_geometry(&f.manager, f.id_a).unwrap(),
        after,
        "direct resize has no lagging actor"
    );
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT + 1, false, 23);
    assert!(f.manager.grab_active());
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 24);
    assert!(!f.manager.grab_active());
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(
        f.manager.geometry(f.id_a).unwrap().size.w,
        826,
        "preset cycling advances from actual resized width"
    );
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    f.manager.set_scroll(&mut f.comp.state, false);
    assert_eq!(
        [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap()),
        floating
    );
}

#[test]
fn strip_resize_cancel_restores_width_neighbors_view_and_ignores_unmapped_actor() {
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let before = [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap());
    let offset = f.manager.strip_offset();
    let pos = start_strip_resize(&mut f, true);
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x - 100.0, pos.y).into(), 22);
    assert_eq!(
        f.manager.geometry(f.id_a).unwrap().size.w,
        before[0].size.w + 100
    );
    assert!(f.manager.cancel_strip_pointer(&mut f.comp.state));
    assert!(!f.manager.cancel_strip_pointer(&mut f.comp.state));
    assert_eq!(
        [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap()),
        before
    );
    assert_eq!(f.manager.strip_offset(), offset);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 23);
    let pos = start_strip_resize(&mut f, false);
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x + 75.0, pos.y).into(), 24);
    f.client_a.toplevel.as_ref().unwrap().destroy();
    f.client_a.xdg_surface.as_ref().unwrap().destroy();
    f.client_a.surface.as_ref().unwrap().destroy();
    sync_three(&mut f);
    f.manager.reconcile(&mut f.comp.state);
    assert!(!f.manager.grab_active());
    assert!(
        f.manager.geometry(f.id_a).is_none(),
        "cancel never resurrects an unmapped actor"
    );
    assert_eq!(f.manager.geometry(f.id_b).unwrap().size, before[1].size);
    assert_eq!(f.manager.geometry(f.id_c).unwrap().size, before[2].size);
}

#[test]
fn strip_pointer_ownership_cancels_on_lock_output_mode_and_workspace_changes() {
    for change in 0..4 {
        let mut f = three_windows();
        f.manager.set_scroll(&mut f.comp.state, true);
        f.manager.focus(&mut f.comp.state, Some(f.id_a));
        let id_a = f.id_a;
        let pos = start_strip_drag(&mut f, id_a);
        f.manager
            .pointer_motion(&mut f.comp.state, (pos.x + 850.0, pos.y).into(), 12);
        match change {
            0 => {
                f.comp.state.set_shortcut_inhibition_locked(true);
                f.manager.reconcile(&mut f.comp.state);
            }
            1 => {
                f.comp.state.set_output_size(1024, 768);
                f.manager.reconcile(&mut f.comp.state);
            }
            2 => {
                f.manager.set_scroll(&mut f.comp.state, false);
            }
            _ => {
                f.manager.switch_relative(&mut f.comp.state, 1);
            }
        }
        assert!(!f.manager.grab_active());
        assert!(f.manager.tile_preview(&f.comp.state).is_none());
        assert!(f.manager.geometry(f.id_a).is_some());
    }
}

#[test]
fn strip_client_resize_rejects_stale_serial_wrong_owner_and_vertical_only_edges() {
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.set_motion_allowed(false);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    assert!(!f.manager.step_strip_view(0.0));
    let g = strip_drawn_geometry(&f.manager, f.id_a).unwrap();
    f.manager.pointer_motion(
        &mut f.comp.state,
        (g.loc.x as f64 + 50.0, g.loc.y as f64 + 20.0).into(),
        20,
    );
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 21);
    sync_three(&mut f);
    let serial = f.client_a.pointer_press_serial.unwrap();
    // A genuine press on alpha does not authorize another client's beta.
    f.client_b.toplevel.as_ref().unwrap().resize(
        f.client_b.seat.as_ref().unwrap(),
        serial,
        ResizeEdge::Right,
    );
    sync_three(&mut f);
    f.manager.reconcile(&mut f.comp.state);
    assert!(!f.manager.grab_active());
    // Full-height single-window columns do not invent vertical resizing.
    f.client_a.toplevel.as_ref().unwrap().resize(
        f.client_a.seat.as_ref().unwrap(),
        serial,
        ResizeEdge::Top,
    );
    sync_three(&mut f);
    f.manager.reconcile(&mut f.comp.state);
    assert!(!f.manager.grab_active());
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 22);
    f.client_a.toplevel.as_ref().unwrap().resize(
        f.client_a.seat.as_ref().unwrap(),
        serial,
        ResizeEdge::Right,
    );
    sync_three(&mut f);
    f.manager.reconcile(&mut f.comp.state);
    assert!(
        !f.manager.grab_active(),
        "released serial cannot start a grab"
    );
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), g);
}

#[test]
fn strip_drag_translates_attached_dialog_family_and_keeps_child_above_parent() {
    let mut f = three_windows();
    let qh = f.queue_a.handle();
    let surface = f
        .client_a
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let xdg = f
        .client_a
        .xdg_base
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, ());
    let top = xdg.get_toplevel(&qh, ());
    top.set_title("strip-attached-dialog".into());
    top.set_parent(f.client_a.toplevel.as_ref());
    surface.commit();
    sync_three(&mut f);
    f.manager.reconcile(&mut f.comp.state);
    let child = f
        .manager
        .model()
        .windows()
        .find(|w| w.title == "strip-attached-dialog")
        .unwrap()
        .id;
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    f.manager.set_motion_allowed(false);
    assert!(!f.manager.step_strip_view(0.0));
    let original_parent = strip_drawn_geometry(&f.manager, f.id_a).unwrap();
    let original_child = strip_drawn_geometry(&f.manager, child).unwrap();
    let original_neighbor = strip_drawn_geometry(&f.manager, f.id_b).unwrap();
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    // Make this already-attached child modal without replacing the moving
    // actor. Both geometries and visibility must remain one moving family.
    let dialog = f
        .client_a
        .dialogs
        .as_ref()
        .unwrap()
        .get_xdg_dialog(&top, &qh, ());
    dialog.set_modal();
    sync_three(&mut f);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.grab_active());
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x + 350.0, pos.y + 45.0).into(), 12);
    let parent = strip_drawn_geometry(&f.manager, f.id_a).unwrap();
    let child_drawn = strip_drawn_geometry(&f.manager, child).unwrap();
    assert_eq!(
        parent.loc,
        (original_parent.loc.x + 350, original_parent.loc.y + 45).into()
    );
    assert_eq!(
        child_drawn.loc,
        (original_child.loc.x + 350, original_child.loc.y + 45).into(),
        "dialog must not remain stranded in the old column"
    );
    assert_eq!(
        strip_drawn_geometry(&f.manager, f.id_b).unwrap(),
        original_neighbor
    );
    let order: Vec<_> = f
        .manager
        .render_entries()
        .iter()
        .map(|entry| entry.0)
        .collect();
    assert_eq!(&order[order.len() - 2..], &[f.id_a, child]);
    assert!(f.manager.cancel_strip_pointer(&mut f.comp.state));
    assert_eq!(
        strip_drawn_geometry(&f.manager, f.id_a).unwrap(),
        original_parent
    );
    assert_eq!(
        strip_drawn_geometry(&f.manager, child).unwrap(),
        original_child
    );
    assert!(f.manager.tile_preview(&f.comp.state).is_none());
    let _keep = (surface, xdg, top, dialog);
}

#[test]
fn strip_drag_survives_unrelated_map_and_neighbor_close_without_resurrection() {
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x + 400.0, pos.y).into(), 12);
    f.client_b.toplevel.as_ref().unwrap().destroy();
    f.client_b.xdg_surface.as_ref().unwrap().destroy();
    f.client_b.surface.as_ref().unwrap().destroy();
    sync_three(&mut f);
    f.manager.reconcile(&mut f.comp.state);
    assert!(
        f.manager.grab_active(),
        "closing a neighbor must not end the owner's drag"
    );
    assert!(f.manager.geometry(f.id_b).is_none());
    // Topology changed canonical slots. Present that actual frame before
    // later pointer input uses the surviving neighbor's rendered center.
    let actor = strip_drawn_geometry(&f.manager, f.id_a).unwrap();
    assert!(!f.manager.step_strip_view(0.0));
    assert_eq!(
        strip_drawn_geometry(&f.manager, f.id_c).unwrap(),
        f.manager.geometry(f.id_c).unwrap()
    );
    assert_eq!(strip_drawn_geometry(&f.manager, f.id_a).unwrap(), actor);
    let (conn, mut queue, mut client) = connect(&mut f.comp);
    map_toplevel(
        &mut f.comp,
        &conn,
        &mut queue,
        &mut client,
        "mapped-during-strip-drag",
    );
    f.manager.reconcile(&mut f.comp.state);
    assert!(
        f.manager.grab_active(),
        "an unrelated map preserves live actor ownership"
    );
    assert!(!f.manager.step_strip_view(0.0));
    assert_eq!(
        strip_drawn_geometry(&f.manager, f.id_c).unwrap(),
        f.manager.geometry(f.id_c).unwrap()
    );
    assert_eq!(strip_drawn_geometry(&f.manager, f.id_a).unwrap(), actor);
    let mapped = f
        .manager
        .model()
        .windows()
        .find(|window| window.id != f.id_a && window.id != f.id_c)
        .unwrap()
        .id;
    // finish_map inserts immediately right of focused A: [A, new, C].
    // The unchanged motion crosses new, not C.
    let canonical_a = f.manager.geometry(f.id_a).unwrap();
    let canonical_new = f.manager.geometry(mapped).unwrap();
    let canonical_c = f.manager.geometry(f.id_c).unwrap();
    assert!(canonical_a.loc.x < canonical_new.loc.x);
    assert!(canonical_new.loc.x < canonical_c.loc.x);
    // Mid-height, so the gap before C is nearer than any window edge.
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x + 950.0, pos.y + 340.0).into(), 13);
    let center = |rect: smithay::utils::Rectangle<i32, Logical>| {
        f64::from(rect.loc.x) + f64::from(rect.size.w) / 2.0
    };
    let actor_center = center(strip_drawn_geometry(&f.manager, f.id_a).unwrap());
    assert!(actor_center > center(strip_drawn_geometry(&f.manager, mapped).unwrap()));
    assert!(actor_center < center(strip_drawn_geometry(&f.manager, f.id_c).unwrap()));
    let (preview_owner, insertion) = f.manager.tile_preview(&f.comp.state).unwrap();
    assert_eq!(preview_owner, f.id_a);
    assert_eq!(insertion.size.w, 300);
    assert_eq!(
        insertion.loc.x,
        strip_drawn_geometry(&f.manager, f.id_c).unwrap().loc.x - 8 - 150
    );
    // A different release cannot commit the initiating left-button grab.
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT + 1, false, 13);
    assert!(f.manager.grab_active());
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), canonical_a);
    assert_eq!(f.manager.geometry(mapped).unwrap(), canonical_new);
    assert_eq!(f.manager.geometry(f.id_c).unwrap(), canonical_c);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 14);
    assert!(!f.manager.grab_active());
    assert!(f.manager.geometry(f.id_b).is_none());
    // Commit exactly the observed insertion [new, A, C], not [new, C, A].
    assert!(f.manager.geometry(mapped).unwrap().loc.x < f.manager.geometry(f.id_a).unwrap().loc.x);
    assert!(f.manager.geometry(f.id_a).unwrap().loc.x < f.manager.geometry(f.id_c).unwrap().loc.x);
    assert_eq!(f.manager.model().windows().count(), 3);
    assert!(f.manager.tile_preview(&f.comp.state).is_none());
    let _keep = (conn, queue, client);
}

#[test]
fn strip_reorder_preserves_unrelated_workspace_geometry_and_identity() {
    let mut f = three_windows();
    f.manager.move_to_workspace(&mut f.comp.state, f.id_c, 1);
    f.manager.switch_workspace(&mut f.comp.state, 0);
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let other = f.manager.geometry(f.id_c).unwrap();
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    f.manager.pointer_motion(
        &mut f.comp.state,
        (pos.x + 1000.0, pos.y + 340.0).into(),
        12,
    );
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 13);
    assert_eq!(f.manager.geometry(f.id_c).unwrap(), other);
    assert_eq!(f.manager.model().window(f.id_c).unwrap().workspace, 1);
    assert!(f.manager.geometry(f.id_a).unwrap().loc.x > f.manager.geometry(f.id_b).unwrap().loc.x);
}

#[test]
fn strip_left_edge_resize_preserves_opposite_edge_then_release_follows_focus() {
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let before = f.manager.geometry(f.id_a).unwrap();
    let pos = start_strip_resize(&mut f, true);
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x - 100.0, pos.y).into(), 22);
    let after = f.manager.geometry(f.id_a).unwrap();
    assert_eq!(after.size.w, before.size.w + 100);
    assert_eq!(
        after.loc.x + after.size.w,
        before.loc.x + before.size.w,
        "opposite edge remains anchored while overflow permits it"
    );
    assert!(after.loc.x < before.loc.x);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 23);
    let released = f.manager.geometry(f.id_a).unwrap();
    assert!(released.loc.x >= 0, "release restores minimal focus-follow");
    assert_eq!(released.size, after.size);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
}

#[test]
fn strip_actor_extreme_finite_deltas_are_safe_and_nonfinite_input_cancels() {
    for delta in [1e300, -1e300] {
        let mut f = three_windows();
        f.manager.set_scroll(&mut f.comp.state, true);
        f.manager.focus(&mut f.comp.state, Some(f.id_a));
        let id_a = f.id_a;
        let pos = start_strip_drag(&mut f, id_a);
        f.manager
            .pointer_motion(&mut f.comp.state, (delta, delta).into(), 12);
        let drawn = strip_drawn_geometry(&f.manager, f.id_a).unwrap();
        // Bounds include extents; subsequent renderer/hit-test additions
        // remain representable even for finite input far beyond i32.
        assert!(drawn.loc.x.checked_add(drawn.size.w).is_some());
        assert!(drawn.loc.y.checked_add(drawn.size.h).is_some());
        let _ = f
            .manager
            .window_at((f64::from(drawn.loc.x), f64::from(drawn.loc.y)).into());
        let _ = f.manager.tile_preview(&f.comp.state);
        assert!(f.manager.cancel_strip_pointer(&mut f.comp.state));
        f.manager
            .pointer_button(&mut f.comp.state, BTN_LEFT, false, 13);
        release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
        f.manager.pointer_motion(&mut f.comp.state, pos, 14);
        let pos = start_strip_drag(&mut f, id_a);
        f.manager
            .pointer_motion(&mut f.comp.state, (f64::NAN, pos.y).into(), 15);
        assert!(!f.manager.grab_active());
        assert!(f.manager.tile_preview(&f.comp.state).is_none());
    }
}

#[test]
fn strip_super_drag_second_button_preserves_initiator_and_balanced_client_events() {
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    // Not the right button: that one toggles where the move drops.
    let second = BTN_LEFT + 2;
    f.manager
        .pointer_button(&mut f.comp.state, second, true, 12);
    sync_three(&mut f);
    assert!(f.manager.grab_active());
    assert_eq!(
        f.client_a.pointer_buttons,
        vec![(second, true)],
        "Super drag's initiating press remains swallowed, second press is balanced client input"
    );
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x + 750.0, pos.y).into(), 13);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 14);
    assert!(
        !f.manager.grab_active(),
        "original initiating release still commits"
    );
    f.manager
        .pointer_button(&mut f.comp.state, second, false, 15);
    sync_three(&mut f);
    assert_eq!(
        f.client_a.pointer_buttons,
        vec![(second, true), (second, false)],
        "neither an unmatched original release nor an overwritten swallowed owner may leak"
    );
    assert!(f.client_b.pointer_buttons.is_empty());
    assert!(f.client_c.pointer_buttons.is_empty());
}

/// Column ids of the active strip, left to right by canonical position.
fn strip_column_order(f: &ThreeFixture) -> Vec<u64> {
    let mut columns =
        [f.id_a, f.id_b, f.id_c].map(|id| (f.manager.geometry(id).unwrap().loc.x, id));
    columns.sort();
    columns.into_iter().map(|(_, id)| id).collect()
}

#[test]
fn strip_pointer_resize_clamps_width_and_escape_restores_preset() {
    use tuna_compositor::windows::MIN_WINDOW_SIZE;
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let before = [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap());
    let offset = f.manager.strip_offset();
    let work_w = f.comp.state.primary_size().w;
    let pos = start_strip_resize(&mut f, false);
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x - 5000.0, pos.y).into(), 22);
    assert_eq!(
        f.manager.geometry(f.id_a).unwrap().size.w,
        MIN_WINDOW_SIZE.0,
        "shrinking past the minimum stops at the interactive minimum"
    );
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x + 1e6, pos.y).into(), 23);
    let widest = f.manager.geometry(f.id_a).unwrap();
    assert_eq!(widest.size.w, work_w * 4, "growth stops at the strip bound");
    assert_eq!(widest.size.h, before[0].size.h);
    assert_eq!(
        f.manager.geometry(f.id_b).unwrap().loc.x,
        widest.loc.x + widest.size.w + 16,
        "the neighbor follows the clamped edge one gap away"
    );
    press(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    assert!(!f.manager.grab_active());
    assert_eq!(
        [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap()),
        before,
        "cancel restores the preset width and every neighbor"
    );
    assert_eq!(f.manager.strip_offset(), offset);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 24);
    release(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    // The restored column still cycles presets from its preset slot.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert!(f.manager.geometry(f.id_a).unwrap().size.w > before[0].size.w);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
}

#[test]
fn strip_pointer_width_and_order_survive_layout_round_trip() {
    let mut f = three_windows();
    let floating = [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap());
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let preset_width = f.manager.geometry(f.id_a).unwrap().size.w;
    let pos = start_strip_resize(&mut f, false);
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x + 61.0, pos.y).into(), 22);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 23);
    assert!(!f.manager.grab_active());
    let resized = f.manager.geometry(f.id_a).unwrap().size.w;
    assert_eq!(resized, preset_width + 61);
    let before_drag = strip_column_order(&f);
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    f.manager.pointer_motion(
        &mut f.comp.state,
        (pos.x + 1000.0, pos.y + 340.0).into(),
        24,
    );
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 25);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    let dropped = strip_column_order(&f);
    assert_ne!(dropped, before_drag, "the pointer drop reordered the strip");
    assert!(f.manager.geometry(f.id_a).unwrap().loc.x > f.manager.geometry(f.id_b).unwrap().loc.x);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.w, resized);

    f.manager.set_scroll(&mut f.comp.state, false);
    assert_eq!(
        [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap()),
        floating,
        "leaving the strip restores every floating rectangle"
    );
    f.manager.set_scroll(&mut f.comp.state, true);
    assert_eq!(
        strip_column_order(&f),
        dropped,
        "re-entering keeps the dropped column order"
    );
    assert_eq!(
        f.manager.geometry(f.id_a).unwrap().size.w,
        resized,
        "re-entering keeps the pointer-set column width"
    );
}

/// Press `keys` in order, then release them in reverse: one chord.
fn chord3(f: &mut ThreeFixture, keys: &[u32]) {
    for key in keys {
        press(&mut f.manager, &mut f.comp, *key);
    }
    for key in keys.iter().rev() {
        release(&mut f.manager, &mut f.comp, *key);
    }
}

fn rects3(f: &ThreeFixture) -> [smithay::utils::Rectangle<i32, Logical>; 3] {
    [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap())
}

fn client_of(f: &mut ThreeFixture, id: u64) -> &mut Client {
    if id == f.id_a {
        &mut f.client_a
    } else if id == f.id_b {
        &mut f.client_b
    } else {
        &mut f.client_c
    }
}

/// Press on `id`'s drawn window at `at` inside it, then ask its own client
/// for an xdg resize from `edge` with that genuine press serial. Each call
/// presses a second after the last, too late for a double click.
fn client_resize(
    f: &mut ThreeFixture,
    id: u64,
    at: (i32, i32),
    edge: wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge,
) -> Point<f64, Logical> {
    let time = f.press_time + 1000;
    client_resize_at(f, id, at, edge, time)
}

/// [`client_resize`] with the press at `time`.
fn client_resize_at(
    f: &mut ThreeFixture,
    id: u64,
    at: (i32, i32),
    edge: wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge,
    time: u32,
) -> Point<f64, Logical> {
    f.press_time = time;
    f.manager.set_motion_allowed(false);
    assert!(!f.manager.step_strip_view(0.0));
    let g = strip_drawn_geometry(&f.manager, id).unwrap();
    let pos: Point<f64, Logical> = (f64::from(g.loc.x + at.0), f64::from(g.loc.y + at.1)).into();
    f.manager.pointer_motion(&mut f.comp.state, pos, time);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, time);
    sync_three(f);
    request_resize(f, id, edge);
    pos
}

/// `id`'s client asks for a resize from `edge` with its last press serial.
fn request_resize(
    f: &mut ThreeFixture,
    id: u64,
    edge: wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge,
) {
    let client = client_of(f, id);
    let serial = client
        .pointer_press_serial
        .expect("actual pointer press serial");
    client
        .toplevel
        .as_ref()
        .unwrap()
        .resize(client.seat.as_ref().unwrap(), serial, edge);
    sync_three(f);
    f.manager.reconcile(&mut f.comp.state);
}

/// Ask `id`'s client for new xdg min/max sizes and let the strip see them.
fn set_size_limits(f: &mut ThreeFixture, id: u64, min: (i32, i32), max: (i32, i32)) {
    let client = client_of(f, id);
    let toplevel = client.toplevel.as_ref().unwrap();
    toplevel.set_min_size(min.0, min.1);
    toplevel.set_max_size(max.0, max.1);
    client.surface.as_ref().unwrap().commit();
    sync_three(f);
    f.manager.reconcile(&mut f.comp.state);
}

#[test]
fn strip_consume_and_expel_follow_niri_columns_and_keep_widths() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    // Super+[ on the first column and Super+] on the last do nothing.
    let rest = rects3(&f);
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, LEFT_BRACE_KEYCODE],
    );
    assert_eq!(rects3(&f), rest);
    // The column, not the window, owns the width: widen A's first.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, R_KEYCODE]);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.w, 826);
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    clear_three(&mut f);

    // A lone B joins the bottom of the column on its left; the column's
    // free height is shared evenly (two automatic heights).
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, LEFT_BRACE_KEYCODE],
    );
    let [a, b, c] = rects3(&f);
    assert_eq!((b.loc.x, b.size.w), (a.loc.x, 826));
    assert_eq!((a.loc.y, a.size.h), (48, 360));
    assert_eq!((b.loc.y, b.size.h), (48 + 360 + 16, 360));
    assert_eq!(
        c.loc.x,
        a.loc.x + 826 + 16,
        "C closes ranks behind the column"
    );
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.configure_sizes.last() == Some(&(826, 360))
    });

    // Up/Down move focus inside the shared column; Shift moves B up.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, ARROW_UP_KEYCODE]);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, ARROW_DOWN_KEYCODE]);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, ARROW_UP_KEYCODE],
    );
    let [a, b, _] = rects3(&f);
    assert_eq!((b.loc.y, a.loc.y), (48, 48 + 360 + 16));
    assert_eq!(f.manager.model().focused(), Some(f.id_b));

    // A shared B leaves for a new column on its right with the width of
    // the column it left; A is alone and full height again.
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, RIGHT_BRACE_KEYCODE],
    );
    let [a, b, c] = rects3(&f);
    assert_eq!((a.loc.y, a.size.h), (48, 736));
    assert_eq!((b.loc.x, b.size.w), (a.loc.x + 826 + 16, 826));
    assert_eq!((b.loc.y, b.size.h), (48, 736));
    assert_eq!(c.loc.x, b.loc.x + 826 + 16);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));

    // Super+I from A takes the next column's top window; Super+O sends
    // the bottom one back out, focus staying in the source column.
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    let [a, b, _] = rects3(&f);
    assert_eq!((b.loc.x, b.loc.y), (a.loc.x, 48 + 360 + 16));
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, O_KEYCODE]);
    let [a, b, _] = rects3(&f);
    assert_eq!(a.size.h, 736);
    assert_eq!(b.loc.x, a.loc.x + 826 + 16);
    assert_eq!(
        f.manager.model().focused(),
        Some(f.id_a),
        "expelling the focused bottom window keeps focus in its column"
    );

    sync_three(&mut f);
    for client in [&f.client_a, &f.client_b, &f.client_c] {
        assert!(
            !client.keys.iter().any(|(key, pressed)| *pressed
                && [
                    LEFT_BRACE_KEYCODE,
                    RIGHT_BRACE_KEYCODE,
                    I_KEYCODE,
                    O_KEYCODE
                ]
                .contains(key)),
            "column chords must be consumed: {:?}",
            client.keys
        );
    }
}

/// PaperWM's grow and shrink, focus, move and first/last chords.
#[test]
fn strip_paperwm_chords_resize_focus_and_move() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let width = |f: &ThreeFixture| f.manager.geometry(f.id_a).unwrap().size.w;

    // A tenth of the 1280px work area per press, up to the full width.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, EQUAL_KEYCODE]);
    assert_eq!(width(&f), 616 + 128);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, MINUS_KEYCODE]);
    assert_eq!(width(&f), 616);
    for _ in 0..10 {
        chord3(&mut f, &[SUPER_LEFT_KEYCODE, EQUAL_KEYCODE]);
    }
    assert_eq!(width(&f), 1280 - 32);

    chord3(&mut f, &[SUPER_LEFT_KEYCODE, END_KEYCODE]);
    assert_eq!(f.manager.model().focused(), Some(f.id_c));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, COMMA_KEYCODE]);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, HOME_KEYCODE]);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));

    // Moving A right puts B first.
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, DOT_KEYCODE],
    );
    let [a, b, _] = rects3(&f);
    assert!(b.loc.x < a.loc.x);

    // With Shift, the height of a window in a shared column.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    let before = f.manager.geometry(f.id_a).unwrap().size.h;
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, EQUAL_KEYCODE],
    );
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.h, before + 76);
}

#[test]
fn gnome_mode_forwards_column_chords_untouched() {
    let mut f = three_windows();
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let before = rects3(&f);
    clear_three(&mut f);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, LEFT_BRACE_KEYCODE]);
    sync_three(&mut f);
    assert_eq!(rects3(&f), before);
    assert!(f.client_a.keys.contains(&(LEFT_BRACE_KEYCODE, true)));
}

/// niri's `toggle-column-tabbed-display` (Super+W): a column shows one
/// tab at full column height, Up/Down switch tabs, the other tabs are
/// hidden, and the display survives a Super+Shift+T round trip.
#[test]
fn super_w_tabs_a_column_showing_one_window_at_a_time() {
    fn shown(f: &ThreeFixture, expected: &[u64]) {
        let mut drawn: Vec<u64> = f
            .manager
            .render_entries()
            .into_iter()
            .map(|entry| entry.0)
            .filter(|id| [f.id_a, f.id_b].contains(id))
            .collect();
        let mut expected = expected.to_vec();
        drawn.sort_unstable();
        expected.sort_unstable();
        assert_eq!(drawn, expected);
    }

    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    // Super+I takes B into A's column, stacked below A.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    shown(&f, &[f.id_a, f.id_b]);

    // Super+W tabs the column: both members get the full column height,
    // and only the focused tab (A) is drawn.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, W_KEYCODE]);
    let [a, b, _] = rects3(&f);
    assert_eq!((a.loc.y, a.size.h), (48, 736));
    assert_eq!((b.loc.x, b.loc.y, b.size.h), (a.loc.x, 48, 736));
    shown(&f, &[f.id_a]);

    // Super+Down focuses the next tab, which replaces A on screen.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, ARROW_DOWN_KEYCODE]);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    shown(&f, &[f.id_b]);

    // Super+Shift+T out of scroll mode shows both windows again, and back
    // in keeps the tabbed display.
    assert!(f.manager.set_scroll(&mut f.comp.state, false));
    shown(&f, &[f.id_a, f.id_b]);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    shown(&f, &[f.id_b]);

    // Super+W again splits the column back into its two heights.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, W_KEYCODE]);
    let [a, b, _] = rects3(&f);
    assert_eq!((a.loc.y, a.size.h), (48, 360));
    assert_eq!((b.loc.y, b.size.h), (48 + 360 + 16, 360));
    shown(&f, &[f.id_a, f.id_b]);
}

/// A workspace slide renders through `sliding_entries`; inactive tabs of a
/// tabbed column must stay hidden there too.
#[test]
fn tabbed_column_draws_only_its_active_tab_during_a_workspace_slide() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(true);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, W_KEYCODE]);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));

    let t0 = std::time::Duration::from_secs(10);
    let on = tuna_shell_control::MotionPolicy::default();
    let active = f.manager.model().active_workspace();
    let workspaces = f.manager.model().workspaces().to_vec();
    f.manager
        .workspace_slide_mut()
        .observe(active, &workspaces, 1280, on, false, t0);
    assert!(f.manager.switch_relative(&mut f.comp.state, 1));
    let active = f.manager.model().active_workspace();
    let workspaces = f.manager.model().workspaces().to_vec();
    f.manager
        .workspace_slide_mut()
        .observe(active, &workspaces, 1280, on, false, t0);
    assert!(f
        .manager
        .workspace_slide_mut()
        .step(t0 + std::time::Duration::from_millis(125)));

    let mut drawn: Vec<u64> = f
        .manager
        .render_entries()
        .into_iter()
        .map(|entry| entry.0)
        .filter(|id| [f.id_a, f.id_b].contains(id))
        .collect();
    drawn.sort_unstable();
    assert_eq!(drawn, vec![f.id_a]);
}

/// A tabbed column holding all three windows, A's tab shown.
fn three_tabs() -> ThreeFixture {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    // Super+I twice takes B and then C into A's column.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, W_KEYCODE]);
    assert!(!f.manager.step_strip_view(0.0));
    f
}

/// The indicator as `(window, x, y, width, height, active)` rows.
fn tab_rows(f: &ThreeFixture) -> Vec<(u64, i32, i32, i32, i32, bool)> {
    f.manager
        .tab_indicators()
        .into_iter()
        .map(|tab| {
            let r = tab.rect;
            (tab.id, r.loc.x, r.loc.y, r.size.w, r.size.h, tab.active)
        })
        .collect()
}

/// Click `button` in the middle of `id`'s tab segment.
fn click_tab(f: &mut ThreeFixture, id: u64, button: u32) {
    let rect = f
        .manager
        .tab_indicators()
        .into_iter()
        .find(|tab| tab.id == id)
        .unwrap()
        .rect;
    let pos = Point::from((
        f64::from(rect.loc.x) + f64::from(rect.size.w) / 2.0,
        f64::from(rect.loc.y) + f64::from(rect.size.h) / 2.0,
    ));
    f.manager.pointer_motion(&mut f.comp.state, pos, 6000);
    for (pressed, time) in [(true, 6001), (false, 6002)] {
        f.manager.on_input(
            &mut f.comp.state,
            ManagerInput::Button {
                button,
                pressed,
                time,
            },
        );
    }
}

/// niri's tab indicator (`src/layout/tab_indicator.rs`): one 4px segment
/// per member in the gap left of the column, 5px from it, sharing the shown
/// window's height, with the active tab marked.
#[test]
fn tab_indicator_has_one_segment_per_member_beside_the_column() {
    let mut f = three_tabs();
    let [a, _, _] = rects3(&f);
    assert_eq!((a.loc.x, a.loc.y, a.size.h), (16, 48, 736));
    assert_eq!(
        tab_rows(&f),
        vec![
            (f.id_a, 7, 48, 4, 242, true),
            (f.id_b, 7, 294, 4, 243, false),
            (f.id_c, 7, 541, 4, 243, false),
        ]
    );
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, ARROW_DOWN_KEYCODE]);
    let active: Vec<bool> = tab_rows(&f).iter().map(|row| row.5).collect();
    assert_eq!(active, vec![false, true, false]);
}

/// The segments stay in the gap, outside the shown tab's border (#2027),
/// and only the shown tab has one.
#[test]
fn tab_indicator_stays_outside_the_strip_border() {
    let mut f = three_tabs();
    f.manager
        .set_strip_border(&mut f.comp.state, strip_border(8));
    f.manager.step_strip_view(0.0);
    let [a, _, _] = rects3(&f);
    assert_eq!((a.loc.x, a.loc.y, a.size.h), (24, 56, 720));
    for (_, x, _, w, _, _) in tab_rows(&f) {
        assert_eq!((x, w), (7, 4));
        assert!(x + w <= a.loc.x - 8);
    }
    let bordered: Vec<u64> = f
        .manager
        .bordered_windows()
        .into_iter()
        .map(|(id, ..)| id)
        .collect();
    assert_eq!(bordered, vec![f.id_a]);
    // A gap too narrow for the segments still keeps them off the border.
    f.manager.set_strip_preferences(
        &mut f.comp.state,
        3,
        vec![0.5],
        tuna_compositor::windows::CenterFocusedColumn::Never,
    );
    f.manager.step_strip_view(0.0);
    let a = f.manager.geometry(f.id_a).unwrap();
    for (_, x, _, w, _, _) in tab_rows(&f) {
        assert_eq!((x, w), (a.loc.x - 8 - 3, 3));
    }
}

#[test]
fn tab_indicator_shows_only_for_shared_tabbed_columns_in_scroll_mode() {
    let mut f = three_tabs();
    // GNOME mode draws none, and scroll mode brings it back.
    assert!(f.manager.set_scroll(&mut f.comp.state, false));
    assert_eq!(tab_rows(&f), vec![]);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert_eq!(tab_rows(&f).len(), 3);
    // A fullscreen tab covers the output: no gap, no indicator.
    let chord = [SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, F_KEYCODE];
    chord3(&mut f, &chord);
    assert_eq!(tab_rows(&f), vec![]);
    chord3(&mut f, &chord);
    assert_eq!(tab_rows(&f).len(), 3);
    // Untabbed: the same column stacks its windows.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, W_KEYCODE]);
    assert_eq!(tab_rows(&f), vec![]);
    // Tabbed with a single member.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, O_KEYCODE]);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, O_KEYCODE]);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, W_KEYCODE]);
    assert!(f.manager.focused_column_tabbed());
    assert_eq!(tab_rows(&f), vec![]);
}

/// The indicator follows the drawn column, not its target, while the view
/// springs.
#[test]
fn tab_indicator_moves_with_the_strip_spring() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, W_KEYCODE]);
    // Widening A's column pushes C out of view; focusing C scrolls to it.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, F_KEYCODE]);
    assert!(!f.manager.step_strip_view(0.0));
    f.manager.set_motion_allowed(true);
    f.manager.focus(&mut f.comp.state, Some(f.id_c));
    assert!(f.manager.step_strip_view(0.05));
    let drawn = f.manager.render_geometry(f.id_a).unwrap();
    assert_ne!(drawn.loc.x, f.manager.geometry(f.id_a).unwrap().loc.x);
    assert_eq!(tab_rows(&f)[0].1, drawn.loc.x - 9);
}

/// A primary press on a segment shows that member's tab and stays with the
/// compositor.
#[test]
fn clicking_a_tab_segment_shows_that_tab_and_reaches_no_client() {
    let mut f = three_tabs();
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);
    assert_eq!(f.manager.tab_hidden_ids(), vec![b, c]);
    click_tab(&mut f, b, BTN_LEFT);
    assert_eq!(f.manager.model().focused(), Some(b));
    assert_eq!(f.manager.tab_hidden_ids(), vec![a, c]);
    let active: Vec<bool> = tab_rows(&f).iter().map(|row| row.5).collect();
    assert_eq!(active, vec![false, true, false]);
    // Another button does nothing to the tabs.
    click_tab(&mut f, c, 0x112);
    assert_eq!(f.manager.tab_hidden_ids(), vec![a, c]);
    click_tab(&mut f, a, BTN_LEFT);
    assert_eq!(f.manager.tab_hidden_ids(), vec![b, c]);
    sync_three(&mut f);
    for client in [&f.client_a, &f.client_b, &f.client_c] {
        assert!(
            !client
                .pointer_buttons
                .iter()
                .any(|(button, _)| *button == BTN_LEFT),
            "a tab click reached a client: {:?}",
            client.pointer_buttons
        );
    }

    // The overview draws no indicator, so nothing there takes the click.
    f.manager.set_overview_open(true);
    click_tab(&mut f, b, BTN_LEFT);
    assert_eq!(f.manager.tab_hidden_ids(), vec![b, c]);
}

/// niri's Mod+F `maximize-column` and Mod+C `center-column` (GNOME 51
/// binds neither): Super+F gives the focused column the full work-area
/// width and gives its width back on repeat; Super+C centers it as far
/// as the strip's ends allow.
#[test]
fn super_f_toggles_full_width_and_super_c_centers_like_niri() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    assert_eq!(f.manager.strip_offset(), 632.0);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, F_KEYCODE]);
    let [a, b, c] = rects3(&f);
    assert_eq!((b.loc.x, b.size.w), (16, 1280 - 32));
    assert_eq!((a.size.w, c.size.w), (616, 616));
    assert!(f.manager.is_maximized(f.id_b));
    sync_three(&mut f);
    assert!(has_state(f.client_b.configure_states.last().unwrap(), 1));
    assert!(!f.client_b.keys.contains(&(F_KEYCODE, true)));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, F_KEYCODE]);
    assert_eq!(f.manager.geometry(f.id_b).unwrap().size.w, 616);
    assert!(!f.manager.is_maximized(f.id_b));
    sync_three(&mut f);
    assert!(!has_state(f.client_b.configure_states.last().unwrap(), 1));

    // A client maximize and Super+F share the same full-width state.
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_b, true));
    assert!(f.manager.is_maximized(f.id_b));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, F_KEYCODE]);
    assert_eq!(f.manager.geometry(f.id_b).unwrap().size.w, 616);
    assert!(!f.manager.is_maximized(f.id_b));
    sync_three(&mut f);
    assert!(!has_state(f.client_b.configure_states.last().unwrap(), 1));

    // Centered: gap + start - (work - width) / 2 = 16 + 632 - 332.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, C_KEYCODE]);
    assert_eq!(f.manager.strip_offset(), 316.0);
    assert_eq!(f.manager.geometry(f.id_b).unwrap().loc.x, 332);
    // The first column cannot center past the strip's start.
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, C_KEYCODE]);
    assert_eq!(f.manager.strip_offset(), 0.0);
    sync_three(&mut f);
    assert!(!f.client_a.keys.contains(&(C_KEYCODE, true)));

    // Super+R after Super+F steps on from the full width: the first
    // preset, as nothing is wider.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, F_KEYCODE]);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.w, 1248);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, R_KEYCODE]);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.w, 405);
}

#[test]
fn gnome_mode_forwards_super_f_and_super_c() {
    let mut f = three_windows();
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let before = rects3(&f);
    clear_three(&mut f);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, F_KEYCODE]);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, C_KEYCODE]);
    sync_three(&mut f);
    assert_eq!(rects3(&f), before);
    assert!(f.client_a.keys.contains(&(F_KEYCODE, true)));
    assert!(f.client_a.keys.contains(&(C_KEYCODE, true)));
}

/// Super+Ctrl+B (PaperWM `toggle-top-and-position-bar`) hides the top bar
/// and shows it again without moving a window, the view, the focus or the
/// workspace, and the key reaches no client.
#[test]
fn super_ctrl_b_toggles_the_top_bar_and_moves_nothing() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_c));
    let layout = |f: &ThreeFixture| {
        (
            rects3(f),
            f.manager.strip_offset(),
            f.manager.model().focused(),
            f.manager.model().active_workspace(),
        )
    };
    let before = layout(&f);
    clear_three(&mut f);
    let chord = [SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, B_KEYCODE];
    assert!(!f.manager.top_bar_hidden());
    chord3(&mut f, &chord);
    assert!(f.manager.top_bar_hidden());
    assert_eq!(layout(&f), before);
    chord3(&mut f, &chord);
    assert!(!f.manager.top_bar_hidden());
    assert_eq!(layout(&f), before);
    sync_three(&mut f);
    assert!(!f.client_c.keys.contains(&(B_KEYCODE, true)));

    // Other B chords are not the toggle.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, B_KEYCODE]);
    assert!(!f.manager.top_bar_hidden());
}

/// Scroll mode with alpha, beta and gamma on workspace 0 of 0 to 5, named
/// `names` by position, and the top bar off on the workspaces `listed`
/// (`workspaces-without-top-bar`, #2006).
fn without_top_bar(names: &[&str], listed: &[&str]) -> ThreeFixture {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.set_kept_workspaces(5));
    tick_compaction(&mut f.manager);
    assert_eq!(f.manager.model().workspaces(), &[0, 1, 2, 3, 4, 5]);
    f.manager.focus(&mut f.comp.state, Some(f.id_c));
    let names = names.iter().map(|name| name.to_string()).collect();
    f.manager
        .set_open_on_workspace(std::collections::HashMap::new(), names);
    list_without_top_bar(&mut f, listed);
    f
}

fn list_without_top_bar(f: &mut ThreeFixture, listed: &[&str]) {
    let listed: Vec<String> = listed.iter().map(|name| name.to_string()).collect();
    f.manager.set_workspaces_without_top_bar(&listed);
}

/// Whether the top bar is hidden on `workspace`, which becomes active.
fn top_bar_hidden_on(f: &mut ThreeFixture, workspace: u32) -> bool {
    if f.manager.model().active_workspace() != workspace {
        assert!(f.manager.switch_workspace(&mut f.comp.state, workspace));
        // The switch drops the empty workspaces; the tick keeps the named.
        tick_compaction(&mut f.manager);
    }
    f.manager.top_bar_hidden()
}

const TOP_BAR_CHORD: [u32; 3] = [SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, B_KEYCODE];

/// Every workspace with a listed name goes without the top bar, no other
/// does, and no window moves for it.
#[test]
fn a_listed_workspace_has_no_top_bar_and_no_window_moves() {
    let mut f = without_top_bar(&["Mail", "Code", " Mail ", "mail", " "], &[]);
    let before = (rects3(&f), f.manager.strip_offset());
    for workspace in 0..=5 {
        assert!(!top_bar_hidden_on(&mut f, workspace), "empty by default");
    }
    assert!(!top_bar_hidden_on(&mut f, 0));

    list_without_top_bar(&mut f, &["  Mail", "", " "]);
    assert!(f.manager.top_bar_hidden(), "live, without a switch");
    assert_eq!((rects3(&f), f.manager.strip_offset()), before);
    // Code, another Mail, another case, a blank name, no name.
    let hidden = [1, 2, 3, 4, 5].map(|workspace| top_bar_hidden_on(&mut f, workspace));
    assert_eq!(hidden, [false, true, false, false, false]);
    assert!(top_bar_hidden_on(&mut f, 0));
    assert_eq!((rects3(&f), f.manager.strip_offset()), before);

    // Only scroll mode hides the bar.
    f.manager.set_scroll(&mut f.comp.state, false);
    assert!(!f.manager.top_bar_hidden());
    f.manager.set_scroll(&mut f.comp.state, true);
    assert!(f.manager.top_bar_hidden());
}

/// Super+Ctrl+B on a listed workspace acts on its name alone, and on any
/// other workspace as if there were no list.
#[test]
fn super_ctrl_b_on_a_listed_workspace_changes_that_name_only() {
    let mut f = without_top_bar(&["Mail", "Code", "Chat"], &["Mail", "Chat"]);
    let before = (rects3(&f), f.manager.strip_offset());
    chord3(&mut f, &TOP_BAR_CHORD);
    assert!(!f.manager.top_bar_hidden(), "brought back");
    assert_eq!((rects3(&f), f.manager.strip_offset()), before);
    assert!(!top_bar_hidden_on(&mut f, 1), "the session's choice stays");
    assert!(top_bar_hidden_on(&mut f, 2), "the other name stays hidden");
    assert!(!top_bar_hidden_on(&mut f, 0), "remembered");

    // Unlisted: the session-wide choice, which no listed name follows.
    assert!(!top_bar_hidden_on(&mut f, 1));
    chord3(&mut f, &TOP_BAR_CHORD);
    assert!(f.manager.top_bar_hidden());
    assert!(top_bar_hidden_on(&mut f, 3), "every unlisted workspace");
    assert!(!top_bar_hidden_on(&mut f, 0));
    chord3(&mut f, &TOP_BAR_CHORD);
    assert!(f.manager.top_bar_hidden(), "a second press hides it again");
    assert!(top_bar_hidden_on(&mut f, 1));
    chord3(&mut f, &TOP_BAR_CHORD);
    assert!(!f.manager.top_bar_hidden());
}

/// A name that leaves the list and returns starts hidden again; one that
/// stays keeps what the chord chose.
#[test]
fn a_name_that_leaves_the_list_forgets_the_top_bar_chord() {
    let mut f = without_top_bar(&["Mail", "Code"], &["Mail"]);
    chord3(&mut f, &TOP_BAR_CHORD);
    assert!(!f.manager.top_bar_hidden());
    list_without_top_bar(&mut f, &["Code", " Mail "]);
    assert!(!f.manager.top_bar_hidden(), "still listed");
    list_without_top_bar(&mut f, &["Code"]);
    assert!(!f.manager.top_bar_hidden(), "unlisted");
    list_without_top_bar(&mut f, &["Mail"]);
    assert!(f.manager.top_bar_hidden(), "the override is gone");
}

/// The bar never stays hidden where the chord cannot bring it back:
/// floating mode shows it and sends Super+Ctrl+B to the client.
#[test]
fn gnome_mode_shows_the_top_bar_and_forwards_super_ctrl_b() {
    let mut f = three_windows();
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let chord = [SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, B_KEYCODE];
    clear_three(&mut f);
    chord3(&mut f, &chord);
    sync_three(&mut f);
    assert!(f.client_a.keys.contains(&(B_KEYCODE, true)));
    assert!(!f.manager.top_bar_hidden());

    f.manager.set_scroll(&mut f.comp.state, true);
    assert!(!f.manager.top_bar_hidden());
    chord3(&mut f, &chord);
    assert!(f.manager.top_bar_hidden());
    f.manager.set_scroll(&mut f.comp.state, false);
    assert!(!f.manager.top_bar_hidden());
    // Scroll mode remembers the choice for the session.
    f.manager.set_scroll(&mut f.comp.state, true);
    assert!(f.manager.top_bar_hidden());
}

/// niri's `reset-window-height` (Mod+Ctrl+R) and
/// `switch-preset-window-height` (Mod+Ctrl+Shift+R) in a shared column.
#[test]
fn super_ctrl_r_resets_and_super_ctrl_shift_r_cycles_window_height() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, LEFT_BRACE_KEYCODE],
    );
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let even = rects3(&f);
    assert_eq!(even[0].size.h, even[1].size.h);

    let ctrl_shift_r = [
        SUPER_LEFT_KEYCODE,
        CTRL_LEFT_KEYCODE,
        SHIFT_LEFT_KEYCODE,
        R_KEYCODE,
    ];
    // Work height 768, gap 16: presets 234, 360 and 485 pixels; the even
    // split is already 360, so the first press steps past it.
    chord3(&mut f, &ctrl_shift_r);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.h, 485);
    chord3(&mut f, &ctrl_shift_r);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.h, 234);
    chord3(&mut f, &ctrl_shift_r);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.h, 360);
    chord3(&mut f, &ctrl_shift_r);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.h, 485);

    // niri resets the focused window only: B is automatic already, so A
    // keeps its preset.
    let ctrl_r = [SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, R_KEYCODE];
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    chord3(&mut f, &ctrl_r);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.h, 485);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    chord3(&mut f, &ctrl_r);
    assert_eq!(rects3(&f), even);

    // In a tabbed column it works from any tab: A's preset is reset with
    // B the shown one, as splitting the column again shows.
    let tab = [SUPER_LEFT_KEYCODE, W_KEYCODE];
    chord3(&mut f, &ctrl_shift_r);
    chord3(&mut f, &tab);
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    chord3(&mut f, &ctrl_r);
    chord3(&mut f, &tab);
    assert_eq!(rects3(&f), even);
    sync_three(&mut f);
    assert!(!f.client_a.keys.contains(&(R_KEYCODE, true)));
}

/// Super+Ctrl+Alt+R is bound to nothing, so it reaches the client.
#[test]
fn scroll_mode_forwards_unbound_super_ctrl_alt_r() {
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    clear_three(&mut f);
    chord3(
        &mut f,
        &[
            SUPER_LEFT_KEYCODE,
            CTRL_LEFT_KEYCODE,
            ALT_LEFT_KEYCODE,
            R_KEYCODE,
        ],
    );
    sync_three(&mut f);
    assert!(f.client_a.keys.contains(&(R_KEYCODE, true)));
}

const EXPAND_CHORD: [u32; 3] = [SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, F_KEYCODE];
const CENTER_VISIBLE_CHORD: [u32; 3] = [SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, C_KEYCODE];

/// Three 616px columns A, B, C in scroll mode, motion off. The work area
/// is 1280px wide with 16px gaps.
fn strip3() -> ThreeFixture {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f
}

/// Super+Alt+R: `id`'s column from the default half to the first preset.
fn shrink_to_third(f: &mut ThreeFixture, id: u64) {
    f.manager.focus(&mut f.comp.state, Some(id));
    chord3(f, &[SUPER_LEFT_KEYCODE, ALT_LEFT_KEYCODE, R_KEYCODE]);
    assert_eq!(width_of(f, id), 405);
}

fn width_of(f: &ThreeFixture, id: u64) -> i32 {
    f.manager.geometry(id).unwrap().size.w
}

fn center_always(f: &mut ThreeFixture) {
    f.manager.set_strip_preferences(
        &mut f.comp.state,
        16,
        vec![0.3333333333, 0.5, 0.6666666667],
        tuna_compositor::windows::CenterFocusedColumn::Always,
    );
}

/// `strip3` with a column D between A and B, D and B at 405px: along the
/// strip A 0, D 632, B 1053, C 1474. The view scrolls 842px at most, so
/// the middle pair can be centered away from both ends. Keep the client.
fn strip4() -> (ThreeFixture, u64, impl Sized) {
    let mut f = strip3();
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let (conn, mut queue, mut client) = connect(&mut f.comp);
    map_toplevel(&mut f.comp, &conn, &mut queue, &mut client, "delta");
    f.manager.reconcile(&mut f.comp.state);
    let id_d = f.manager.model().focused().unwrap();
    let id_b = f.id_b;
    shrink_to_third(&mut f, id_b);
    shrink_to_third(&mut f, id_d);
    (f, id_d, (conn, queue, client))
}

/// niri's Mod+Ctrl+F `expand-column-to-available-width`: the column takes
/// what the other whole columns leave, and they stay whole.
#[test]
fn super_ctrl_f_expands_and_keeps_its_whole_neighbour_in_view() {
    // The first column of the strip.
    let mut f = strip3();
    let (id_a, id_b, id_c) = (f.id_a, f.id_b, f.id_c);
    shrink_to_third(&mut f, id_a);
    chord3(&mut f, &EXPAND_CHORD);
    let [a, b, _] = rects3(&f);
    assert_eq!((a.loc.x, a.size.w), (16, 616));
    assert_eq!((b.loc.x, b.size.w), (648, 616));
    sync_three(&mut f);
    assert!(!f.client_a.keys.contains(&(F_KEYCODE, true)));

    // A column inside the strip, with A cut off on its left and C whole
    // on its right: the view moves B to the left edge, so C stays whole.
    let mut f = strip3();
    shrink_to_third(&mut f, id_c);
    shrink_to_third(&mut f, id_b);
    assert_eq!(f.manager.strip_offset(), 210.0);
    chord3(&mut f, &EXPAND_CHORD);
    assert_eq!(f.manager.strip_offset(), 632.0);
    let [_, b, c] = rects3(&f);
    assert_eq!((b.loc.x, b.size.w), (16, 827));
    assert_eq!((c.loc.x, c.size.w), (859, 405));

    // Nothing left to take: a second press changes nothing.
    let expanded = rects3(&f);
    chord3(&mut f, &EXPAND_CHORD);
    assert_eq!(rects3(&f), expanded);

    // The whole neighbour on the left: it keeps the left edge.
    let mut f = strip3();
    shrink_to_third(&mut f, id_a);
    shrink_to_third(&mut f, id_b);
    assert_eq!(f.manager.strip_offset(), 0.0);
    chord3(&mut f, &EXPAND_CHORD);
    assert_eq!(f.manager.strip_offset(), 0.0);
    let [a, b, _] = rects3(&f);
    assert_eq!((a.loc.x, a.size.w), (16, 405));
    assert_eq!((b.loc.x, b.size.w), (437, 827));
}

/// niri does nothing when the focused column is not whole in view, a gap
/// from each edge, or is full width already.
#[test]
fn super_ctrl_f_leaves_a_cut_off_or_full_width_column_alone() {
    let mut f = strip3();
    let id_a = f.id_a;
    f.manager.focus(&mut f.comp.state, Some(id_a));
    // 8px from the edge, then 160px along: cut off both times.
    for (scroll, offset) in [(8.0, 8.0), (152.0, 160.0)] {
        assert!(f.manager.scroll_strip_view(&mut f.comp.state, scroll));
        let before = rects3(&f);
        chord3(&mut f, &EXPAND_CHORD);
        assert_eq!(f.manager.strip_offset(), offset);
        assert_eq!(rects3(&f), before);
    }

    // Full width: Super+F still has the column's own width to give back.
    f.manager.focus(&mut f.comp.state, None);
    f.manager.focus(&mut f.comp.state, Some(id_a));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, F_KEYCODE]);
    assert_eq!(width_of(&f, id_a), 1248);
    chord3(&mut f, &EXPAND_CHORD);
    assert_eq!(width_of(&f, id_a), 1248);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, F_KEYCODE]);
    assert_eq!(width_of(&f, id_a), 616);
}

/// With no other whole column, or with the focused column always
/// centered, niri toggles full width, which Super+F undoes.
#[test]
fn super_ctrl_f_alone_in_view_or_always_centered_is_full_width() {
    let mut f = strip3();
    let id_b = f.id_b;
    f.manager.focus(&mut f.comp.state, Some(id_b));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, C_KEYCODE]);
    assert_eq!(f.manager.strip_offset(), 316.0);
    chord3(&mut f, &EXPAND_CHORD);
    assert_eq!(width_of(&f, id_b), 1248);
    assert!(f.manager.is_maximized(id_b));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, F_KEYCODE]);
    assert_eq!(width_of(&f, id_b), 616);

    // B is whole beside D here, yet centering D leaves no room for both.
    let (mut f, id_d, _client) = strip4();
    center_always(&mut f);
    chord3(&mut f, &EXPAND_CHORD);
    assert_eq!(width_of(&f, id_d), 1248);
    assert!(f.manager.is_maximized(id_d));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, F_KEYCODE]);
    assert_eq!(width_of(&f, id_d), 405);
}

/// niri's Mod+Ctrl+C `center-visible-columns`: every whole column moves
/// as one group.
#[test]
fn super_ctrl_c_centers_the_whole_columns_as_a_group() {
    let (mut f, id_d, _client) = strip4();
    assert_eq!(f.manager.strip_offset(), 632.0);
    chord3(&mut f, &CENTER_VISIBLE_CHORD);
    // D and B span 405 + 16 + 405 = 826px, leaving 227px on each side.
    assert_eq!(f.manager.strip_offset(), 421.0);
    let (d, b) = (
        f.manager.geometry(id_d).unwrap(),
        f.manager.geometry(f.id_b).unwrap(),
    );
    assert_eq!((d.loc.x, b.loc.x + b.size.w), (227, 1280 - 227));
    // Super+C centers D alone.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, C_KEYCODE]);
    assert_eq!(f.manager.strip_offset(), 210.5);

    // One whole column is a group of one: C, widened, no longer fits.
    let mut f = strip3();
    f.manager.focus(&mut f.comp.state, Some(f.id_c));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, R_KEYCODE]);
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    assert_eq!(f.manager.strip_offset(), 632.0);
    chord3(&mut f, &CENTER_VISIBLE_CHORD);
    assert_eq!(f.manager.strip_offset(), 316.0);
    sync_three(&mut f);
    assert!(!f.client_b.keys.contains(&(C_KEYCODE, true)));
}

/// niri does nothing when the focused column is cut off, or when it is
/// always centered.
#[test]
fn super_ctrl_c_leaves_a_cut_off_or_always_centered_column_alone() {
    let mut f = strip3();
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, RIGHT_BRACE_KEYCODE]);
    assert_eq!(f.manager.strip_offset(), 160.0);
    chord3(&mut f, &CENTER_VISIBLE_CHORD);
    assert_eq!(f.manager.strip_offset(), 160.0);

    // D sits centered with B whole beside it: the pair would move to 421.
    let (mut f, _, _client) = strip4();
    center_always(&mut f);
    assert_eq!(f.manager.strip_offset(), 210.5);
    chord3(&mut f, &CENTER_VISIBLE_CHORD);
    assert_eq!(f.manager.strip_offset(), 210.5);
}

#[test]
fn gnome_mode_forwards_super_ctrl_height_and_width_chords() {
    let mut f = three_windows();
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let before = rects3(&f);
    clear_three(&mut f);
    for key in [R_KEYCODE, F_KEYCODE, C_KEYCODE] {
        chord3(&mut f, &[SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, key]);
    }
    chord3(
        &mut f,
        &[
            SUPER_LEFT_KEYCODE,
            CTRL_LEFT_KEYCODE,
            SHIFT_LEFT_KEYCODE,
            R_KEYCODE,
        ],
    );
    sync_three(&mut f);
    assert_eq!(rects3(&f), before);
    for key in [R_KEYCODE, F_KEYCODE, C_KEYCODE] {
        assert!(f.client_a.keys.contains(&(key, true)));
    }
}

#[test]
fn strip_columns_honour_client_min_and_max_sizes() {
    let mut f = three_windows();
    let id_a = f.id_a;
    set_size_limits(&mut f, id_a, (0, 500), (0, 0));
    f.manager.set_motion_allowed(false);
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, LEFT_BRACE_KEYCODE],
    );
    // A's 500px minimum beats an even split; B takes the rest.
    let [a, b, _] = rects3(&f);
    assert_eq!(a.size.h, 500);
    assert_eq!((b.loc.y, b.size.h), (48 + 500 + 16, 736 - 500 - 16));

    // A column never gets narrower than its client allows or wider than
    // it asks for; a conflicting minimum wins.
    let id_c = f.id_c;
    set_size_limits(&mut f, id_c, (0, 0), (400, 0));
    assert_eq!(f.manager.geometry(f.id_c).unwrap().size.w, 400);
    set_size_limits(&mut f, id_c, (700, 0), (400, 0));
    assert_eq!(f.manager.geometry(f.id_c).unwrap().size.w, 700);
    set_size_limits(&mut f, id_c, (0, 0), (0, 0));
    assert_eq!(f.manager.geometry(f.id_c).unwrap().size.w, 616);

    // A lone window with an exact height keeps it (niri's fixed-size rule).
    set_size_limits(&mut f, id_c, (0, 300), (0, 300));
    assert_eq!(f.manager.geometry(f.id_c).unwrap().size.h, 300);
}

#[test]
fn strip_window_height_resize_inside_column_commits_and_cancels() {
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, LEFT_BRACE_KEYCODE],
    );
    let even = rects3(&f);
    assert_eq!((even[0].size.h, even[1].size.h), (360, 360));

    // Dragging B's top edge up grows B and shrinks A, width untouched.
    let id_b = f.id_b;
    let pos = client_resize(&mut f, id_b, (100, 100), ResizeEdge::Top);
    assert!(f.manager.grab_active());
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x + 30.0, pos.y - 100.0).into(), 22);
    let [a, b, _] = rects3(&f);
    assert_eq!((a.size.h, b.size.h), (260, 460));
    assert_eq!(b.loc.y, 48 + 260 + 16);
    assert_eq!(b.size.w, even[1].size.w, "a vertical edge leaves the width");
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
        c.configure_sizes.last() == Some(&(616, 460))
    });
    // Escape restores every height of the column.
    press(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    assert!(!f.manager.grab_active());
    assert_eq!(rects3(&f), even);
    release(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 23);

    // The column's top edge is no window boundary: nothing to resize.
    let id_a = f.id_a;
    client_resize(&mut f, id_a, (100, 100), ResizeEdge::Top);
    assert!(!f.manager.grab_active());
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 24);

    // A's bottom edge commits on release and keeps B's automatic share.
    let pos = client_resize(&mut f, id_a, (100, 300), ResizeEdge::Bottom);
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x, pos.y + 80.0).into(), 25);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 26);
    assert!(!f.manager.grab_active());
    let [a, b, _] = rects3(&f);
    assert_eq!((a.size.h, b.size.h), (440, 280));
    // Pulling past what B's height minimum allows stops there.
    set_size_limits(&mut f, id_b, (0, 200), (0, 0));
    let pos = client_resize(&mut f, id_a, (100, 300), ResizeEdge::Bottom);
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x, pos.y + 300.0).into(), 27);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 28);
    let [a, b, _] = rects3(&f);
    assert_eq!((a.size.h, b.size.h), (720 - 200, 200));

    // Back alone, A is full height, and its bottom edge still drags.
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, RIGHT_BRACE_KEYCODE],
    );
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.h, 736);
    client_resize(&mut f, id_a, (100, 300), ResizeEdge::Bottom);
    assert!(f.manager.grab_active());
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 29);
}

fn height_of(f: &ThreeFixture, id: u64) -> i32 {
    f.manager.geometry(id).unwrap().size.h
}

/// Drag `id`'s bottom edge by `dy`, leaving the button held.
fn drag_bottom(f: &mut ThreeFixture, id: u64, dy: f64) {
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
    let pos = client_resize(f, id, (100, 40), ResizeEdge::Bottom);
    assert!(f.manager.grab_active());
    let time = f.press_time + 10;
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x, pos.y + dy).into(), time);
}

fn drop_edge(f: &mut ThreeFixture) {
    let time = f.press_time + 20;
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, time);
    assert!(!f.manager.grab_active());
}

const SHORTER_CHORD: [u32; 3] = [SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, MINUS_KEYCODE];
const TALLER_CHORD: [u32; 3] = [SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, EQUAL_KEYCODE];
const RESET_HEIGHT_CHORD: [u32; 3] = [SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, R_KEYCODE];

/// niri: a vertical resize shortens a window alone in its column.
#[test]
fn strip_lone_window_height_resizes_from_the_bottom_edge() {
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
    let mut f = strip3();
    let id_a = f.id_a;
    f.manager.focus(&mut f.comp.state, Some(id_a));
    let full = rects3(&f);
    assert_eq!((full[0].loc.y, full[0].size.h), (48, 736));

    drag_bottom(&mut f, id_a, -200.0);
    let [a, b, c] = rects3(&f);
    assert_eq!((a.loc, a.size.w), (full[0].loc, full[0].size.w));
    assert_eq!(a.size.h, 536);
    assert_eq!([b, c], [full[1], full[2]]);
    pump(&mut f.comp, &mut f.queue_a, &mut f.client_a, |c| {
        c.configure_sizes.last() == Some(&(616, 536))
    });
    press(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    assert!(!f.manager.grab_active());
    assert_eq!(rects3(&f), full);
    release(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    drop_edge(&mut f);

    // The release keeps it, and Escape gives a chosen height back too.
    drag_bottom(&mut f, id_a, -200.0);
    drop_edge(&mut f);
    assert_eq!(height_of(&f, id_a), 536);
    drag_bottom(&mut f, id_a, -100.0);
    assert_eq!(height_of(&f, id_a), 436);
    press(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    release(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    drop_edge(&mut f);
    assert_eq!(height_of(&f, id_a), 536);

    // The top edge is the column's.
    client_resize(&mut f, id_a, (100, 100), ResizeEdge::Top);
    assert!(!f.manager.grab_active());
    drop_edge(&mut f);

    // The client's minimum and the interactive one are the floors.
    set_size_limits(&mut f, id_a, (0, 300), (0, 0));
    drag_bottom(&mut f, id_a, -500.0);
    drop_edge(&mut f);
    assert_eq!(height_of(&f, id_a), 300);
    set_size_limits(&mut f, id_a, (0, 0), (0, 0));
    drag_bottom(&mut f, id_a, -500.0);
    drop_edge(&mut f);
    assert_eq!(height_of(&f, id_a), 80);

    // Full height is the ceiling. Grown there the window is automatic
    // again: a window joining the column gets an even share.
    drag_bottom(&mut f, id_a, 2000.0);
    drop_edge(&mut f);
    assert_eq!(rects3(&f), full);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    assert_eq!((height_of(&f, id_a), height_of(&f, f.id_b)), (360, 360));
}

/// The height step, preset and reset chords on a window alone in its
/// column.
#[test]
fn strip_lone_window_height_follows_the_height_chords() {
    let mut f = strip3();
    let id_a = f.id_a;
    f.manager.focus(&mut f.comp.state, Some(id_a));
    let full = rects3(&f);
    clear_three(&mut f);

    chord3(&mut f, &SHORTER_CHORD);
    assert_eq!(height_of(&f, id_a), 736 - 76);
    assert_eq!(rects3(&f)[1..], full[1..]);
    chord3(&mut f, &SHORTER_CHORD);
    chord3(&mut f, &TALLER_CHORD);
    assert_eq!(height_of(&f, id_a), 736 - 76);
    // Growing stops at full height, automatic again.
    for _ in 0..3 {
        chord3(&mut f, &TALLER_CHORD);
        assert_eq!(rects3(&f), full);
    }
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    assert_eq!((height_of(&f, id_a), height_of(&f, f.id_b)), (360, 360));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, O_KEYCODE]);
    assert_eq!(rects3(&f), full);

    let next = [
        SUPER_LEFT_KEYCODE,
        CTRL_LEFT_KEYCODE,
        SHIFT_LEFT_KEYCODE,
        R_KEYCODE,
    ];
    for height in [234, 360, 485, 234] {
        chord3(&mut f, &next);
        assert_eq!(height_of(&f, id_a), height);
    }
    chord3(&mut f, &RESET_HEIGHT_CHORD);
    assert_eq!(rects3(&f), full);
    chord3(
        &mut f,
        &[
            SUPER_LEFT_KEYCODE,
            CTRL_LEFT_KEYCODE,
            ALT_LEFT_KEYCODE,
            SHIFT_LEFT_KEYCODE,
            R_KEYCODE,
        ],
    );
    assert_eq!(height_of(&f, id_a), 485);
    chord3(&mut f, &RESET_HEIGHT_CHORD);
    assert_eq!(rects3(&f), full);
    sync_three(&mut f);
    for key in [R_KEYCODE, MINUS_KEYCODE, EQUAL_KEYCODE] {
        assert!(!f.client_a.keys.contains(&(key, true)));
    }
}

/// A lone window's height is its own while its column moves and other
/// columns change, and goes once it has shared a column.
#[test]
fn strip_lone_window_height_survives_moves_until_the_column_is_shared() {
    let mut f = strip3();
    let (id_a, id_b, id_c) = (f.id_a, f.id_b, f.id_c);
    f.manager.focus(&mut f.comp.state, Some(id_a));
    chord3(&mut f, &SHORTER_CHORD);
    assert_eq!(height_of(&f, id_a), 660);
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, DOT_KEYCODE],
    );
    assert_eq!(strip_column_order(&f), vec![id_b, id_a, id_c]);
    assert_eq!(height_of(&f, id_a), 660);
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, DOT_KEYCODE],
    );
    assert_eq!(strip_column_order(&f), vec![id_b, id_c, id_a]);
    // B and C join and part beside it.
    f.manager.focus(&mut f.comp.state, Some(id_b));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    assert_eq!((height_of(&f, id_b), height_of(&f, id_c)), (360, 360));
    assert_eq!(height_of(&f, id_a), 660);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, O_KEYCODE]);
    assert_eq!((height_of(&f, id_b), height_of(&f, id_c)), (736, 736));
    assert_eq!(height_of(&f, id_a), 660);

    // Consumed into C's column and expelled again, A is full height.
    f.manager.focus(&mut f.comp.state, Some(id_c));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    assert_eq!((height_of(&f, id_c), height_of(&f, id_a)), (360, 360));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, O_KEYCODE]);
    assert_eq!((height_of(&f, id_c), height_of(&f, id_a)), (736, 736));

    // So is a short window that took another in, once that one leaves.
    chord3(&mut f, &SHORTER_CHORD);
    assert_eq!(height_of(&f, id_c), 660);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, O_KEYCODE]);
    assert_eq!((height_of(&f, id_c), height_of(&f, id_a)), (736, 736));
}

/// A window of alpha's client in A's column, below A: (its id, its
/// surface, xdg surface and toplevel), without a parent.
fn share_with_a(f: &mut ThreeFixture, title: &str) -> (u64, WlSurface, XdgSurface, XdgToplevel) {
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let window = map_strip_dialog(f, title);
    set_parent_a(f, &window.3, false);
    assert_eq!(f.manager.window_layout(window.0), Some(WindowLayout::Strip));
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    chord3(f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    window
}

/// Make `top` a dialog of A, or a window of its own.
fn set_parent_a(f: &mut ThreeFixture, top: &XdgToplevel, dialog: bool) {
    top.set_parent(f.client_a.toplevel.as_ref().filter(|_| dialog));
    sync_three(f);
    f.manager.reconcile(&mut f.comp.state);
}

fn close_window(f: &mut ThreeFixture, window: (u64, WlSurface, XdgSurface, XdgToplevel)) {
    window.3.destroy();
    window.2.destroy();
    window.1.destroy();
    sync_three(f);
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.window_layout(window.0), None);
}

/// A window whose column partner becomes its floating dialog is alone, so
/// full height; the height it is then given is its own, whatever the
/// dialog does.
#[test]
fn strip_window_left_alone_by_a_new_dialog_is_full_height() {
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
    let mut f = strip3();
    let id_a = f.id_a;
    let other = share_with_a(&mut f, "partner");
    chord3(&mut f, &SHORTER_CHORD);
    assert_eq!((height_of(&f, id_a), height_of(&f, other.0)), (284, 436));
    set_parent_a(&mut f, &other.3, true);
    assert_eq!(
        f.manager.window_layout(other.0),
        Some(WindowLayout::Floating)
    );
    assert_eq!(height_of(&f, id_a), 736);

    // Back in the column, and out of it during a resize: the resize ends
    // without bringing the shared height back.
    set_parent_a(&mut f, &other.3, false);
    chord3(&mut f, &SHORTER_CHORD);
    assert!(height_of(&f, id_a) < 360);
    client_resize(&mut f, id_a, (100, 40), ResizeEdge::Bottom);
    assert!(f.manager.grab_active());
    set_parent_a(&mut f, &other.3, true);
    drop_edge(&mut f);
    assert_eq!(height_of(&f, id_a), 736);

    // The dialog closing changes no column.
    chord3(&mut f, &SHORTER_CHORD);
    assert_eq!(height_of(&f, id_a), 660);
    close_window(&mut f, other);
    assert_eq!(height_of(&f, id_a), 660);
}

/// A dialog that was a window of the column does not count as one when
/// the last other window closes or moves to another workspace.
#[test]
fn strip_window_left_alone_with_its_dialog_is_full_height() {
    for close in [true, false] {
        let mut f = strip3();
        let id_a = f.id_a;
        let dialog = share_with_a(&mut f, "dialog");
        let other = share_with_a(&mut f, "partner");
        chord3(&mut f, &SHORTER_CHORD);
        set_parent_a(&mut f, &dialog.3, true);
        // Two windows left: A keeps its height among them.
        let shared = height_of(&f, id_a);
        assert_eq!(shared + height_of(&f, other.0) + 16, 736);
        assert!(shared < 360);
        if close {
            close_window(&mut f, other);
        } else {
            f.manager.focus(&mut f.comp.state, Some(other.0));
            assert!(f.manager.move_to_workspace(&mut f.comp.state, other.0, 1));
            f.manager.reconcile(&mut f.comp.state);
        }
        assert_eq!(height_of(&f, id_a), 736, "close: {close}");
    }
}

/// A window joining a shortened lone one shares the column evenly with
/// it, however it joins, and is never told a sliver of a size.
#[test]
fn strip_window_joining_a_shortened_one_shares_evenly() {
    let mut f = strip3();
    let (id_a, id_b) = (f.id_a, f.id_b);
    f.manager.focus(&mut f.comp.state, Some(id_a));
    drag_bottom(&mut f, id_a, -20.0);
    drop_edge(&mut f);
    assert_eq!(height_of(&f, id_a), 716);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    assert_eq!((height_of(&f, id_a), height_of(&f, id_b)), (360, 360));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, O_KEYCODE]);

    // B joining from its side with Super+Shift+[.
    drag_bottom(&mut f, id_a, -20.0);
    drop_edge(&mut f);
    f.manager.focus(&mut f.comp.state, Some(id_b));
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, LEFT_BRACE_KEYCODE],
    );
    assert_eq!((height_of(&f, id_a), height_of(&f, id_b)), (360, 360));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, O_KEYCODE]);

    // A window opening below.
    f.manager.focus(&mut f.comp.state, Some(id_a));
    drag_bottom(&mut f, id_a, -20.0);
    drop_edge(&mut f);
    f.manager
        .set_open_window_position(OpenWindowPosition::Below);
    let (conn, mut queue, mut client) = connect(&mut f.comp);
    map_toplevel(&mut f.comp, &conn, &mut queue, &mut client, "delta");
    f.manager.reconcile(&mut f.comp.state);
    sync_client(&mut f.comp, &conn, &mut queue, &mut client);
    let id_d = f.manager.model().focused().unwrap();
    assert_eq!((height_of(&f, id_a), height_of(&f, id_d)), (360, 360));
    assert!(client
        .configure_sizes
        .iter()
        .all(|(_, h)| *h == 0 || *h >= 360));
    // The first height it is given there holds.
    chord3(&mut f, &SHORTER_CHORD);
    assert_eq!((height_of(&f, id_a), height_of(&f, id_d)), (436, 284));
}

/// Leaving scroll mode and coming back keeps a lone window's height, and
/// drops that of a window whose column partner closed meanwhile.
#[test]
fn strip_heights_across_a_mode_round_trip() {
    let mut f = strip3();
    let id_a = f.id_a;
    let other = share_with_a(&mut f, "partner");
    chord3(&mut f, &SHORTER_CHORD);
    assert!(f.manager.set_scroll(&mut f.comp.state, false));
    close_window(&mut f, other);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert_eq!(height_of(&f, id_a), 736);

    // A's dialog, once in its column, is no partner in GNOME mode either.
    let dialog = share_with_a(&mut f, "dialog");
    set_parent_a(&mut f, &dialog.3, true);
    f.manager.focus(&mut f.comp.state, Some(id_a));
    chord3(&mut f, &SHORTER_CHORD);
    assert_eq!(height_of(&f, id_a), 660);
    assert!(f.manager.set_scroll(&mut f.comp.state, false));
    close_window(&mut f, dialog);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert_eq!(height_of(&f, id_a), 660);
}

/// Tabs share the full column height whatever height their first window
/// has; a tabbed column of one window shows that window's own.
#[test]
fn strip_tabbed_column_is_full_height_unless_its_window_is_alone() {
    let mut f = strip3();
    let (id_a, id_b) = (f.id_a, f.id_b);
    f.manager.focus(&mut f.comp.state, Some(id_a));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    chord3(&mut f, &SHORTER_CHORD);
    assert_eq!((height_of(&f, id_a), height_of(&f, id_b)), (284, 436));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, W_KEYCODE]);
    assert_eq!((height_of(&f, id_a), height_of(&f, id_b)), (736, 736));

    // Alone in the tabbed column.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, O_KEYCODE]);
    assert_eq!((height_of(&f, id_a), height_of(&f, id_b)), (736, 736));
    chord3(&mut f, &SHORTER_CHORD);
    assert_eq!((height_of(&f, id_a), height_of(&f, id_b)), (660, 736));
}

/// A press at `time` whose client asks to resize from `edge`, and its
/// release 20ms later. Whether the press started a resize.
fn click_edge(
    f: &mut ThreeFixture,
    id: u64,
    edge: wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge,
    time: u32,
) -> bool {
    client_resize_at(f, id, (100, 100), edge, time);
    let started = f.manager.grab_active();
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, time + 20);
    assert!(!f.manager.grab_active(), "the release ends any resize");
    started
}

type Rects3 = [smithay::utils::Rectangle<i32, Logical>; 3];

/// A and B sharing a column after a drag took A's bottom edge down by
/// 80px: the even split before it, then the uneven one.
fn uneven_column() -> (ThreeFixture, Rects3, Rects3) {
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
    let mut f = strip3();
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    let even = rects3(&f);
    assert_eq!((even[0].size.h, even[1].size.h), (360, 360));
    let id_a = f.id_a;
    let pos = client_resize(&mut f, id_a, (100, 300), ResizeEdge::Bottom);
    let time = f.press_time;
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x, pos.y + 80.0).into(), time + 10);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, time + 20);
    let uneven = rects3(&f);
    assert_eq!((uneven[0].size.h, uneven[1].size.h), (440, 280));
    (f, even, uneven)
}

/// niri: a double click on a left or right resize edge toggles the
/// column's full width.
#[test]
fn strip_double_click_on_a_side_edge_toggles_full_width() {
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
    let mut f = strip3();
    let (id_a, id_b) = (f.id_a, f.id_b);
    for (id, edge) in [(id_a, ResizeEdge::Right), (id_b, ResizeEdge::Left)] {
        // The clock wraps between the presses of the second window.
        let start: u32 = if id == id_a { 10_000 } else { u32::MAX - 100 };
        assert_eq!(width_of(&f, id), 616);
        assert!(click_edge(&mut f, id, edge, start));
        assert_eq!(width_of(&f, id), 616);
        let second = start.wrapping_add(400);
        assert!(!click_edge(&mut f, id, edge, second), "no resize starts");
        assert_eq!(width_of(&f, id), 1248);

        // The third quick press is a first one again: it drags.
        let pos = client_resize_at(&mut f, id, (100, 100), edge, second.wrapping_add(100));
        assert!(f.manager.grab_active());
        assert_eq!(width_of(&f, id), 1248);
        f.manager
            .pointer_motion(&mut f.comp.state, pos, second.wrapping_add(110));
        f.manager
            .pointer_button(&mut f.comp.state, BTN_LEFT, false, second.wrapping_add(120));
        // And a second double click gives the width back.
        assert!(!click_edge(&mut f, id, edge, second.wrapping_add(200)));
        assert_eq!(width_of(&f, id), 616);
    }
    // Both clients saw every press released.
    sync_three(&mut f);
    for client in [&f.client_a, &f.client_b] {
        let pressed = client.pointer_buttons.iter().filter(|b| b.1).count();
        assert_eq!((pressed, client.pointer_buttons.len()), (4, 8));
    }
}

/// niri: a double click on a top or bottom resize edge resets the height,
/// as Super+Ctrl+R; on a corner it toggles the full width too.
#[test]
fn strip_double_click_on_a_horizontal_edge_or_corner_resets_the_height() {
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
    // A's top edge is the column's, which cannot be dragged.
    for (edge, drags) in [(ResizeEdge::Bottom, true), (ResizeEdge::Top, false)] {
        let (mut f, even, uneven) = uneven_column();
        let id_a = f.id_a;
        assert_eq!(click_edge(&mut f, id_a, edge, 10_000), drags);
        assert_eq!(rects3(&f), uneven);
        assert!(!click_edge(&mut f, id_a, edge, 10_200));
        assert_eq!(rects3(&f), even);
    }

    let (mut f, even, _) = uneven_column();
    let id_a = f.id_a;
    assert!(click_edge(&mut f, id_a, ResizeEdge::BottomRight, 10_000));
    assert!(!click_edge(&mut f, id_a, ResizeEdge::BottomRight, 10_200));
    let [a, b, _] = rects3(&f);
    assert_eq!((a.size.w, b.size.w), (1248, 1248));
    assert_eq!((a.size.h, b.size.h), (360, 360));

    // Only the edge both presses share counts.
    assert!(click_edge(&mut f, id_a, ResizeEdge::BottomRight, 20_000));
    assert!(!click_edge(&mut f, id_a, ResizeEdge::Right, 20_200));
    assert_eq!(rects3(&f), even);

    // A lone window's bottom edge drags too, and either edge gives it the
    // full height back.
    let id_c = f.id_c;
    let c = f.manager.geometry(id_c).unwrap().size;
    assert!(click_edge(&mut f, id_c, ResizeEdge::Bottom, 30_000));
    assert!(!click_edge(&mut f, id_c, ResizeEdge::Bottom, 30_200));
    assert_eq!(f.manager.geometry(id_c).unwrap().size, c);
    for (edge, drags, time) in [
        (ResizeEdge::Bottom, true, 50_000),
        (ResizeEdge::Top, false, 60_000),
    ] {
        f.press_time = time - 5_000;
        drag_bottom(&mut f, id_c, -200.0);
        drop_edge(&mut f);
        assert_eq!(height_of(&f, id_c), 536);
        assert_eq!(click_edge(&mut f, id_c, edge, time), drags);
        assert_eq!(height_of(&f, id_c), 536);
        assert!(!click_edge(&mut f, id_c, edge, time + 200));
        assert_eq!(f.manager.geometry(id_c).unwrap().size, c);
    }
}

#[test]
fn strip_presses_that_are_no_double_click_resize_normally() {
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
    let (mut f, _, uneven) = uneven_column();
    let (id_a, id_b) = (f.id_a, f.id_b);
    let sizes = |f: &ThreeFixture| rects3(f).map(|r| r.size);
    let before = uneven.map(|r| r.size);
    // Too late.
    assert!(click_edge(&mut f, id_a, ResizeEdge::BottomRight, 10_000));
    assert!(click_edge(&mut f, id_a, ResizeEdge::BottomRight, 10_401));
    assert_eq!(sizes(&f), before);
    // Another window.
    assert!(click_edge(&mut f, id_a, ResizeEdge::Right, 20_000));
    assert!(click_edge(&mut f, id_b, ResizeEdge::Right, 20_100));
    assert_eq!(sizes(&f), before);
    // No edge in common.
    assert!(click_edge(&mut f, id_a, ResizeEdge::Right, 30_000));
    assert!(click_edge(&mut f, id_a, ResizeEdge::Bottom, 30_100));
    assert_eq!(sizes(&f), before);

    // One press asking twice is one click, and a double click's second
    // request starts nothing either.
    client_resize_at(&mut f, id_a, (100, 100), ResizeEdge::Top, 40_000);
    request_resize(&mut f, id_a, ResizeEdge::Top);
    assert_eq!(sizes(&f), before);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 40_020);
    client_resize_at(&mut f, id_a, (100, 100), ResizeEdge::TopRight, 40_100);
    assert_eq!(f.manager.geometry(id_a).unwrap().size.h, 360);
    request_resize(&mut f, id_a, ResizeEdge::Right);
    assert!(!f.manager.grab_active());
    assert_eq!(width_of(&f, id_a), 616);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 40_120);

    // The window menu's Resize (from the bottom right) is no click, even
    // with a button held.
    assert!(click_edge(&mut f, id_a, ResizeEdge::Right, 50_000));
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 50_100);
    assert!(f.manager.window_action(
        &mut f.comp.state,
        id_a,
        tuna_shell_control::WindowAction::Resize
    ));
    assert!(f.manager.grab_active());
    assert_eq!(width_of(&f, id_a), 616);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 50_120);
    assert!(!f.manager.grab_active());
}

#[test]
fn gnome_mode_double_click_on_a_resize_edge_is_two_resizes() {
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
    let mut f = three_windows();
    let before = rects3(&f);
    // C is on top. Its client asks from the same corner twice.
    let g = before[2];
    let pos: Point<f64, Logical> = (f64::from(g.loc.x + 100), f64::from(g.loc.y + 100)).into();
    let id_c = f.id_c;
    for time in [10_000, 10_100] {
        f.manager.pointer_motion(&mut f.comp.state, pos, time);
        f.manager
            .pointer_button(&mut f.comp.state, BTN_LEFT, true, time);
        sync_three(&mut f);
        request_resize(&mut f, id_c, ResizeEdge::BottomRight);
        assert!(f.manager.grab_active());
        f.manager
            .pointer_button(&mut f.comp.state, BTN_LEFT, false, time + 20);
        assert!(!f.manager.grab_active());
    }
    assert_eq!(rects3(&f), before);
}

/// The same double click with GNOME's modifier resize, whose presses and
/// releases never reach the client.
#[test]
fn strip_modifier_double_click_acts_on_the_pressed_edge() {
    const BTN_MIDDLE: u32 = BTN_LEFT + 2;
    let (mut f, even, _) = uneven_column();
    sync_three(&mut f);
    f.client_a.pointer_buttons.clear();
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    // Whether a Super+middle click in the right or bottom third of A
    // started a resize.
    let click = |f: &mut ThreeFixture, right: bool, time: u32| {
        assert!(!f.manager.step_strip_view(0.0));
        let g = strip_drawn_geometry(&f.manager, f.id_a).unwrap();
        let at = if right {
            (g.loc.x + g.size.w - 40, g.loc.y + g.size.h / 2)
        } else {
            (g.loc.x + g.size.w / 2, g.loc.y + g.size.h - 30)
        };
        let pos: Point<f64, Logical> = (f64::from(at.0), f64::from(at.1)).into();
        f.manager.pointer_motion(&mut f.comp.state, pos, time);
        f.manager
            .pointer_button(&mut f.comp.state, BTN_MIDDLE, true, time);
        let started = f.manager.grab_active();
        f.manager
            .pointer_button(&mut f.comp.state, BTN_MIDDLE, false, time + 20);
        assert!(!f.manager.grab_active());
        started
    };
    assert!(click(&mut f, true, 10_000));
    assert!(!click(&mut f, true, 10_100));
    assert_eq!(width_of(&f, f.id_a), 1248);
    assert!(click(&mut f, true, 10_200), "a third press resizes");
    assert!(!click(&mut f, true, 10_300));
    assert_eq!(width_of(&f, f.id_a), 616);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.h, 440);

    assert!(click(&mut f, false, 20_000));
    assert!(!click(&mut f, false, 20_100));
    assert_eq!(rects3(&f), even);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    sync_three(&mut f);
    assert!(f.client_a.pointer_buttons.is_empty(), "nothing leaked");
}

/// G-SCROLL-SIZES' sequence (#2307) with the strip animating: a height
/// step, then a Super+middle double click at the bottom edge it leads to.
/// Until the windows are drawn there, the window below still takes the
/// first press, so the strip must count as moving from the step on.
#[test]
fn strip_counts_as_moving_until_a_stepped_height_is_drawn() {
    const BTN_MIDDLE: u32 = BTN_LEFT + 2;
    let mut f = strip3();
    f.manager.set_motion_allowed(true);
    let settle = |f: &mut ThreeFixture| {
        for _ in 0..600 {
            if !f.manager.step_strip_view(1.0 / 60.0) {
                break;
            }
        }
        assert!(!f.manager.strip_animating());
    };
    let double_click = |f: &mut ThreeFixture, at: (i32, i32), time: u32| {
        let pos: Point<f64, Logical> = (f64::from(at.0), f64::from(at.1)).into();
        press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
        f.manager.pointer_motion(&mut f.comp.state, pos, time);
        for time in [time, time + 24] {
            f.manager
                .pointer_button(&mut f.comp.state, BTN_MIDDLE, true, time);
            f.manager
                .pointer_button(&mut f.comp.state, BTN_MIDDLE, false, time + 12);
        }
        release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    };
    let id_a = f.id_a;
    f.manager.focus(&mut f.comp.state, Some(id_a));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    settle(&mut f);
    let even = rects3(&f);
    for (time, full) in [(10_000, true), (11_200, false)] {
        let g = f.manager.geometry(id_a).unwrap();
        let right = (g.loc.x + g.size.w - 40, g.loc.y + g.size.h / 2);
        double_click(&mut f, right, time);
        assert_eq!(width_of(&f, id_a) == 1248, full);
        settle(&mut f);
    }
    assert_eq!(rects3(&f), even);

    // The new height is the target at once, before any frame draws it.
    chord3(&mut f, &TALLER_CHORD);
    let g = f.manager.geometry(id_a).unwrap();
    assert_eq!(g.size.h, even[0].size.h + 76);
    assert_eq!(strip_drawn_geometry(&f.manager, id_a), Some(even[0]));
    let bottom = (g.loc.x + g.size.w / 2, g.loc.y + g.size.h - 30);
    let at: Point<f64, Logical> = (f64::from(bottom.0), f64::from(bottom.1)).into();
    assert_eq!(f.manager.window_at(at), Some(f.id_b));
    assert!(f.manager.strip_animating(), "the step is still to be drawn");
    assert!(f.manager.step_strip_view(1.0 / 60.0));
    assert!(f.manager.strip_animating());

    settle(&mut f);
    assert_eq!(f.manager.window_at(at), Some(id_a));
    double_click(&mut f, bottom, 20_000);
    assert_eq!(rects3(&f), even);
}

#[test]
fn strip_modifier_resize_button_resizes_from_window_thirds() {
    const BTN_RIGHT: u32 = BTN_LEFT + 1;
    const BTN_MIDDLE: u32 = BTN_LEFT + 2;
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    assert!(!f.manager.step_strip_view(0.0));
    let a = strip_drawn_geometry(&f.manager, f.id_a).unwrap();
    clear_three(&mut f);
    sync_three(&mut f);
    f.client_a.pointer_buttons.clear();
    let _ = f.manager.take_menu_requests();

    // GNOME 51's defaults: Super with the middle button resizes. Right
    // third: the column's right edge follows the pointer.
    let right: Point<f64, Logical> = (
        f64::from(a.loc.x + a.size.w - 40),
        f64::from(a.loc.y + a.size.h / 2),
    )
        .into();
    f.manager.pointer_motion(&mut f.comp.state, right, 30);
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_MIDDLE, true, 31);
    assert!(f.manager.grab_active());
    f.manager
        .pointer_motion(&mut f.comp.state, (right.x + 50.0, right.y).into(), 32);
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.w, a.size.w + 50);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_MIDDLE, false, 33);
    assert!(!f.manager.grab_active());
    assert_eq!(f.manager.geometry(f.id_a).unwrap().size.w, a.size.w + 50);

    // Middle third: an ordinary click for the client, no grab; Super with
    // the right button is GNOME's window menu.
    let a = strip_drawn_geometry(&f.manager, f.id_a).unwrap();
    let middle: Point<f64, Logical> = (
        f64::from(a.loc.x + a.size.w / 2),
        f64::from(a.loc.y + a.size.h / 2),
    )
        .into();
    f.manager.pointer_motion(&mut f.comp.state, middle, 34);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_MIDDLE, true, 35);
    assert!(!f.manager.grab_active());
    f.manager
        .pointer_button(&mut f.comp.state, BTN_MIDDLE, false, 36);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_RIGHT, true, 37);
    assert!(!f.manager.grab_active());
    f.manager
        .pointer_button(&mut f.comp.state, BTN_RIGHT, false, 38);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    sync_three(&mut f);
    assert_eq!(
        f.client_a.pointer_buttons,
        vec![(BTN_MIDDLE, true), (BTN_MIDDLE, false)],
        "the resize and menu presses are swallowed, the middle click delivered"
    );
    assert_eq!(
        f.manager.take_menu_requests(),
        vec![(f.id_a, middle.x as i32, middle.y as i32)]
    );

    // An Alt modifier with resize-with-right-button: Alt with the right
    // button on the bottom third of A sharing a column moves its bottom.
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, LEFT_BRACE_KEYCODE],
    );
    assert!(!f.manager.step_strip_view(0.0));
    f.manager.set_focus_policy(FocusPolicy {
        modifier: tuna_shell_control::MOD_ALT,
        resize_with_right_button: true,
        ..FocusPolicy::default()
    });
    let a = strip_drawn_geometry(&f.manager, f.id_a).unwrap();
    assert_eq!(a.size.h, 360);
    let bottom: Point<f64, Logical> = (
        f64::from(a.loc.x + a.size.w / 2),
        f64::from(a.loc.y + a.size.h - 30),
    )
        .into();
    f.manager.pointer_motion(&mut f.comp.state, bottom, 39);
    press(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_RIGHT, true, 40);
    assert!(f.manager.grab_active());
    f.manager
        .pointer_motion(&mut f.comp.state, (bottom.x, bottom.y + 60.0).into(), 41);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_RIGHT, false, 42);
    release(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    let [a, b, _] = rects3(&f);
    assert_eq!((a.size.h, b.size.h), (420, 300));
}

#[test]
fn strip_drop_joins_a_column_near_a_window_edge_and_a_gap_near_a_column_edge() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    assert!(!f.manager.step_strip_view(0.0));
    let b = strip_drawn_geometry(&f.manager, f.id_b).unwrap();
    let id_a = f.id_a;
    start_strip_drag(&mut f, id_a);
    // A third into B, 10px below its top: B's top edge (18px away, aiming
    // at the gap's middle) is nearer than either column edge.
    f.manager.pointer_motion(
        &mut f.comp.state,
        (f64::from(b.loc.x + b.size.w / 3), f64::from(b.loc.y + 10)).into(),
        12,
    );
    let (owner, bar) = f.manager.tile_preview(&f.comp.state).unwrap();
    assert_eq!(owner, f.id_a);
    assert_eq!(
        (bar.loc.x, bar.loc.y, bar.size.w, bar.size.h),
        (b.loc.x, b.loc.y, b.size.w, 150),
        "niri's hint across the top of B's column"
    );
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 13);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    let [a, b, c] = rects3(&f);
    assert_eq!((a.loc.x, a.size.w), (b.loc.x, b.size.w));
    assert_eq!((a.loc.y, a.size.h), (48, 360));
    assert_eq!(b.loc.y, 48 + 360 + 16);
    assert_eq!(c.loc.x, a.loc.x + 616 + 16);

    // Narrow the shared column, then drag A out past C's middle at
    // mid-height: the gap after C is nearest, a new column lands there
    // and takes the width of the column A left.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, ALT_LEFT_KEYCODE, R_KEYCODE]);
    assert!(!f.manager.step_strip_view(0.0));
    let [a, _, _] = rects3(&f);
    assert_eq!(a.size.w, 405);
    let c = strip_drawn_geometry(&f.manager, f.id_c).unwrap();
    start_strip_drag(&mut f, id_a);
    f.manager.pointer_motion(
        &mut f.comp.state,
        (f64::from(c.loc.x + c.size.w * 3 / 4), 400.0).into(),
        14,
    );
    let (_, bar) = f.manager.tile_preview(&f.comp.state).unwrap();
    assert_eq!(
        (bar.loc.x, bar.size.w),
        ((c.loc.x + c.size.w + 16).min(1280 - 150), 300),
        "niri's hint after C, half of it kept on screen"
    );
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 15);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    let [a, b, c] = rects3(&f);
    assert_eq!((b.loc.y, b.size.h), (48, 736), "B is alone again");
    assert_eq!(c.loc.x, b.loc.x + 405 + 16);
    assert_eq!((a.loc.x, a.size.w), (c.loc.x + 616 + 16, 405));
    assert_eq!((a.loc.y, a.size.h), (48, 736));
}

/// Three half-width columns, the view at the strip's start: A and B are
/// whole on screen and C is just past the right edge.
fn edge_preview_strip() -> ThreeFixture {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    f.manager.step_strip_view(0.0);
    let [a, b, c] = rects3(&f);
    assert_eq!((a.loc.x, b.loc.x, c.loc.x), (16, 648, 1280));
    f
}

/// Move the pointer to `at` and return the edge preview then shown.
fn edge_preview_at(f: &mut ThreeFixture, at: (f64, f64)) -> Option<(u64, (i32, i32, i32, i32))> {
    f.manager.pointer_motion(&mut f.comp.state, at.into(), 7000);
    let preview = f.manager.edge_preview(&f.comp.state)?;
    let r = preview.rect;
    Some((preview.id, (r.loc.x, r.loc.y, r.size.w, r.size.h)))
}

fn left_click(f: &mut ThreeFixture) {
    for (pressed, time) in [(true, 7001), (false, 7002)] {
        f.manager.on_input(
            &mut f.comp.state,
            ManagerInput::Button {
                button: BTN_LEFT,
                pressed,
                time,
            },
        );
    }
}

/// PaperWM's edge preview (`stackoverlay.js`): the window at 0.15 of its
/// size, flush with the edge and level with the pointer, inside the work
/// area.
#[test]
fn strip_edge_preview_shows_the_off_screen_column_at_the_edge() {
    let mut f = edge_preview_strip();
    let (a, c) = (f.id_a, f.id_c);
    // C is 616x736: 92.4x110.4 at PaperWM's scale.
    assert_eq!(
        edge_preview_at(&mut f, (1279.0, 400.0)),
        Some((c, (1188, 345, 92, 110)))
    );
    // Kept inside the work area at its top and bottom.
    assert_eq!(
        edge_preview_at(&mut f, (1279.0, 40.0)),
        Some((c, (1188, 32, 92, 110)))
    );
    assert_eq!(
        edge_preview_at(&mut f, (1279.0, 798.0)),
        Some((c, (1188, 690, 92, 110)))
    );
    // It stays while the pointer is on it, and goes when the pointer leaves.
    assert!(edge_preview_at(&mut f, (1200.0, 720.0)).is_some());
    assert_eq!(edge_preview_at(&mut f, (1100.0, 720.0)), None);
    assert_eq!(edge_preview_at(&mut f, (1200.0, 720.0)), None);
    // The strip starts at the left edge: nothing is before A.
    assert_eq!(edge_preview_at(&mut f, (0.0, 400.0)), None);

    // At the strip's end A is the one off screen.
    f.manager.focus(&mut f.comp.state, Some(c));
    f.manager.step_strip_view(0.0);
    assert_eq!(rects3(&f)[0].loc.x, -616);
    assert_eq!(
        edge_preview_at(&mut f, (0.0, 400.0)),
        Some((a, (0, 345, 92, 110)))
    );
    assert_eq!(edge_preview_at(&mut f, (1279.0, 400.0)), None);
}

#[test]
fn strip_edge_preview_is_only_for_fully_off_screen_columns_in_the_strip() {
    let mut f = edge_preview_strip();
    // C partly in view is its own preview.
    assert!(f.manager.scroll_strip_view(&mut f.comp.state, 100.0));
    assert_eq!(rects3(&f)[2].loc.x, 1180);
    assert_eq!(edge_preview_at(&mut f, (1279.0, 400.0)), None);
    // A is still partly in view too.
    assert_eq!(edge_preview_at(&mut f, (0.0, 400.0)), None);
    assert!(f.manager.scroll_strip_view(&mut f.comp.state, -100.0));
    assert!(edge_preview_at(&mut f, (1279.0, 400.0)).is_some());
    // The overview, a strip move and a fullscreen window show none.
    f.manager.set_overview_open(true);
    assert_eq!(f.manager.edge_preview(&f.comp.state), None);
    f.manager.set_overview_open(false);
    assert!(edge_preview_at(&mut f, (1279.0, 400.0)).is_some());
    let id_a = f.id_a;
    start_strip_drag(&mut f, id_a);
    assert_eq!(edge_preview_at(&mut f, (1279.0, 400.0)), None);
    assert!(f.manager.cancel_strip_pointer(&mut f.comp.state));
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    let chord = [SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, F_KEYCODE];
    chord3(&mut f, &chord);
    assert_eq!(edge_preview_at(&mut f, (1279.0, 400.0)), None);
    chord3(&mut f, &chord);
    // Outside scroll mode there is no strip.
    assert!(f.manager.set_scroll(&mut f.comp.state, false));
    assert_eq!(edge_preview_at(&mut f, (1279.0, 400.0)), None);
}

/// A press on the preview, at the edge or elsewhere on it, focuses its
/// column, scrolls it into view and reaches no client.
#[test]
fn strip_edge_preview_click_focuses_and_scrolls_to_its_column() {
    let mut f = edge_preview_strip();
    let (a, c) = (f.id_a, f.id_c);
    assert!(edge_preview_at(&mut f, (1279.0, 400.0)).is_some());
    // Over B, but on the preview.
    assert!(edge_preview_at(&mut f, (1220.0, 400.0)).is_some());
    left_click(&mut f);
    f.manager.step_strip_view(0.0);
    assert_eq!(f.manager.model().focused(), Some(c));
    assert_eq!(rects3(&f)[2].loc.x, 648, "C is whole in view");
    assert_eq!(f.manager.edge_preview(&f.comp.state), None);

    assert!(edge_preview_at(&mut f, (0.0, 400.0)).is_some());
    left_click(&mut f);
    f.manager.step_strip_view(0.0);
    assert_eq!(f.manager.model().focused(), Some(a));
    assert_eq!(rects3(&f)[0].loc.x, 16, "A is whole in view");

    // The focused column scrolled away comes back the same way.
    assert!(f.manager.scroll_strip_view(&mut f.comp.state, 632.0));
    assert_eq!(f.manager.model().focused(), Some(a));
    assert!(edge_preview_at(&mut f, (0.0, 400.0)).is_some());
    left_click(&mut f);
    f.manager.step_strip_view(0.0);
    assert_eq!(rects3(&f)[0].loc.x, 16, "A is back in view");

    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    sync_client(&mut f.comp, &f.conn_c, &mut f.queue_c, &mut f.client_c);
    assert!(f.client_a.pointer_buttons.is_empty());
    assert!(f.client_b.pointer_buttons.is_empty());
    assert!(f.client_c.pointer_buttons.is_empty());
}

/// `edge-preview-scale` sizes the preview, still flush with the edge.
#[test]
fn strip_edge_preview_scale_changes_its_size_live() {
    let mut f = edge_preview_strip();
    let c = f.id_c;
    assert!(edge_preview_at(&mut f, (1279.0, 400.0)).is_some());
    let half = EdgePreviewSettings {
        scale: 0.5,
        ..Default::default()
    };
    assert!(f.manager.set_edge_previews(half), "what is shown changes");
    assert!(!f.manager.set_edge_previews(half), "nothing changes");
    // C is 616x736.
    assert_eq!(
        edge_preview_at(&mut f, (1279.0, 400.0)),
        Some((c, (972, 216, 308, 368)))
    );
    let preview = f.manager.edge_preview(&f.comp.state).unwrap();
    assert_eq!(preview.scale, 0.5);
    // A value out of range acts as the default.
    f.manager.set_edge_previews(EdgePreviewSettings {
        scale: f64::NAN,
        ..Default::default()
    });
    assert_eq!(
        edge_preview_at(&mut f, (1279.0, 400.0)),
        Some((c, (1188, 345, 92, 110)))
    );
}

#[test]
fn strip_edge_preview_off_shows_and_activates_nothing() {
    let mut f = edge_preview_strip();
    let a = f.id_a;
    assert!(edge_preview_at(&mut f, (1279.0, 400.0)).is_some());
    assert!(f.manager.set_edge_previews(EdgePreviewSettings {
        enabled: false,
        timeout_enabled: true,
        ..Default::default()
    }));
    assert_eq!(f.manager.edge_preview(&f.comp.state), None);
    assert_eq!(edge_preview_at(&mut f, (1279.0, 410.0)), None);
    assert_eq!(f.manager.focus_deadline(), None, "no dwell either");
    // The gap beside B: a click there means nothing.
    left_click(&mut f);
    f.manager.step_strip_view(0.0);
    assert_eq!(f.manager.model().focused(), Some(a));
    assert_eq!(rects3(&f)[0].loc.x, 16, "the view stays");
}

/// `edge-preview-click-enable` off: the preview shows but takes no input,
/// so the window beneath has the pointer and its click.
#[test]
fn strip_edge_preview_click_off_leaves_the_click_to_the_window_beneath() {
    let mut f = edge_preview_strip();
    let b = f.id_b;
    f.manager.set_edge_previews(EdgePreviewSettings {
        click: false,
        ..Default::default()
    });
    assert!(edge_preview_at(&mut f, (1279.0, 400.0)).is_some());
    // Over B, and on the preview.
    assert!(edge_preview_at(&mut f, (1220.0, 400.0)).is_some());
    left_click(&mut f);
    f.manager.step_strip_view(0.0);
    assert_eq!(f.manager.model().focused(), Some(b));
    assert_eq!(rects3(&f)[1].loc.x, 648, "the view stays");
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(f.client_b.pointer_buttons.len(), 2, "press and release");
}

const EDGE_DWELL: std::time::Duration = std::time::Duration::from_millis(300);

/// [`edge_preview_strip`] with the dwell on.
fn edge_dwell_strip() -> ThreeFixture {
    let mut f = edge_preview_strip();
    f.manager.set_edge_previews(EdgePreviewSettings {
        timeout_enabled: true,
        timeout: EDGE_DWELL,
        ..Default::default()
    });
    f
}

#[test]
fn strip_edge_preview_dwell_is_off_by_default() {
    let mut f = edge_preview_strip();
    let a = f.id_a;
    assert!(edge_preview_at(&mut f, (1279.0, 400.0)).is_some());
    assert_eq!(f.manager.focus_deadline(), None);
    let later = std::time::Instant::now() + std::time::Duration::from_secs(60);
    assert!(!f.manager.run_focus_timers(&mut f.comp.state, later));
    assert_eq!(f.manager.model().focused(), Some(a));
}

#[test]
fn strip_edge_preview_dwell_activates_at_its_deadline() {
    let mut f = edge_dwell_strip();
    let (a, c) = (f.id_a, f.id_c);
    let before = std::time::Instant::now();
    assert!(edge_preview_at(&mut f, (1279.0, 400.0)).is_some());
    let due = f.manager.focus_deadline().expect("a dwell is running");
    assert!(due >= before + EDGE_DWELL && due <= std::time::Instant::now() + EDGE_DWELL);
    // Moving along the edge does not restart it.
    assert!(edge_preview_at(&mut f, (1278.5, 500.0)).is_some());
    assert_eq!(f.manager.focus_deadline(), Some(due));

    let early = due - std::time::Duration::from_millis(1);
    assert!(!f.manager.run_focus_timers(&mut f.comp.state, early));
    assert_eq!(f.manager.model().focused(), Some(a));
    assert!(
        f.manager.run_focus_timers(&mut f.comp.state, due),
        "the caller draws the activation"
    );
    f.manager.step_strip_view(0.0);
    assert_eq!(f.manager.model().focused(), Some(c));
    assert_eq!(rects3(&f)[2].loc.x, 648, "C is whole in view");
    assert_eq!(f.manager.focus_deadline(), None);
}

/// Each of these ends a running dwell, for good: its old deadline passing
/// with the pointer back at the edge activates nothing.
#[test]
fn strip_edge_preview_dwell_is_cancelled() {
    const BTN_RIGHT: u32 = BTN_LEFT + 1;
    type Step = fn(&mut ThreeFixture);
    let cases: [(&str, Step, Step); 7] = [
        // On the preview, but off the edge.
        (
            "leaving the edge",
            |f| assert!(edge_preview_at(f, (1270.0, 400.0)).is_some()),
            |_| (),
        ),
        (
            "the preview going away",
            |f| assert!(f.manager.scroll_strip_view(&mut f.comp.state, 100.0)),
            |f| assert!(f.manager.scroll_strip_view(&mut f.comp.state, -100.0)),
        ),
        (
            "a pressed button",
            |f| {
                f.manager
                    .pointer_button(&mut f.comp.state, BTN_RIGHT, true, 7100)
            },
            |f| {
                f.manager
                    .pointer_button(&mut f.comp.state, BTN_RIGHT, false, 7101)
            },
        ),
        (
            "the overview",
            |f| f.manager.set_overview_open(true),
            |f| f.manager.set_overview_open(false),
        ),
        (
            "leaving scroll mode",
            |f| assert!(f.manager.set_scroll(&mut f.comp.state, false)),
            |_| (),
        ),
        (
            "turning the dwell off",
            |f| {
                f.manager.set_edge_previews(EdgePreviewSettings::default());
            },
            |f| {
                f.manager.set_edge_previews(EdgePreviewSettings {
                    timeout_enabled: true,
                    timeout: EDGE_DWELL,
                    ..Default::default()
                });
            },
        ),
        (
            "the session locking",
            |f| f.manager.cancel_edge_dwell(),
            |_| (),
        ),
    ];
    for (what, cancel, undo) in cases {
        let mut f = edge_dwell_strip();
        let a = f.id_a;
        assert!(edge_preview_at(&mut f, (1279.0, 400.0)).is_some());
        let due = f.manager.focus_deadline().expect("a dwell is running");
        let early = due - std::time::Duration::from_millis(1);
        cancel(&mut f);
        // The runtime runs the timers every tick.
        assert!(!f.manager.run_focus_timers(&mut f.comp.state, early));
        assert_eq!(f.manager.focus_deadline(), None, "{what} cancels");
        undo(&mut f);
        assert!(!f.manager.run_focus_timers(&mut f.comp.state, due));
        assert_eq!(f.manager.model().focused(), Some(a), "{what}");
    }

    // Back at the edge, the whole wait starts again.
    let mut f = edge_dwell_strip();
    edge_preview_at(&mut f, (1279.0, 400.0));
    let first = f.manager.focus_deadline().unwrap();
    edge_preview_at(&mut f, (1100.0, 400.0));
    assert_eq!(f.manager.focus_deadline(), None);
    std::thread::sleep(std::time::Duration::from_millis(1));
    edge_preview_at(&mut f, (1279.0, 400.0));
    assert!(f.manager.focus_deadline().unwrap() > first);
}

/// With B and C both past the edge, a dwell brings in B; C, previewed next
/// under the same pointer, waits until the pointer has left and come back.
/// A click counts as the visit's activation too.
#[test]
fn strip_edge_preview_dwell_activates_once_per_visit() {
    for click in [false, true] {
        let mut f = edge_dwell_strip();
        let (b, c) = (f.id_b, f.id_c);
        // Full-width columns: one in view at a time.
        for id in [f.id_c, f.id_b, f.id_a] {
            f.manager.focus(&mut f.comp.state, Some(id));
            chord3(&mut f, &[SUPER_LEFT_KEYCODE, F_KEYCODE]);
        }
        f.manager.step_strip_view(0.0);
        assert_eq!(
            edge_preview_at(&mut f, (1279.0, 400.0)).map(|(id, _)| id),
            Some(b)
        );
        let due = f.manager.focus_deadline().expect("a dwell is running");
        if click {
            left_click(&mut f);
        } else {
            assert!(f.manager.run_focus_timers(&mut f.comp.state, due));
        }
        f.manager.step_strip_view(0.0);
        assert_eq!(f.manager.model().focused(), Some(b));

        // C's preview is up at the same edge, and stays one.
        assert_eq!(
            edge_preview_at(&mut f, (1279.0, 420.0)).map(|(id, _)| id),
            Some(c)
        );
        assert_eq!(f.manager.focus_deadline(), None);
        let later = due + std::time::Duration::from_secs(60);
        assert!(!f.manager.run_focus_timers(&mut f.comp.state, later));
        assert_eq!(f.manager.model().focused(), Some(b));

        // The next visit activates again.
        edge_preview_at(&mut f, (1000.0, 420.0));
        edge_preview_at(&mut f, (1279.0, 420.0));
        let due = f.manager.focus_deadline().expect("a new dwell");
        assert!(f.manager.run_focus_timers(&mut f.comp.state, due));
        assert_eq!(f.manager.model().focused(), Some(c));
    }
}

/// The insert hint shown with the pointer at `at` during a strip move.
fn insert_hint_at(f: &mut ThreeFixture, at: (i32, i32)) -> (i32, i32, i32, i32) {
    let at = (f64::from(at.0), f64::from(at.1)).into();
    f.manager.pointer_motion(&mut f.comp.state, at, 12);
    let (_, hint) = f.manager.tile_preview(&f.comp.state).unwrap();
    (hint.loc.x, hint.loc.y, hint.size.w, hint.size.h)
}

#[test]
fn strip_insert_hint_covers_niris_areas() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    f.manager.set_scroll(&mut f.comp.state, true);
    let id_a = f.id_a;
    start_strip_drag(&mut f, id_a);
    // The view rests at the strip's start: A, B, then C past the edge.
    let [_, b, c] = rects3(&f);
    assert_eq!((b.loc.x, b.size.w, c.loc.x), (648, 616, 1280));
    // niri `insert_hint_area`: beside the first column, over the middle of
    // the gap between two, and inside a column at its top or bottom.
    assert_eq!(insert_hint_at(&mut f, (658, 400)), (332, 48, 300, 736));
    assert_eq!(insert_hint_at(&mut f, (1200, 400)), (1122, 48, 300, 736));
    assert_eq!(insert_hint_at(&mut f, (956, 60)), (648, 48, 616, 150));
    assert_eq!(insert_hint_at(&mut f, (956, 780)), (648, 634, 616, 150));
    assert!(f.manager.cancel_strip_pointer(&mut f.comp.state));
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);

    // Between two windows of a column, 150px to each side of their gap.
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, I_KEYCODE]);
    start_strip_drag(&mut f, id_a);
    let [_, b, c] = rects3(&f);
    assert_eq!((b.loc.x, c.loc.x, c.loc.y), (648, 648, 424));
    assert_eq!(insert_hint_at(&mut f, (956, 416)), (648, 266, 616, 300));
    assert!(f.manager.cancel_strip_pointer(&mut f.comp.state));
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);

    // A tabbed column shows one window, so the hint is at its top or bottom.
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, W_KEYCODE]);
    start_strip_drag(&mut f, id_a);
    assert_eq!(insert_hint_at(&mut f, (956, 60)), (648, 48, 616, 150));
    assert_eq!(insert_hint_at(&mut f, (956, 780)), (648, 634, 616, 150));
    assert!(f.manager.cancel_strip_pointer(&mut f.comp.state));
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);

    // The only window of a workspace: where its column would start.
    for id in [f.id_b, f.id_c] {
        assert!(f.manager.move_to_workspace(&mut f.comp.state, id, 1));
    }
    start_strip_drag(&mut f, id_a);
    assert_eq!(insert_hint_at(&mut f, (700, 400)), (16, 48, 300, 736));
}

#[test]
fn strip_insert_hint_can_be_turned_off_during_a_move() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    f.manager.set_scroll(&mut f.comp.state, true);
    let id_a = f.id_a;
    start_strip_drag(&mut f, id_a);
    assert_eq!(insert_hint_at(&mut f, (1200, 400)), (1122, 48, 300, 736));
    assert!(f.manager.set_insert_hint(false));
    assert!(!f.manager.set_insert_hint(false), "unchanged");
    assert!(f.manager.tile_preview(&f.comp.state).is_none());
    // The drop itself is the same without the hint.
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 13);
    let [a, b, c] = rects3(&f);
    assert!(b.loc.x < a.loc.x && a.loc.x < c.loc.x);
}

/// Scroll mode with `move-leaves-layout` on.
fn leaving_strip() -> ThreeFixture {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    f.manager.set_scroll(&mut f.comp.state, true);
    assert!(f.manager.set_move_leaves_layout(true));
    f
}

/// Move the pointer to `at` during a strip move, then draw a frame.
fn strip_drag_to(f: &mut ThreeFixture, at: Point<f64, Logical>) {
    f.manager.pointer_motion(&mut f.comp.state, at, 12);
    f.manager.step_strip_view(0.0);
}

/// End a strip move by dropping it, then draw a frame.
fn strip_drag_drop(f: &mut ThreeFixture) {
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 13);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert!(!f.manager.grab_active());
    f.manager.step_strip_view(0.0);
}

/// End a strip move with Escape, then draw a frame.
fn strip_drag_escape(f: &mut ThreeFixture) {
    press(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    assert!(!f.manager.grab_active());
    release(&mut f.manager, &mut f.comp, ESCAPE_KEYCODE);
    strip_drag_drop(f);
}

/// Put `id` at the bottom of the column on its left.
fn join_left_column(f: &mut ThreeFixture, id: u64) {
    f.manager.focus(&mut f.comp.state, Some(id));
    chord3(
        f,
        &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, LEFT_BRACE_KEYCODE],
    );
}

/// niri's interactive move (#1672): the window leaves the strip, which
/// closes up, and follows the pointer at the size it had.
#[test]
fn strip_move_leaves_layout_and_the_strip_closes_up() {
    let mut f = leaving_strip();
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    let [a, b, c] = rects3(&f);
    assert_eq!((a.loc.x, b.loc.x, c.loc.x), (16, 648, 1280));
    let drawn = strip_drawn_geometry(&f.manager, id_a).unwrap();
    sync_three(&mut f);
    let configures = f.client_a.configure_sizes.len();
    strip_drag_to(&mut f, (pos.x + 100.0, pos.y + 50.0).into());
    let [a, b, c] = rects3(&f);
    assert_eq!((b.loc.x, c.loc.x), (16, 648));
    assert_eq!(a.size, drawn.size);
    for (x, y) in [(100, 50), (300, 80), (-40, 10)] {
        strip_drag_to(&mut f, (pos.x + f64::from(x), pos.y + f64::from(y)).into());
        let now = strip_drawn_geometry(&f.manager, id_a).unwrap();
        assert_eq!(now.loc, drawn.loc + Point::from((x, y)));
        assert_eq!(now.size, drawn.size);
    }
    // Not even a relayout during the move configures the held window.
    assert!(f.manager.scroll_strip_view(&mut f.comp.state, 10.0));
    sync_three(&mut f);
    assert_eq!(f.client_a.configure_sizes.len(), configures);
    // Back within 8px of the start the window stays out of the layout.
    strip_drag_to(&mut f, pos);
    assert_eq!(rects3(&f)[1].loc.x, 16);
}

/// With motion on, the columns spring to their places while the held
/// window and its dialog stay with the pointer, also as the shorter strip
/// pulls the view back.
#[test]
fn strip_move_leaves_layout_without_moving_the_held_family() {
    let mut f = leaving_strip();
    let id_a = f.id_a;
    // A last, so that the strip's end is in view.
    f.manager.focus(&mut f.comp.state, Some(id_a));
    for _ in 0..2 {
        chord3(
            &mut f,
            &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, ARROW_RIGHT_KEYCODE],
        );
    }
    let (dialog, ..) = map_strip_dialog(&mut f, "held-dialog");
    let pos = start_strip_drag(&mut f, id_a);
    assert_eq!(f.manager.strip_offset(), 632.0);
    let parent = strip_drawn_geometry(&f.manager, id_a).unwrap();
    let child = strip_drawn_geometry(&f.manager, dialog).unwrap();
    let b = strip_drawn_geometry(&f.manager, f.id_b).unwrap();
    f.manager.set_motion_allowed(true);
    let by = Point::from((-30, 20));
    f.manager
        .pointer_motion(&mut f.comp.state, pos + by.to_f64(), 12);
    assert_eq!(f.manager.strip_offset(), 0.0, "the strip fits the view");
    assert_eq!(strip_drawn_geometry(&f.manager, f.id_b).unwrap(), b);
    let mut frames = 0;
    while f.manager.strip_animating() {
        f.manager.step_strip_view(0.01);
        let now = strip_drawn_geometry(&f.manager, id_a).unwrap();
        assert_eq!((now.loc, now.size), (parent.loc + by, parent.size));
        assert_eq!(
            strip_drawn_geometry(&f.manager, dialog).unwrap().loc,
            child.loc + by
        );
        frames += 1;
        assert!(frames < 1000, "the strip settles");
    }
    assert!(frames > 1, "the columns animate");
    let x = |id| strip_drawn_geometry(&f.manager, id).unwrap().loc.x;
    assert_eq!((x(f.id_b), x(f.id_c)), (16, 648));
}

/// Under 8px the slot stays and a release changes nothing.
#[test]
fn strip_move_leaves_layout_only_after_the_threshold() {
    let mut f = leaving_strip();
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    let before = rects3(&f);
    strip_drag_to(&mut f, (pos.x + 7.0, pos.y).into());
    strip_drag_to(&mut f, (pos.x + 5.0, pos.y - 5.0).into());
    assert_eq!(rects3(&f), before);
    strip_drag_drop(&mut f);
    assert_eq!(rects3(&f), before);
    assert_eq!(f.manager.strip_offset(), 0.0);
}

/// The hint and the drop use the closed-up columns, at once even while
/// those still spring into place.
#[test]
fn strip_move_leaves_layout_and_drops_where_the_hint_showed() {
    // Between B and C, whose closed-up gap is around x 640.
    let mut f = leaving_strip();
    let id_a = f.id_a;
    start_strip_drag(&mut f, id_a);
    f.manager.set_motion_allowed(true);
    assert_eq!(insert_hint_at(&mut f, (640, 400)), (490, 48, 300, 736));
    strip_drag_drop(&mut f);
    let [a, b, c] = rects3(&f);
    assert_eq!((b.loc.x, a.loc.x, c.loc.x), (16, 648, 1280));

    // At the top of B, now at the strip's start.
    let mut f = leaving_strip();
    let id_a = f.id_a;
    start_strip_drag(&mut f, id_a);
    assert_eq!(insert_hint_at(&mut f, (324, 60)), (16, 48, 616, 150));
    strip_drag_drop(&mut f);
    let [a, b, c] = rects3(&f);
    assert_eq!((a.loc.x, a.loc.y, a.size.h), (16, 48, 360));
    assert_eq!((b.loc.x, b.loc.y, b.size.h), (16, 424, 360));
    assert_eq!(c.loc.x, 648);
}

/// A window dropped back where it came from leaves everything as it was.
#[test]
fn strip_move_leaves_layout_and_returns_to_its_place() {
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
    // The last column: without it the strip fits, so the view moves.
    let mut f = leaving_strip();
    let id_c = f.id_c;
    let pos = start_strip_drag(&mut f, id_c);
    let before = (rects3(&f), f.manager.strip_offset());
    assert_eq!(before.1, 632.0);
    strip_drag_to(&mut f, (pos.x, pos.y + 100.0).into());
    assert_eq!(f.manager.strip_offset(), 0.0);
    strip_drag_to(&mut f, (1270.0, 400.0).into());
    strip_drag_drop(&mut f);
    assert_eq!((rects3(&f), f.manager.strip_offset()), before);

    // The bottom of a shared column, with a height of its own.
    let mut f = leaving_strip();
    let id_b = f.id_b;
    join_left_column(&mut f, id_b);
    let pos = client_resize(&mut f, id_b, (100, 100), ResizeEdge::Top);
    strip_drag_to(&mut f, (pos.x, pos.y - 60.0).into());
    strip_drag_drop(&mut f);
    let before = rects3(&f);
    assert_eq!((before[0].size.h, before[1].size.h), (300, 420));
    start_strip_drag(&mut f, id_b);
    strip_drag_to(&mut f, (324.0, 780.0).into());
    assert_eq!(rects3(&f)[0].size.h, 736);
    strip_drag_drop(&mut f);
    assert_eq!(rects3(&f), before);
}

/// Escape puts back every rectangle and the view.
#[test]
fn strip_move_leaves_layout_and_escape_restores_it() {
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
    let mut f = leaving_strip();
    let id_c = f.id_c;
    let pos = start_strip_drag(&mut f, id_c);
    let before = (rects3(&f), f.manager.strip_offset());
    assert_eq!(before.1, 632.0);
    strip_drag_to(&mut f, (pos.x - 300.0, pos.y + 100.0).into());
    assert_eq!(f.manager.strip_offset(), 0.0);
    strip_drag_escape(&mut f);
    assert_eq!((rects3(&f), f.manager.strip_offset()), before);
    assert_eq!(f.manager.strip_view(), 632.0);

    // Either window of a shared column whose heights were resized: the
    // one with the fixed height, or the one with the rest.
    for dragged in 0..2 {
        let mut f = leaving_strip();
        let id_b = f.id_b;
        join_left_column(&mut f, id_b);
        let pos = client_resize(&mut f, id_b, (100, 100), ResizeEdge::Top);
        strip_drag_to(&mut f, (pos.x, pos.y - 60.0).into());
        strip_drag_drop(&mut f);
        let id = [f.id_a, f.id_b][dragged];
        let pos = start_strip_drag(&mut f, id);
        let before = (rects3(&f), f.manager.strip_offset());
        assert_eq!((before.0[0].size.h, before.0[1].size.h), (300, 420));
        strip_drag_to(&mut f, (pos.x + 500.0, pos.y + 30.0).into());
        let mate = rects3(&f)[1 - dragged];
        assert_eq!((mate.loc.y, mate.size.h), (48, 736));
        strip_drag_escape(&mut f);
        assert_eq!((rects3(&f), f.manager.strip_offset()), before);
    }
}

/// The window left alone in a shared or tabbed column fills it.
#[test]
fn strip_move_leaves_layout_to_the_rest_of_its_column() {
    for tabbed in [false, true] {
        let mut f = leaving_strip();
        let id_b = f.id_b;
        join_left_column(&mut f, id_b);
        if tabbed {
            chord3(&mut f, &[SUPER_LEFT_KEYCODE, W_KEYCODE]);
        }
        let pos = start_strip_drag(&mut f, id_b);
        let before = rects3(&f);
        let hidden = f.manager.tab_hidden_ids();
        assert_eq!(hidden, if tabbed { vec![f.id_a] } else { vec![] });
        strip_drag_to(&mut f, (pos.x + 200.0, pos.y + 40.0).into());
        let [a, b, c] = rects3(&f);
        assert_eq!((a.loc.x, a.loc.y), (16, 48));
        assert_eq!((a.size.w, a.size.h), (616, 736));
        assert_eq!(b.size, before[1].size);
        assert_eq!(c, before[2], "the column is still there");
        // The other tab shows, and one window needs no tab indicator.
        assert!(strip_drawn_geometry(&f.manager, f.id_a).is_some());
        assert!(f.manager.tab_hidden_ids().is_empty());
        assert!(f.manager.tab_indicators().is_empty());
        strip_drag_escape(&mut f);
        assert_eq!(rects3(&f), before);
        assert_eq!(f.manager.tab_hidden_ids(), hidden);
    }
}

/// Edge scrolling ends where the closed-up strip does.
#[test]
fn strip_move_leaves_layout_and_the_edge_scroll_stops_at_its_end() {
    let mut f = leaving_strip();
    // B and C two thirds wide: they overflow the view without A.
    for id in [f.id_b, f.id_c] {
        f.manager.focus(&mut f.comp.state, Some(id));
        chord3(&mut f, &[SUPER_LEFT_KEYCODE, R_KEYCODE]);
    }
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    // An offset of its own to go back to.
    assert!(f.manager.scroll_strip_view(&mut f.comp.state, 5.0));
    strip_drag_drop(&mut f);
    f.manager.scroll_strip_view(&mut f.comp.state, 5.0);
    let start = f.manager.strip_offset();
    let before = rects3(&f);
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    f.manager.pointer_motion(&mut f.comp.state, pos, 14);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 15);
    assert!(f.manager.grab_active());
    assert_eq!((start, f.manager.strip_offset()), (5.0, 5.0));
    f.manager
        .pointer_motion(&mut f.comp.state, (1279.0, pos.y).into(), 16);
    let [_, b, c] = rects3(&f);
    let end = 16 + b.size.w + 16 + c.size.w + 16 - 1280;
    assert!(end > 0);
    for _ in 0..4000 {
        if !f.manager.step_strip_view_with_pointer_dt(0.0, 0.02) {
            break;
        }
    }
    assert!(!f.manager.strip_animating());
    assert_eq!(f.manager.strip_offset(), f64::from(end));
    assert_eq!(rects3(&f)[2].loc.x + c.size.w + 16, 1280);
    strip_drag_escape(&mut f);
    assert_eq!((rects3(&f), f.manager.strip_offset()), (before, start));
}

/// The held window closing leaves the others closed up.
#[test]
fn strip_move_leaves_layout_consistent_when_the_window_closes() {
    let mut f = leaving_strip();
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    strip_drag_to(&mut f, (pos.x + 200.0, pos.y + 40.0).into());
    f.client_a.toplevel.as_ref().unwrap().destroy();
    f.client_a.xdg_surface.as_ref().unwrap().destroy();
    f.client_a.surface.as_ref().unwrap().destroy();
    sync_three(&mut f);
    f.manager.reconcile(&mut f.comp.state);
    assert!(!f.manager.grab_active());
    assert!(f.manager.geometry(id_a).is_none());
    assert!(f.manager.tile_preview(&f.comp.state).is_none());
    strip_drag_drop(&mut f);
    assert!(!f.manager.strip_animating());
    let x = |id| f.manager.geometry(id).unwrap().loc.x;
    assert_eq!((x(f.id_b), x(f.id_c)), (16, 648));
    assert_eq!(f.manager.strip_offset(), 0.0);
}

/// Off (a bare manager's state; the setting is on by default), the slot
/// stays reserved; a change waits for the next move.
#[test]
fn strip_move_leaves_layout_only_when_set_before_the_move() {
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    let before = rects3(&f);
    let away = (pos.x + 200.0, pos.y + 40.0).into();
    strip_drag_to(&mut f, away);
    assert_eq!(rects3(&f), before);
    assert!(f.manager.set_move_leaves_layout(true));
    assert!(!f.manager.set_move_leaves_layout(true), "unchanged");
    strip_drag_to(&mut f, (away.x + 20.0, away.y).into());
    assert_eq!(rects3(&f), before);
    strip_drag_escape(&mut f);

    start_strip_drag(&mut f, id_a);
    assert!(f.manager.set_move_leaves_layout(false));
    strip_drag_to(&mut f, away);
    assert_eq!(rects3(&f)[1].loc.x, 16);
    strip_drag_escape(&mut f);
    assert_eq!(rects3(&f), before);
}

/// A finger's move has gone the 8px when it starts.
#[test]
fn strip_move_leaves_layout_at_once_under_a_finger() {
    let mut f = three_windows();
    f.manager.set_move_leaves_layout(true);
    let at = strip_touch_mod_down(&mut f);
    strip_touch_move(&mut f, at.x, at.y + 9.0, 1010);
    assert!(f.manager.grab_active());
    assert_eq!(rects3(&f)[1].loc.x, 16);
    f.manager.cancel_touch(&mut f.comp.state);
    assert_eq!(screen_xs(&f), (16, 648, 1280));
}

/// Scroll mode with alpha focused at the strip's start, and a finger put
/// down on alpha with Super held (slot 0, time 1000). Returns where.
fn strip_touch_mod_down(f: &mut ThreeFixture) -> Point<f64, Logical> {
    f.manager.set_motion_allowed(false);
    f.manager.set_touch_capability(&mut f.comp.state, true);
    f.manager.set_scroll(&mut f.comp.state, true);
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    assert!(!f.manager.step_strip_view(0.0));
    assert_eq!(screen_xs(f), (16, 648, 1280));
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    let at = (400.0, 300.0).into();
    f.manager.touch_down(&mut f.comp.state, 0, at, 1000);
    assert_strip_touch_idle(f);
    at
}

fn strip_touch_move(f: &mut ThreeFixture, x: f64, y: f64, time: u32) {
    f.manager
        .touch_motion(&mut f.comp.state, 0, (x, y).into(), time);
}

/// No grab or view gesture is held, and no client has a touch sequence.
fn assert_strip_touch_idle(f: &ThreeFixture) {
    assert!(!f.manager.grab_active());
    assert!(!f.manager.strip_swiping());
    let touch = f.manager.touch_introspect(&f.comp.state);
    assert_eq!(touch["grab"], false);
    assert_eq!(touch["sequences"], 0);
}

/// With Super released, a touch on alpha reaches it and drives nothing.
fn assert_strip_touch_reaches_client(f: &mut ThreeFixture) {
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    let before = screen_xs(f);
    let at = (f64::from(before.0 + 200), 300.0).into();
    f.manager.touch_down(&mut f.comp.state, 0, at, 9000);
    let sequences =
        |f: &ThreeFixture| f.manager.touch_introspect(&f.comp.state)["sequences"].clone();
    assert_eq!(sequences(f), 1);
    strip_touch_move(f, at.x - 150.0, 300.0, 9010);
    assert_eq!(screen_xs(f), before);
    f.manager.touch_up(&mut f.comp.state, 0, 9020);
    assert_strip_touch_idle(f);
}

/// niri's touch Mod+drag (#1672): sideways first scrolls the view with the
/// finger, within the strip's ends, and moves no window.
#[test]
fn strip_touch_mod_drag_sideways_scrolls_the_view() {
    let mut f = three_windows();
    let at = strip_touch_mod_down(&mut f);
    let order = column_xs(&f);
    strip_touch_move(&mut f, at.x - 100.0, at.y + 20.0, 1010);
    assert!(f.manager.strip_swiping());
    assert!(!f.manager.grab_active());
    assert_eq!(f.manager.strip_view(), 100.0);
    strip_touch_move(&mut f, at.x - 250.0, at.y + 300.0, 1020);
    assert_eq!(f.manager.strip_view(), 250.0, "the choice holds");
    assert_eq!(screen_xs(&f), (-234, 398, 1030));
    // Past the start the view stops, and turning back moves it at once.
    strip_touch_move(&mut f, at.x + 200.0, at.y, 1030);
    assert_eq!(f.manager.strip_view(), 0.0);
    strip_touch_move(&mut f, at.x - 200.0, at.y, 1040);
    assert_eq!(f.manager.strip_view(), 400.0);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    // Lifted at rest: the end is the nearest edge, gamma the furthest
    // column shown there.
    f.manager.touch_up(&mut f.comp.state, 0, 2000);
    assert_strip_touch_idle(&f);
    assert_eq!(f.manager.strip_offset(), 632.0);
    assert_eq!(f.manager.model().focused(), Some(f.id_c));
    assert_eq!(column_xs(&f), order);
    assert_strip_touch_reaches_client(&mut f);
}

/// Up or down first moves the window, following the finger rather than the
/// mouse pointer, and the lift drops it.
#[test]
fn strip_touch_mod_drag_vertical_first_moves_the_window() {
    let mut f = three_windows();
    f.manager
        .pointer_motion(&mut f.comp.state, (30.0, 700.0).into(), 5);
    let at = strip_touch_mod_down(&mut f);
    let before = strip_drawn_geometry(&f.manager, f.id_a).unwrap();
    strip_touch_move(&mut f, at.x + 5.0, at.y + 30.0, 1010);
    assert!(f.manager.grab_active());
    assert!(!f.manager.strip_swiping());
    let drawn = strip_drawn_geometry(&f.manager, f.id_a).unwrap();
    assert_eq!(drawn.loc, before.loc + Point::from((5, 30)));
    strip_touch_move(&mut f, 1200.0, 400.0, 1020);
    let (_, hint) = f.manager.tile_preview(&f.comp.state).unwrap();
    assert_eq!((hint.loc.x, hint.size.w), (1122, 300));
    f.manager.touch_up(&mut f.comp.state, 0, 1030);
    assert_strip_touch_idle(&f);
    let [a, b, c] = rects3(&f);
    assert!(b.loc.x < a.loc.x && a.loc.x < c.loc.x);
    assert_strip_touch_reaches_client(&mut f);

    // A move the device cancels, or one Escape ends, drops nothing, and
    // the finger that held it drives nothing more.
    for escape in [false, true] {
        let mut f = three_windows();
        let at = strip_touch_mod_down(&mut f);
        let order = column_xs(&f);
        strip_touch_move(&mut f, at.x, at.y + 30.0, 1010);
        strip_touch_move(&mut f, 1200.0, 400.0, 1020);
        assert!(f.manager.grab_active());
        if escape {
            assert!(f.manager.cancel_strip_pointer(&mut f.comp.state));
            strip_touch_move(&mut f, 1100.0, 400.0, 1030);
            f.manager.touch_up(&mut f.comp.state, 0, 1040);
        } else {
            f.manager.cancel_touch(&mut f.comp.state);
        }
        assert_strip_touch_idle(&f);
        assert_eq!(column_xs(&f), order);
        assert_strip_touch_reaches_client(&mut f);
    }
}

/// Under 8px of travel the finger only focuses.
#[test]
fn strip_touch_mod_drag_under_the_threshold_only_focuses() {
    let mut f = three_windows();
    strip_touch_mod_down(&mut f);
    f.manager.touch_up(&mut f.comp.state, 0, 1005);
    f.manager
        .touch_down(&mut f.comp.state, 0, (900.0, 300.0).into(), 1010);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    let before = (screen_xs(&f), column_xs(&f));
    for (x, y) in [(907.0, 300.0), (900.0, 293.0), (905.0, 305.0)] {
        strip_touch_move(&mut f, x, y, 1020);
        assert_strip_touch_idle(&f);
    }
    f.manager.touch_up(&mut f.comp.state, 0, 1030);
    assert_strip_touch_idle(&f);
    assert_eq!((screen_xs(&f), column_xs(&f)), before);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    assert_strip_touch_reaches_client(&mut f);
}

/// Whatever ends the drag early, waiting or scrolling, leaves nothing held
/// and the finger still down drives nothing until it lifts.
#[test]
fn strip_touch_mod_drag_ends_cleanly_when_interrupted() {
    type Interrupt = fn(&mut ThreeFixture);
    let interrupts: [(&str, Interrupt); 7] = [
        ("cancel", |f| f.manager.cancel_touch(&mut f.comp.state)),
        ("shell gesture", |f| {
            f.manager.claim_touches(&mut f.comp.state)
        }),
        ("scroll mode off", |f| {
            f.manager.set_scroll(&mut f.comp.state, false);
        }),
        ("overview", |f| {
            f.manager.set_overview_open(true);
            f.manager.reconcile(&mut f.comp.state);
        }),
        ("workspace", |f| {
            assert!(f.manager.switch_relative(&mut f.comp.state, 1));
        }),
        ("close", |f| {
            f.client_a.toplevel.as_ref().unwrap().destroy();
            f.client_a.xdg_surface.as_ref().unwrap().destroy();
            f.client_a.surface.as_ref().unwrap().destroy();
            sync_three(f);
            f.manager.reconcile(&mut f.comp.state);
        }),
        ("touchpad swipe", |f| {
            assert!(f
                .manager
                .strip_swipe_begin(&mut f.comp.state, 1015, SwipeTuning::default()));
            f.manager.strip_swipe_end(&mut f.comp.state, 1015);
        }),
    ];
    for (name, interrupt) in interrupts {
        for scrolling in [false, true] {
            eprintln!("{name}, scrolling: {scrolling}");
            let mut f = three_windows();
            let at = strip_touch_mod_down(&mut f);
            if scrolling {
                strip_touch_move(&mut f, at.x - 100.0, at.y, 1010);
                assert!(f.manager.strip_swiping());
            }
            interrupt(&mut f);
            assert_strip_touch_idle(&f);
            let offset = f.manager.strip_offset();
            if name == "cancel" {
                assert_eq!(offset, 0.0, "the focused column is whole again");
            } else {
                strip_touch_move(&mut f, at.x - 300.0, at.y, 1020);
                assert_strip_touch_idle(&f);
                assert_eq!(f.manager.strip_offset(), offset);
                f.manager.touch_up(&mut f.comp.state, 0, 1030);
                assert_strip_touch_idle(&f);
            }
            match name {
                "close" => continue,
                "overview" => {
                    f.manager.set_overview_open(false);
                    f.manager.reconcile(&mut f.comp.state);
                }
                "workspace" => {
                    assert!(f.manager.switch_workspace(&mut f.comp.state, 0));
                }
                _ => {}
            }
            assert_strip_touch_reaches_client(&mut f);
        }
    }
}

#[test]
fn strip_columns_and_heights_survive_mode_round_trip_close_and_workspace_move() {
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
    let mut f = three_windows();
    let floating = rects3(&f);
    f.manager.set_motion_allowed(false);
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, LEFT_BRACE_KEYCODE],
    );
    let id_b = f.id_b;
    let pos = client_resize(&mut f, id_b, (100, 100), ResizeEdge::Top);
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x, pos.y - 60.0).into(), 50);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 51);
    let column = rects3(&f);
    assert_eq!((column[0].size.h, column[1].size.h), (300, 420));

    f.manager.set_scroll(&mut f.comp.state, false);
    assert_eq!(rects3(&f), floating, "floating rectangles restore exactly");
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    assert_eq!(rects3(&f), column, "columns and heights come back");

    // Moving B to another workspace takes it out of the column.
    assert!(f.manager.move_to_workspace(&mut f.comp.state, f.id_b, 1));
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let a = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((a.loc.y, a.size.h), (48, 736));
    f.manager.switch_workspace(&mut f.comp.state, 1);
    let b = f.manager.geometry(f.id_b).unwrap();
    assert_eq!((b.loc.y, b.size.h), (48, 736));
    f.manager.switch_workspace(&mut f.comp.state, 0);

    // Closing one window of a shared column leaves the other full height.
    f.manager.focus(&mut f.comp.state, Some(f.id_c));
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, LEFT_BRACE_KEYCODE],
    );
    assert_eq!(f.manager.geometry(f.id_c).unwrap().size.h, 360);
    f.client_c.toplevel.as_ref().unwrap().destroy();
    f.client_c.xdg_surface.as_ref().unwrap().destroy();
    f.client_c.surface.as_ref().unwrap().destroy();
    sync_three(&mut f);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.geometry(f.id_c).is_none());
    let a = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((a.loc.y, a.size.h), (48, 736));
}

#[test]
fn strip_parent_drag_adopts_newly_mapped_modal_child_and_survives_child_unmap() {
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x + 300.0, pos.y + 35.0).into(), 12);
    let parent_before = strip_drawn_geometry(&f.manager, f.id_a).unwrap();
    // Map an actual attached modal AFTER the pointer owner is established.
    let qh = f.queue_a.handle();
    let surface = f
        .client_a
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let xdg = f
        .client_a
        .xdg_base
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, ());
    let top = xdg.get_toplevel(&qh, ());
    top.set_title("new-live-strip-modal".into());
    top.set_parent(f.client_a.toplevel.as_ref());
    let dialog = f
        .client_a
        .dialogs
        .as_ref()
        .unwrap()
        .get_xdg_dialog(&top, &qh, ());
    dialog.set_modal();
    surface.commit();
    sync_three(&mut f);
    f.manager.reconcile(&mut f.comp.state);
    let child = f
        .manager
        .model()
        .windows()
        .find(|w| w.title == "new-live-strip-modal")
        .unwrap()
        .id;
    assert!(
        f.manager.grab_active(),
        "a newly mapped family member does not discard the original owner"
    );
    assert_eq!(
        strip_drawn_geometry(&f.manager, f.id_a).unwrap(),
        parent_before
    );
    let canonical_parent = f.manager.geometry(f.id_a).unwrap();
    let canonical_child = f.manager.geometry(child).unwrap();
    let child_drawn = strip_drawn_geometry(&f.manager, child).unwrap();
    assert_eq!(
        child_drawn.loc.x - parent_before.loc.x,
        canonical_child.loc.x - canonical_parent.loc.x
    );
    assert_eq!(
        child_drawn.loc.y - parent_before.loc.y,
        canonical_child.loc.y - canonical_parent.loc.y
    );
    let order: Vec<_> = f
        .manager
        .render_entries()
        .into_iter()
        .map(|e| e.0)
        .collect();
    assert_eq!(&order[order.len() - 2..], &[f.id_a, child]);
    f.manager
        .pointer_motion(&mut f.comp.state, (pos.x + 500.0, pos.y + 45.0).into(), 13);
    assert_eq!(
        strip_drawn_geometry(&f.manager, child).unwrap().loc.x - child_drawn.loc.x,
        200
    );
    // Viewport motion must not strand the actual newly attached family.
    f.manager
        .pointer_motion(&mut f.comp.state, (1279.0, pos.y).into(), 14);
    let anchored_parent = strip_drawn_geometry(&f.manager, f.id_a).unwrap();
    let anchored_child = strip_drawn_geometry(&f.manager, child).unwrap();
    for _ in 0..40 {
        assert!(f.manager.step_strip_view_with_pointer_dt(0.0, 0.02));
        assert_eq!(
            strip_drawn_geometry(&f.manager, f.id_a).unwrap(),
            anchored_parent
        );
        assert_eq!(
            strip_drawn_geometry(&f.manager, child).unwrap(),
            anchored_child
        );
    }
    assert!(f.manager.strip_offset() > 0.0);
    let edge_order: Vec<_> = f
        .manager
        .render_entries()
        .into_iter()
        .map(|entry| entry.0)
        .collect();
    assert_eq!(&edge_order[edge_order.len() - 2..], &[f.id_a, child]);
    dialog.destroy();
    top.destroy();
    xdg.destroy();
    surface.destroy();
    sync_three(&mut f);
    f.manager.reconcile(&mut f.comp.state);
    assert!(
        f.manager.grab_active(),
        "closing the attached child preserves live parent ownership"
    );
    assert!(f.manager.geometry(child).is_none());
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 14);
    assert!(!f.manager.grab_active());
    assert!(f.manager.tile_preview(&f.comp.state).is_none());
    assert!(f.manager.render_entries().iter().all(|e| e.0 != child));
}

#[test]
fn strip_stationary_edge_reveals_offscreen_column_and_commits_observed_slot() {
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    assert!(strip_drawn_geometry(&f.manager, f.id_c).unwrap().loc.x >= 1280);
    f.manager
        .pointer_motion(&mut f.comp.state, (1279.0, pos.y).into(), 12);
    let actor = strip_drawn_geometry(&f.manager, f.id_a).unwrap();
    assert!(
        f.manager.strip_animating(),
        "stationary dwell owns actual frame demand"
    );
    assert!(f.manager.step_strip_view_with_pointer_dt(0.0, 30.0));
    assert_eq!(
        f.manager.strip_offset(),
        0.0,
        "old idle delta is not drag time"
    );
    // No more pointer motion: the actual manager frame phase alone scrolls.
    for _ in 0..2000 {
        let demand = f.manager.step_strip_view_with_pointer_dt(0.0, 0.02);
        assert_eq!(strip_drawn_geometry(&f.manager, f.id_a).unwrap(), actor);
        if !demand {
            break;
        }
    }
    assert!(
        !f.manager.strip_animating(),
        "clamped edge cannot schedule forever"
    );
    let final_offset = f.manager.strip_offset();
    assert!(final_offset > 0.0);
    assert!(!f.manager.step_strip_view_with_pointer_dt(0.0, 0.02));
    assert_eq!(f.manager.strip_offset(), final_offset);
    let c = strip_drawn_geometry(&f.manager, f.id_c).unwrap();
    assert!(c.loc.x >= 0 && c.loc.x + c.size.w <= 1280);
    assert!(actor.loc.x + actor.size.w / 2 > c.loc.x + c.size.w / 2);
    let (owner, bar) = f.manager.tile_preview(&f.comp.state).unwrap();
    assert_eq!(owner, f.id_a);
    assert_eq!(bar.size.w, 300);
    assert_eq!(bar.loc.x, (c.loc.x + c.size.w + 16).min(1280 - 150));
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT + 1, false, 13);
    assert!(f.manager.grab_active());
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 14);
    assert!(!f.manager.grab_active());
    assert!(f.manager.geometry(f.id_a).unwrap().loc.x > f.manager.geometry(f.id_c).unwrap().loc.x);
    assert!(f.manager.tile_preview(&f.comp.state).is_none());
}

#[test]
fn strip_edge_cancel_restores_original_view_order_and_rectangles() {
    let mut f = three_windows();
    let floating = [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap());
    f.manager.set_scroll(&mut f.comp.state, true);
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    let original = [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap());
    let original_offset = f.manager.strip_offset();
    f.manager
        .pointer_motion(&mut f.comp.state, (1279.0, pos.y).into(), 12);
    for _ in 0..40 {
        f.manager.step_strip_view_with_pointer_dt(0.0, 0.02);
    }
    assert!(f.manager.strip_offset() > original_offset);
    assert!(f.manager.cancel_strip_pointer(&mut f.comp.state));
    assert_eq!(f.manager.strip_offset(), original_offset);
    assert_eq!(f.manager.strip_view(), original_offset);
    assert_eq!(
        [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap()),
        original
    );
    assert!(!f.manager.strip_animating());
    assert!(f.manager.tile_preview(&f.comp.state).is_none());
    f.manager.set_scroll(&mut f.comp.state, false);
    assert_eq!(
        [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap()),
        floating
    );
}

#[test]
fn strip_edge_dwell_restarts_on_interior_exit_and_opposite_edge() {
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    f.manager
        .pointer_motion(&mut f.comp.state, (1279.0, pos.y).into(), 12);
    f.manager.step_strip_view_with_pointer_dt(0.0, 0.02);
    f.manager.step_strip_view_with_pointer_dt(0.0, 0.05);
    f.manager
        .pointer_motion(&mut f.comp.state, (640.0, pos.y).into(), 13);
    assert!(!f.manager.strip_animating());
    assert!(!f.manager.step_strip_view_with_pointer_dt(0.0, 0.05));
    assert_eq!(f.manager.strip_offset(), 0.0);
    f.manager
        .pointer_motion(&mut f.comp.state, (1279.0, pos.y).into(), 14);
    f.manager.step_strip_view_with_pointer_dt(0.0, 0.05); // first frame
    f.manager.step_strip_view_with_pointer_dt(0.0, 0.05);
    f.manager.step_strip_view_with_pointer_dt(0.0, 0.05);
    assert!(f.manager.strip_offset().abs() < 1e-8);
    for _ in 0..40 {
        f.manager.step_strip_view_with_pointer_dt(0.0, 0.02);
    }
    let right = f.manager.strip_offset();
    assert!(right > 0.0);
    f.manager
        .pointer_motion(&mut f.comp.state, (0.0, pos.y).into(), 15);
    f.manager.step_strip_view_with_pointer_dt(0.0, 0.05);
    f.manager.step_strip_view_with_pointer_dt(0.0, 0.05);
    f.manager.step_strip_view_with_pointer_dt(0.0, 0.05);
    assert_eq!(
        f.manager.strip_offset(),
        right,
        "opposite edge has a fresh dwell"
    );
    for _ in 0..2000 {
        if !f.manager.step_strip_view_with_pointer_dt(0.0, 0.02) {
            break;
        }
    }
    assert_eq!(f.manager.strip_offset(), 0.0);
    assert!(!f.manager.strip_animating());
}

#[test]
fn strip_edge_invalid_frame_delta_never_advances_view_or_dwell() {
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    f.manager
        .pointer_motion(&mut f.comp.state, (1279.0, pos.y).into(), 12);
    f.manager.step_strip_view_with_pointer_dt(0.0, 0.0);
    for dt in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 0.0] {
        assert!(f.manager.step_strip_view_with_pointer_dt(0.0, dt));
        assert_eq!(f.manager.strip_offset(), 0.0);
    }
    f.manager.step_strip_view_with_pointer_dt(0.0, 0.05);
    f.manager.step_strip_view_with_pointer_dt(0.0, 0.05);
    assert!(f.manager.strip_offset().abs() < 1e-8);
    f.manager.step_strip_view_with_pointer_dt(0.0, 1e300);
    assert!(f.manager.strip_offset() > 0.0 && f.manager.strip_offset() <= 2.5);
    let width = f.manager.geometry(f.id_a).unwrap().size;
    assert_eq!(width, f.manager.geometry(f.id_b).unwrap().size);
}

#[test]
fn strip_edge_owner_unmap_stops_demand_without_resurrection() {
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    f.manager
        .pointer_motion(&mut f.comp.state, (1279.0, pos.y).into(), 12);
    for _ in 0..40 {
        f.manager.step_strip_view_with_pointer_dt(0.0, 0.02);
    }
    f.client_a.toplevel.as_ref().unwrap().destroy();
    f.client_a.xdg_surface.as_ref().unwrap().destroy();
    f.client_a.surface.as_ref().unwrap().destroy();
    sync_three(&mut f);
    f.manager.reconcile(&mut f.comp.state);
    assert!(!f.manager.grab_active());
    assert!(f.manager.geometry(f.id_a).is_none());
    assert!(!f.manager.step_strip_view_with_pointer_dt(0.0, 0.02));
    assert!(!f.manager.strip_animating());
    assert!(f.manager.tile_preview(&f.comp.state).is_none());
    assert!(f
        .manager
        .render_entries()
        .iter()
        .all(|entry| entry.0 != f.id_a));
}

#[test]
fn strip_edge_preserves_other_workspace_canonical_geometry_on_cancel() {
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.move_to_workspace(&mut f.comp.state, f.id_c, 1);
    f.manager.switch_workspace(&mut f.comp.state, 0);
    let (conn, mut queue, mut client) = connect(&mut f.comp);
    map_toplevel(
        &mut f.comp,
        &conn,
        &mut queue,
        &mut client,
        "edge-active-neighbor",
    );
    f.manager.reconcile(&mut f.comp.state);
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    let other = f.manager.geometry(f.id_c).unwrap();
    let original = f.manager.geometry(f.id_a).unwrap();
    f.manager
        .pointer_motion(&mut f.comp.state, (1279.0, pos.y).into(), 12);
    for _ in 0..40 {
        f.manager.step_strip_view_with_pointer_dt(0.0, 0.02);
    }
    assert!(f.manager.strip_offset() > 0.0);
    assert_eq!(f.manager.geometry(f.id_c).unwrap(), other);
    assert_eq!(f.manager.model().window(f.id_c).unwrap().workspace, 1);
    assert!(f.manager.cancel_strip_pointer(&mut f.comp.state));
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), original);
    assert_eq!(f.manager.geometry(f.id_c).unwrap(), other);
    let _keep = (conn, queue, client);
}

#[test]
fn strip_edge_demand_excludes_resize_and_floating_grabs() {
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    let pos = start_strip_resize(&mut f, false);
    let original = f.manager.strip_offset();
    f.manager
        .pointer_motion(&mut f.comp.state, (1279.0, pos.y).into(), 22);
    for _ in 0..40 {
        assert!(!f.manager.step_strip_view_with_pointer_dt(0.0, 0.02));
        assert_eq!(f.manager.strip_offset(), original);
    }
    assert!(f.manager.cancel_strip_pointer(&mut f.comp.state));
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 23);
    f.manager.set_scroll(&mut f.comp.state, false);
    let id_a = f.id_a;
    let pos = start_strip_drag(&mut f, id_a);
    f.manager
        .pointer_motion(&mut f.comp.state, (1279.0, pos.y).into(), 24);
    for _ in 0..40 {
        assert!(!f.manager.step_strip_view_with_pointer_dt(0.0, 0.02));
        assert_eq!(f.manager.strip_offset(), 0.0);
    }
    assert!(
        f.manager.grab_active(),
        "existing floating grab remains live"
    );
}

#[test]
fn strip_edge_full_motion_preserves_inflight_new_modal_family_and_fractional_spring() {
    strip_edge_family_world_invariant(false);
}

#[test]
fn strip_edge_fractional_admission_and_live_map_keep_world_targets_stable() {
    strip_edge_family_world_invariant(true);
}

fn start_fractional_strip_drag(f: &mut ThreeFixture, owner: u64) -> Point<f64, Logical> {
    // Gamma maps last and entering scroll mode follows it to the far edge.
    // Focus A to return to zero, then B which fits without moving that view.
    // A real smooth-axis input creates the fractional initial view; the actual
    // button focus path must preserve it when it selects B again.
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    f.manager.focus(&mut f.comp.state, Some(owner));
    f.manager.set_motion_allowed(false);
    f.manager.step_strip_view(0.0);
    assert_eq!(f.manager.strip_offset(), 0.0);
    f.manager.scroll_strip_view(&mut f.comp.state, 0.7);
    f.manager.step_strip_view(0.0);
    assert!((f.manager.strip_offset() - 0.7).abs() < 1e-8);
    let drawn = strip_drawn_geometry(&f.manager, owner).unwrap();
    let pos: Point<f64, Logical> =
        (f64::from(drawn.loc.x + 60), f64::from(drawn.loc.y + 25)).into();
    f.manager.pointer_motion(&mut f.comp.state, pos, 10);
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 11);
    assert!(f.manager.grab_active());
    assert!((f.manager.strip_offset() - 0.7).abs() < 1e-8);
    pos
}

fn strip_edge_family_world_invariant(fractional_admission: bool) {
    use tuna_compositor::animation::ColumnSpring;

    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    let owner = if fractional_admission { f.id_b } else { f.id_a };
    let pos = if fractional_admission {
        start_fractional_strip_drag(&mut f, owner)
    } else {
        start_strip_drag(&mut f, owner)
    };
    // The old helper settles only admission geometry. The entire mapping and
    // edge phase below uses actual full-motion column springs.
    f.manager.set_motion_allowed(true);
    let original_offset = f.manager.strip_offset();
    let original_rectangles = [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap());
    let mut c_before_map = strip_drawn_geometry(&f.manager, f.id_c).unwrap();
    c_before_map.loc.x += original_offset.round() as i32;
    let (parent_client, parent_queue) = if fractional_admission {
        (&f.client_b, &f.queue_b)
    } else {
        (&f.client_a, &f.queue_a)
    };
    let qh = parent_queue.handle();
    let surface = parent_client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let xdg = parent_client
        .xdg_base
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, ());
    let top = xdg.get_toplevel(&qh, ());
    top.set_title("full-motion-live-strip-modal".into());
    top.set_parent(parent_client.toplevel.as_ref());
    let dialog = parent_client
        .dialogs
        .as_ref()
        .unwrap()
        .get_xdg_dialog(&top, &qh, ());
    dialog.set_modal();
    surface.commit();
    sync_three(&mut f);
    f.manager.reconcile(&mut f.comp.state);
    let child = f
        .manager
        .model()
        .windows()
        .find(|window| window.title == "full-motion-live-strip-modal")
        .unwrap()
        .id;
    assert!(f.manager.grab_active());
    // The modal floats: it takes no column and moves no neighbor.
    assert_eq!(f.manager.window_layout(child), Some(WindowLayout::Floating));
    assert_eq!(
        [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap()),
        original_rectangles
    );
    // An ordinary window mapping now does add a column.
    let (live_conn, mut live_queue, mut live_client) = connect(&mut f.comp);
    map_toplevel(
        &mut f.comp,
        &live_conn,
        &mut live_queue,
        &mut live_client,
        "full-motion-live-column",
    );
    f.manager.reconcile(&mut f.comp.state);
    let column = f
        .manager
        .model()
        .windows()
        .find(|window| window.title == "full-motion-live-column")
        .unwrap()
        .id;
    let mut c_target = f.manager.geometry(f.id_c).unwrap();
    c_target.loc.x += original_offset.round() as i32;
    assert!(
        c_target.loc.x > c_before_map.loc.x,
        "a new column changes the actual neighbor slot"
    );
    let mut retained = ColumnSpring::new(c_before_map, c_target);
    assert!(f.manager.step_strip_view_with_pointer_dt(0.005, 0.02));
    retained.step(0.005, true);
    assert_eq!(strip_drawn_geometry(&f.manager, f.id_c).unwrap(), {
        let mut drawn = retained.value();
        drawn.loc.x -= original_offset.round() as i32;
        drawn
    });
    assert_ne!(
        retained.value(),
        c_target,
        "a real column spring must be in flight before edge scrolling"
    );
    f.manager
        .pointer_motion(&mut f.comp.state, (1278.25, pos.y).into(), 12);
    let parent_anchor = strip_drawn_geometry(&f.manager, owner).unwrap();
    let child_anchor = strip_drawn_geometry(&f.manager, child).unwrap();
    let animation_dt = 0.003;
    let pointer_dt = 0.013;
    // Ignore pre-drag idle time, while the independent spring still advances.
    assert!(f
        .manager
        .step_strip_view_with_pointer_dt(animation_dt, pointer_dt));
    retained.step(animation_dt, true);
    assert_eq!(strip_drawn_geometry(&f.manager, f.id_c).unwrap(), {
        let mut drawn = retained.value();
        drawn.loc.x -= original_offset.round() as i32;
        drawn
    });
    let mut saw_scrolling_inflight = false;
    let mut saw_fractional_view = false;
    let mut kept_neighbor = None;
    for frame in 0..64 {
        if fractional_admission && frame == 18 {
            let offset = f.manager.strip_offset();
            assert!((0.1..0.4).contains(&(offset - offset.floor())));
            let (conn, mut queue, mut client) = connect(&mut f.comp);
            map_toplevel(
                &mut f.comp,
                &conn,
                &mut queue,
                &mut client,
                "fractional-edge-live-neighbor",
            );
            f.manager.reconcile(&mut f.comp.state);
            let mapped = f
                .manager
                .model()
                .windows()
                .find(|window| window.title == "fractional-edge-live-neighbor")
                .unwrap()
                .id;
            // A new real column adds its configured width and one gap. Pin
            // this legitimate topology change ONCE, not from C's world value.
            c_target.loc.x += f.manager.geometry(mapped).unwrap().size.w + 16;
            retained.retarget(c_target);
            kept_neighbor = Some((conn, queue, client));
        }
        assert!(f
            .manager
            .step_strip_view_with_pointer_dt(animation_dt, pointer_dt));
        let offset = f.manager.strip_view();
        assert_eq!(
            offset,
            f.manager.strip_offset(),
            "direct viewport, independent spring"
        );
        // The world target is pinned before scrolling. A fractional view must
        // not retarget it by a pixel; the oracle never repeats that calculation.
        let mut observed_world = f.manager.geometry(f.id_c).unwrap();
        observed_world.loc.x += offset.round() as i32;
        assert_eq!(observed_world, c_target);
        retained.step(animation_dt, true);
        let mut expected = retained.value();
        expected.loc.x -= offset.round() as i32;
        let actual = strip_drawn_geometry(&f.manager, f.id_c).unwrap();
        assert_eq!(
            actual, expected,
            "edge viewport movement must not reset column spring position/velocity"
        );
        if offset > original_offset && retained.value() != c_target {
            saw_scrolling_inflight = true;
            assert_ne!(actual, f.manager.geometry(f.id_c).unwrap());
        }
        saw_fractional_view |= offset > original_offset && (offset - offset.round()).abs() > 0.01;
        assert_eq!(
            strip_drawn_geometry(&f.manager, owner).unwrap(),
            parent_anchor
        );
        assert_eq!(
            strip_drawn_geometry(&f.manager, child).unwrap(),
            child_anchor
        );
        let order: Vec<_> = f
            .manager
            .render_entries()
            .into_iter()
            .map(|entry| entry.0)
            .collect();
        assert_eq!(&order[order.len() - 2..], &[owner, child]);
    }
    assert!(saw_scrolling_inflight && saw_fractional_view);
    // Actual elapsed pointer time is not slowed to the spring interval.
    let expected_offset = original_offset + (64.0 * pointer_dt - 0.1) * 50.0 * 0.825;
    assert!((f.manager.strip_offset() - expected_offset).abs() < 1e-8);
    assert!(f.manager.cancel_strip_pointer(&mut f.comp.state));
    assert_eq!(f.manager.strip_view(), original_offset);
    assert_eq!(f.manager.strip_offset(), original_offset);
    let restored = [f.id_a, f.id_b, f.id_c].map(|id| f.manager.geometry(id).unwrap());
    // New columns legitimately change C's slot; original A/B rectangles return
    // exactly to their admitted fractional-layout convention on cancel.
    if fractional_admission {
        assert_eq!(&restored[..2], &original_rectangles[..2]);
    } else {
        // The new window legitimately inserts after A and moves B's slot.
        assert_eq!(restored[0], original_rectangles[0]);
        let mut b_after_map = original_rectangles[1];
        b_after_map.loc.x += f.manager.geometry(column).unwrap().size.w + 16;
        assert_eq!(restored[1], b_after_map);
    }
    let mut c_after_map = c_target;
    c_after_map.loc.x -= original_offset.round() as i32;
    assert_eq!(restored[2], c_after_map);
    assert!(f.manager.geometry(child).is_some());
    assert!(f.manager.tile_preview(&f.comp.state).is_none());
    let _keep = (surface, xdg, top, dialog, kept_neighbor);
    let _column = (live_conn, live_queue, live_client);
}

#[test]
fn strip_edge_full_motion_actual_pointer_cadence_is_independent_of_spring_slowdown() {
    let run = |animation_dt: f64| {
        let mut f = three_windows();
        f.manager.set_scroll(&mut f.comp.state, true);
        let id_a = f.id_a;
        let pos = start_strip_drag(&mut f, id_a);
        f.manager.set_motion_allowed(true);
        f.manager
            .pointer_motion(&mut f.comp.state, (1278.25, pos.y).into(), 12);
        let actor = strip_drawn_geometry(&f.manager, f.id_a).unwrap();
        f.manager
            .step_strip_view_with_pointer_dt(animation_dt, 0.013);
        for _ in 0..64 {
            assert!(f
                .manager
                .step_strip_view_with_pointer_dt(animation_dt, 0.013));
            assert_eq!(strip_drawn_geometry(&f.manager, f.id_a).unwrap(), actor);
        }
        let observed = f.manager.strip_offset();
        let expected = (64.0 * 0.013 - 0.1) * 50.0 * 0.825;
        assert!((observed - expected).abs() < 1e-8);
        assert!(f.manager.cancel_strip_pointer(&mut f.comp.state));
        assert_eq!(f.manager.strip_offset(), 0.0);
        observed
    };
    let slow = run(0.003);
    let normal = run(0.013);
    assert!((slow - normal).abs() < 1e-8);
}

#[test]
fn strip_edge_fractional_matching_release_returns_to_ordinary_layout_convention() {
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    let owner = f.id_b;
    let pos = start_fractional_strip_drag(&mut f, owner);
    f.manager.set_motion_allowed(true);
    let mut c_world = strip_drawn_geometry(&f.manager, f.id_c).unwrap();
    c_world.loc.x += f.manager.strip_view().round() as i32;
    f.manager
        .pointer_motion(&mut f.comp.state, (1278.25, pos.y).into(), 12);
    let anchor = strip_drawn_geometry(&f.manager, owner).unwrap();
    for _ in 0..2000 {
        let demand = f.manager.step_strip_view_with_pointer_dt(0.016, 0.02);
        let mut observed_world = f.manager.geometry(f.id_c).unwrap();
        observed_world.loc.x += f.manager.strip_view().round() as i32;
        assert_eq!(observed_world, c_world);
        assert_eq!(strip_drawn_geometry(&f.manager, owner).unwrap(), anchor);
        if !demand {
            break;
        }
    }
    assert!(!f.manager.strip_animating());
    let c = strip_drawn_geometry(&f.manager, f.id_c).unwrap();
    assert!(c.loc.x >= 0 && c.loc.x + c.size.w <= 1280);
    let (_, bar) = f.manager.tile_preview(&f.comp.state).unwrap();
    assert_eq!(bar.loc.x, (c.loc.x + c.size.w + 16).min(1280 - 150));
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 13);
    assert!(!f.manager.grab_active());
    assert!(f.manager.geometry(f.id_a).unwrap().loc.x < f.manager.geometry(f.id_c).unwrap().loc.x);
    assert!(f.manager.geometry(f.id_c).unwrap().loc.x < f.manager.geometry(owner).unwrap().loc.x);
    // Drop ends the admission-biased convention. Observe the original non-grab
    // column layout after its genuine normal-motion spring has finished.
    for _ in 0..1000 {
        if !f.manager.step_strip_view_with_pointer_dt(0.016, 0.016) {
            break;
        }
    }
    assert!(!f.manager.strip_animating());
    let last = f.manager.geometry(owner).unwrap();
    assert_eq!(last.loc.x + last.size.w, 1280 - 16);
    assert_eq!(strip_drawn_geometry(&f.manager, owner).unwrap(), last);
    assert!(f.manager.tile_preview(&f.comp.state).is_none());
}

fn release_grab(action: u32, mods: u32, flags: u32) -> tuna_shell_control::AcceleratorGrab {
    tuna_shell_control::AcceleratorGrab {
        accelerator: tuna_shell_control::Accelerator {
            action,
            keysym: u32::from(b'r'),
            mods,
            modes: tuna_shell_control::MODE_NORMAL,
        },
        flags,
    }
}

#[test]
fn accelerator_release_keeps_original_press_after_modifiers_are_lifted() {
    use tuna_shell_control::{GRAB_TRIGGER_RELEASE, MODE_NORMAL, MOD_CTRL};
    let mut f = two_windows();
    f.manager
        .set_accelerator_grabs(vec![release_grab(31, MOD_CTRL, GRAB_TRIGGER_RELEASE)]);
    press(&mut f.manager, &mut f.comp, 29); // actual evdev left Control
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(
        f.manager.take_accelerators_fired(),
        [(31, 5000, MODE_NORMAL)]
    );
    assert!(f.manager.take_accelerators_released().is_empty());
    release(&mut f.manager, &mut f.comp, 29);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(
        f.manager.take_accelerators_released(),
        [(31, 5001, MODE_NORMAL)]
    );
    assert_eq!(f.comp.state.pressed_key_count(), 0);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert!(f.manager.take_accelerators_released().is_empty());
}

#[test]
fn removed_recreated_and_lock_invalidated_grabs_cannot_receive_old_release() {
    use tuna_shell_control::GRAB_TRIGGER_RELEASE;
    for invalidate in [0, 1, 2] {
        let mut f = two_windows();
        let grab = release_grab(32, 0, GRAB_TRIGGER_RELEASE);
        f.manager.set_accelerator_grabs(vec![grab]);
        press(&mut f.manager, &mut f.comp, R_KEYCODE);
        assert_eq!(f.manager.take_accelerators_fired().len(), 1);
        match invalidate {
            0 => f.manager.set_accelerator_grabs(vec![]),
            1 => {
                f.manager.set_accelerator_grabs(vec![]);
                f.manager.set_accelerator_grabs(vec![grab]);
            }
            _ => f.manager.invalidate_held_accelerators(),
        }
        release(&mut f.manager, &mut f.comp, R_KEYCODE);
        assert!(f.manager.take_accelerators_released().is_empty());
        assert_eq!(f.comp.state.pressed_key_count(), 0);
    }
}

#[test]
fn unchanged_atomic_grab_retains_release_and_ignore_repeat_does_not_duplicate() {
    use tuna_shell_control::{GRAB_IGNORE_AUTOREPEAT, GRAB_TRIGGER_RELEASE, MODE_NORMAL};
    let mut f = two_windows();
    let grab = release_grab(33, 0, GRAB_TRIGGER_RELEASE | GRAB_IGNORE_AUTOREPEAT);
    f.manager.set_accelerator_grabs(vec![grab]);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(
        f.manager.take_accelerators_fired(),
        [(33, 5000, MODE_NORMAL)]
    );
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert!(f.manager.take_accelerators_fired().is_empty());
    // An unrelated full-list update must not cancel this original live grab.
    let mut another = release_grab(34, 0, 0);
    another.accelerator.keysym = u32::from(b't');
    f.manager.set_accelerator_grabs(vec![another, grab]);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(
        f.manager.take_accelerators_released(),
        [(33, 5001, MODE_NORMAL)]
    );
    assert_eq!(f.comp.state.pressed_key_count(), 0);
}

#[test]
fn legacy_grabs_remain_press_only_and_unsupported_flags_do_not_install() {
    let mut f = two_windows();
    f.manager
        .set_accelerators(vec![release_grab(35, 0, 0).accelerator]);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(f.manager.take_accelerators_fired().len(), 1);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert!(f.manager.take_accelerators_released().is_empty());
    f.manager
        .set_accelerator_grabs(vec![release_grab(36, 0, 1 << 3)]);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert!(f.manager.take_accelerators_fired().is_empty());
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(f.comp.state.pressed_key_count(), 0);
}

#[test]
fn lock_then_unlock_before_keyup_drops_old_release_but_clears_physical_key() {
    use tuna_shell_control::{GRAB_TRIGGER_RELEASE, MODE_NORMAL};
    let mut f = two_windows();
    f.manager
        .set_accelerator_grabs(vec![release_grab(37, 0, GRAB_TRIGGER_RELEASE)]);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(
        f.manager.take_accelerators_fired(),
        [(37, 5000, MODE_NORMAL)]
    );
    assert_eq!(f.comp.state.pressed_key_count(), 1);
    f.manager.invalidate_held_accelerators(); // the engage_lock boundary
    f.comp.state.set_shortcut_inhibition_locked(true);
    f.comp.state.set_shortcut_inhibition_locked(false); // unlocked normal input
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(f.comp.state.pressed_key_count(), 0);
    assert!(f.manager.take_accelerators_fired().is_empty());
    assert!(f.manager.take_accelerators_released().is_empty());
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(
        f.manager.take_accelerators_fired(),
        [(37, 5000, MODE_NORMAL)]
    );
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    assert_eq!(
        f.manager.take_accelerators_released(),
        [(37, 5001, MODE_NORMAL)]
    );
}

/// `workspaces-only-on-primary` (mutter 51 `should_be_on_all_workspaces`
/// and `meta_window_on_all_workspaces_changed`): a window on a secondary
/// output shows on every workspace; brought back to the primary, or with
/// the preference turned off, it lands on the active workspace.
#[test]
fn secondary_output_windows_are_sticky_and_unstick_onto_the_active_workspace() {
    let mut f = two_windows();
    f.comp.state.add_output("primary", None, 1280, 800);
    f.comp.state.add_output("secondary", None, 1280, 800);
    f.manager.reconcile(&mut f.comp.state);
    let beta = f.manager.geometry(f.id_b).unwrap();
    assert!(f.manager.move_window(f.id_b, 1380 - beta.loc.x, 0));
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.model().window(f.id_b).unwrap().on_all_workspaces);
    assert!(!f.manager.model().window(f.id_a).unwrap().on_all_workspaces);
    assert!(f.manager.switch_relative(&mut f.comp.state, 1));
    assert_eq!(
        f.manager.visible_windows().len(),
        1,
        "only the secondary-output window follows to the next workspace"
    );
    let active = f.manager.model().active_workspace();
    assert_ne!(active, 0);
    // Dragged back onto the primary: on the workspace now in view.
    assert!(f.manager.move_window(f.id_b, -1200, 0));
    f.manager.reconcile(&mut f.comp.state);
    let entry = f.manager.model().window(f.id_b).unwrap();
    assert!(!entry.on_all_workspaces);
    assert_eq!(entry.workspace, active);
    // Back on the secondary, then the preference off: the same landing.
    assert!(f.manager.move_window(f.id_b, 1200, 0));
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.model().window(f.id_b).unwrap().on_all_workspaces);
    assert!(f.manager.switch_relative(&mut f.comp.state, -1));
    let home = f.manager.model().active_workspace();
    f.manager.apply_workspace_policy(
        &mut f.comp.state,
        tuna_shell_control::WorkspacePolicy {
            only_on_primary: false,
            ..Default::default()
        },
    );
    let entry = f.manager.model().window(f.id_b).unwrap();
    assert!(!entry.on_all_workspaces);
    assert_eq!(entry.workspace, home);
    assert_eq!(f.manager.model().window(f.id_a).unwrap().workspace, home);
}

/// Per-monitor slide distance and output clipping (`workspaces-only-on-primary`
/// false vs true; GNOME 51 `workspaceAnimation.js:17-24,201-212,275-300,410-423`).
#[test]
fn primary_only_leaves_secondary_unshifted_and_every_output_slides_each_by_its_own_width() {
    let mut f = two_windows();
    f.comp.state.add_output("primary", None, 1280, 800);
    f.comp.state.add_output("secondary", None, 800, 600);
    f.manager.reconcile(&mut f.comp.state);
    let beta = f.manager.geometry(f.id_b).unwrap();
    assert!(f.manager.move_window(f.id_b, 1380 - beta.loc.x, 0));
    f.manager.reconcile(&mut f.comp.state);

    let t0 = std::time::Duration::from_secs(10);
    let half = t0 + std::time::Duration::from_millis(125);
    let on = tuna_shell_control::MotionPolicy::default();

    // Primary-only: secondary stays at dx 0 and neither output clips.
    let active = f.manager.model().active_workspace();
    let workspaces = f.manager.model().workspaces().to_vec();
    f.manager
        .workspace_slide_mut()
        .observe(active, &workspaces, 1280, on, false, t0);
    assert!(f.manager.switch_relative(&mut f.comp.state, 1));
    let active = f.manager.model().active_workspace();
    let workspaces = f.manager.model().workspaces().to_vec();
    f.manager
        .workspace_slide_mut()
        .observe(active, &workspaces, 1280, on, false, t0);
    assert!(f.manager.workspace_slide_mut().step(half));
    let expected_primary = -(0.875 * f64::from(1280 + 100)).round() as i32;
    assert_eq!(f.manager.slide_dx(f.id_a), expected_primary);
    assert_eq!(f.manager.slide_dx(f.id_b), 0);
    assert_eq!(f.manager.slide_output_rect(f.id_a), None);
    assert_eq!(f.manager.slide_output_rect(f.id_b), None);
    assert!(!f
        .manager
        .workspace_slide_mut()
        .step(t0 + std::time::Duration::from_millis(250)));

    // Switch back to workspace 0 before testing every-output.
    assert!(f.manager.switch_relative(&mut f.comp.state, -1));
    let active = f.manager.model().active_workspace();
    let workspaces = f.manager.model().workspaces().to_vec();
    let t1 = std::time::Duration::from_secs(20);
    f.manager
        .workspace_slide_mut()
        .observe(active, &workspaces, 1280, on, false, t1);
    assert!(!f
        .manager
        .workspace_slide_mut()
        .step(t1 + std::time::Duration::from_millis(250)));

    // Every output: each window slides by its own output's width + 100 and clips to it.
    f.manager.apply_workspace_policy(
        &mut f.comp.state,
        tuna_shell_control::WorkspacePolicy {
            only_on_primary: false,
            ..Default::default()
        },
    );
    assert!(f.manager.switch_relative(&mut f.comp.state, 1));
    let active = f.manager.model().active_workspace();
    let workspaces = f.manager.model().workspaces().to_vec();
    let t2 = std::time::Duration::from_secs(30);
    let half2 = t2 + std::time::Duration::from_millis(125);
    f.manager
        .workspace_slide_mut()
        .observe(active, &workspaces, 1280, on, false, t2);
    assert!(f.manager.workspace_slide_mut().step(half2));
    let expected_secondary = -(0.875 * f64::from(800 + 100)).round() as i32;
    assert_eq!(f.manager.slide_dx(f.id_a), expected_primary);
    assert_eq!(f.manager.slide_dx(f.id_b), expected_secondary);
    assert_ne!(f.manager.slide_dx(f.id_a), f.manager.slide_dx(f.id_b));
    assert_eq!(
        f.manager.slide_output_rect(f.id_a),
        Some(smithay::utils::Rectangle::new(
            (0, 0).into(),
            (1280, 800).into()
        ))
    );
    assert_eq!(
        f.manager.slide_output_rect(f.id_b),
        Some(smithay::utils::Rectangle::new(
            (1280, 0).into(),
            (800, 600).into()
        ))
    );

    // Reduced motion / fade-only keeps dx == 0 on every output.
    let fade = tuna_shell_control::MotionPolicy {
        level: tuna_shell_control::motion::MotionLevel::FadeOnly,
        ..Default::default()
    };
    let t3 = std::time::Duration::from_secs(40);
    let half3 = t3 + std::time::Duration::from_millis(125);
    f.manager
        .workspace_slide_mut()
        .observe(active, &workspaces, 1280, fade, false, t3);
    assert!(f.manager.switch_relative(&mut f.comp.state, -1));
    let active = f.manager.model().active_workspace();
    let workspaces = f.manager.model().workspaces().to_vec();
    f.manager
        .workspace_slide_mut()
        .observe(active, &workspaces, 1280, fade, false, t3);
    assert!(f.manager.workspace_slide_mut().step(half3));
    assert_eq!(f.manager.slide_dx(f.id_a), 0);
    assert_eq!(f.manager.slide_dx(f.id_b), 0);
}

/// Under a right-to-left text direction GNOME lays the workspaces out
/// right to left (workspaceAnimation.js:287-317 at 51.0), so the strip
/// slides the other way and still follows the fingers.
#[test]
fn right_to_left_mirrors_the_workspace_strip_under_a_held_swipe() {
    let t0 = std::time::Duration::from_secs(10);
    let on = tuna_shell_control::MotionPolicy::default();
    let mut f = two_windows();
    f.comp.state.add_output("primary", None, 1280, 800);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.switch_relative(&mut f.comp.state, 1));
    assert!(f.manager.switch_relative(&mut f.comp.state, -1));
    let active = f.manager.model().active_workspace();
    // A quarter of a workspace towards the next one.
    let quarter = (0.25 * f64::from(1280 + 100)) as i32;
    for (rtl, expected) in [(false, -quarter), (true, quarter), (false, -quarter)] {
        f.manager.set_window_placement(false, rtl);
        let slide = f.manager.workspace_slide_mut();
        slide.begin_swipe(active, &[active, active + 1], 1280, on, 0, t0);
        slide.update_swipe(-100.0, 10);
        assert!(slide.step(t0));
        assert_eq!(f.manager.slide_dx(f.id_a), expected, "rtl {rtl}");
        let home = f.manager.geometry(f.id_a).unwrap();
        let drawn = f
            .manager
            .render_entries()
            .into_iter()
            .find(|(id, ..)| *id == f.id_a)
            .unwrap()
            .2;
        assert_eq!(drawn.loc.x - home.loc.x, expected, "drawn, rtl {rtl}");
        // Settle the strip before the next swipe.
        f.manager
            .workspace_slide_mut()
            .observe(active, &[active, active + 1], 1280, on, true, t0);
    }
}

/// The lock takes the keyboard as it engages, not at the first key: an
/// application behind the lock gets wl_keyboard.leave at once, and with
/// no lock surface up nobody holds focus. Unlock hands the keyboard back
/// to the focused window without a click, as GNOME does (#729).
#[test]
fn lock_takes_the_keyboard_at_once_and_unlock_hands_it_back() {
    let mut f = two_windows();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    let leaves = f.client_a.keyboard_leaves;
    f.client_a.keyboard_enters.clear();
    f.client_b.keyboard_enters.clear();

    // Locked with no lock surface: the window loses the keyboard now.
    f.manager.hold_lock_focus(&mut f.comp.state, None);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(f.client_a.keyboard_leaves, leaves + 1, "leave at lock time");
    // The lock surface (beta's surface stands in) takes it once up,
    // and holding it again is no new enter.
    let lock_surface = f.manager.surface_of(f.id_b).unwrap();
    for _ in 0..2 {
        f.manager
            .hold_lock_focus(&mut f.comp.state, Some(&lock_surface));
    }
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(f.client_b.keyboard_enters.len(), 1);
    assert_eq!(
        f.manager.model().focused(),
        Some(f.id_a),
        "the lock does not change the window the session returns to"
    );

    // Unlock: the focused window gets the keyboard back without a click.
    f.manager.unlock_input(&mut f.comp.state);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(f.client_a.keyboard_enters.len(), 1);
    assert!(f.client_a.keys.is_empty() && f.client_b.keys.is_empty());
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert_eq!(f.client_a.keys, [(R_KEYCODE, true), (R_KEYCODE, false)]);
    assert!(f.client_b.keys.is_empty());
}

/// Mutter's alive checks and gnome-shell's close dialog (#1035), driven by
/// real xdg clients: a hung client keeps its pings unanswered.
mod unresponsive_windows {
    use super::*;
    use std::time::{Duration, Instant};
    use tuna_shell_control::{CloseDialogResponse, Message};

    /// Deliver a client's pongs: the first sync reads the pings, the
    /// second flushes the pongs they produced ahead of its own request.
    fn answer_pings(
        comp: &mut TestCompositor,
        conn: &Connection,
        queue: &mut EventQueue<Client>,
        client: &mut Client,
    ) {
        sync_client(comp, conn, queue, client);
        sync_client(comp, conn, queue, client);
    }

    /// The one `ShowCloseDialog` drained, as `(window, x, y, w, h)`.
    fn shown(manager: &mut WindowManager) -> (u64, i32, i32, i32, i32) {
        match manager.take_close_dialogs().as_slice() {
            [Message::ShowCloseDialog {
                window,
                x,
                y,
                width,
                height,
                ..
            }] => (*window, *x, *y, *width, *height),
            other => panic!("expected one ShowCloseDialog, got {other:?}"),
        }
    }

    #[test]
    fn unanswered_ping_shows_the_close_dialog_until_a_late_pong() {
        let mut f = two_windows();
        f.manager.set_check_alive_timeout(5000);
        f.client_a.frozen = true;
        let start = Instant::now();
        // meta_window_activate_full ends with meta_window_check_alive.
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
        let timeout = Instant::now() + Duration::from_millis(5000);
        answer_pings(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        assert_eq!(f.client_a.pings.len(), 1);

        // Within check-alive-timeout nothing is reported.
        let early = start + Duration::from_millis(4000);
        f.manager.run_alive_checks(&mut f.comp.state, early, false);
        assert!(f.manager.take_close_dialogs().is_empty());
        assert!(f.manager.is_alive(f.id_a));

        // meta_display_ping_timeout: not alive, the dialog over the window.
        f.manager
            .run_alive_checks(&mut f.comp.state, timeout, false);
        assert!(!f.manager.is_alive(f.id_a));
        let (window, x, y, width, height) = shown(&mut f.manager);
        assert_eq!((window, width, height), (f.id_a, 800, 600));

        // The dialog follows its window.
        assert!(f.manager.move_window(f.id_a, 30, 40));
        f.manager
            .run_alive_checks(&mut f.comp.state, timeout, false);
        assert_eq!(shown(&mut f.manager), (f.id_a, x + 30, y + 40, 800, 600));

        // Wait hides it; a stale second answer does nothing.
        assert!(f
            .manager
            .close_dialog_response(f.id_a, CloseDialogResponse::Wait));
        assert_eq!(
            f.manager.take_close_dialogs(),
            [Message::HideCloseDialog { window: f.id_a }]
        );
        assert!(!f
            .manager
            .close_dialog_response(f.id_a, CloseDialogResponse::Wait));
        // Still hung check-alive-timeout later: shown again.
        let rearmed = Instant::now() + Duration::from_millis(5000);
        f.manager
            .run_alive_checks(&mut f.comp.state, rearmed, false);
        assert_eq!(shown(&mut f.manager).0, f.id_a);

        // The late pong (to the ping that timed out) dismisses it.
        let serial = f.client_a.pings[0];
        f.client_a.xdg_base.as_ref().unwrap().pong(serial);
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        f.manager
            .run_alive_checks(&mut f.comp.state, rearmed, false);
        assert_eq!(
            f.manager.take_close_dialogs(),
            [Message::HideCloseDialog { window: f.id_a }]
        );
        assert!(f.manager.is_alive(f.id_a));
        // One outstanding ping per client: no second ping reached it.
        assert_eq!(f.client_a.pings.len(), 1);
    }

    #[test]
    fn answering_window_is_never_reported() {
        let mut f = two_windows();
        // Motion over beta (events.c) and its activation both check it;
        // the second finds the first ping still out.
        f.manager.pointer_motion(&mut f.comp.state, beta_only(), 0);
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
        answer_pings(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
        assert_eq!(f.client_b.pings.len(), 1);
        let later = Instant::now() + Duration::from_secs(60);
        f.manager.run_alive_checks(&mut f.comp.state, later, false);
        assert!(f.manager.take_close_dialogs().is_empty());
        assert!(f.manager.is_alive(f.id_b));
        // Answered: the next activation pings again, and is answered too.
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
        answer_pings(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
        assert_eq!(f.client_b.pings.len(), 2);
        let later = Instant::now() + Duration::from_secs(60);
        f.manager.run_alive_checks(&mut f.comp.state, later, false);
        assert!(f.manager.take_close_dialogs().is_empty());
        assert!(f.manager.is_alive(f.id_b));
    }

    #[test]
    fn force_quit_disconnects_the_unresponsive_client() {
        let mut f = two_windows();
        f.client_a.frozen = true;
        // meta_window_delete: a close request checks the window too.
        assert!(f.manager.close_window(f.id_a));
        let timeout = Instant::now() + Duration::from_millis(5000);
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        assert!(f.client_a.close_requested);
        assert_eq!(f.client_a.pings.len(), 1);
        f.manager
            .run_alive_checks(&mut f.comp.state, timeout, false);
        assert_eq!(shown(&mut f.manager).0, f.id_a);

        assert!(f
            .manager
            .close_dialog_response(f.id_a, CloseDialogResponse::ForceClose));
        assert_eq!(
            f.manager.take_close_dialogs(),
            [Message::HideCloseDialog { window: f.id_a }]
        );
        // The client runs in this process, which is never SIGKILLed:
        // meta_window_wayland_kill's protocol error disconnects it.
        let mut error = None;
        for _ in 0..PUMP_ROUNDS {
            let _ = f.queue_a.flush();
            f.comp.pump();
            if let Some(guard) = f.queue_a.prepare_read() {
                let _ = guard.read();
            }
            let _ = f.queue_a.dispatch_pending(&mut f.client_a);
            error = f.conn_a.protocol_error();
            if error.is_some() {
                break;
            }
        }
        let error = error.expect("the hung client is disconnected");
        assert_eq!(error.code, 2, "WL_DISPLAY_ERROR_NO_MEMORY");
        assert_eq!(error.object_interface, "wl_surface");
        // A real client exits on a fatal protocol error; this in-process
        // one stands in by closing its socket. The backend tears a killed
        // client's objects down only when its socket next wakes the
        // dispatch (as the disconnect tests above), so pump twice.
        drop((f.conn_a, f.queue_a, f.client_a));
        f.comp.pump();
        f.comp.pump();
        f.manager.reconcile(&mut f.comp.state);
        assert!(f.manager.model().window(f.id_a).is_none());
        assert!(f.manager.model().window(f.id_b).is_some());
        f.manager
            .run_alive_checks(&mut f.comp.state, Instant::now(), false);
        assert!(f.manager.take_close_dialogs().is_empty());
    }

    /// The shell's dialog surface for one window.
    struct ShellDialog {
        conn: Connection,
        queue: EventQueue<Client>,
        client: Client,
        surface: WlSurface,
        layer: ZwlrLayerSurfaceV1,
    }

    impl ShellDialog {
        /// Map it as the GTK shell does: over `rect`, on the Top layer,
        /// naming its window, with on-demand keyboard.
        fn map(f: &mut Fixture, window: u64, rect: Rectangle<i32, Logical>) -> Self {
            let (conn, mut queue, mut client) = connect_shell(&mut f.comp);
            let qh = queue.handle();
            let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
            let layer = client.layer_shell.as_ref().unwrap().get_layer_surface(
                &surface,
                None,
                Layer::Top,
                tuna_shell_control::close_dialog_namespace(window),
                &qh,
                (),
            );
            layer.set_size(rect.size.w as u32, rect.size.h as u32);
            layer.set_anchor(Anchor::Top | Anchor::Left);
            layer.set_margin(rect.loc.y, 0, 0, rect.loc.x);
            layer.set_exclusive_zone(-1);
            layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
            surface.commit();
            sync_client(&mut f.comp, &conn, &mut queue, &mut client);
            attach_buffer(&client, &qh, &surface, (rect.size.w, rect.size.h));
            surface.commit();
            sync_client(&mut f.comp, &conn, &mut queue, &mut client);
            f.manager.reconcile(&mut f.comp.state);
            let mut dialog = Self {
                conn,
                queue,
                client,
                surface,
                layer,
            };
            dialog.sync(f);
            dialog
        }

        fn sync(&mut self, f: &mut Fixture) {
            sync_client(&mut f.comp, &self.conn, &mut self.queue, &mut self.client);
        }

        /// What the shell commits as the dialog starts to fade out.
        fn leave(&mut self, f: &mut Fixture) {
            let qh = self.queue.handle();
            let nowhere = self
                .client
                .compositor
                .as_ref()
                .unwrap()
                .create_region(&qh, ());
            self.surface.set_input_region(Some(&nowhere));
            self.layer
                .set_keyboard_interactivity(KeyboardInteractivity::None);
            self.surface.commit();
            self.sync(f);
            f.manager.reconcile(&mut f.comp.state);
        }

        fn unmap(mut self, f: &mut Fixture) {
            self.layer.destroy();
            self.surface.destroy();
            self.sync(f);
            f.manager.reconcile(&mut f.comp.state);
        }
    }

    fn sync_windows(f: &mut Fixture) {
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    }

    fn click(f: &mut Fixture, pos: Point<f64, Logical>) {
        f.manager.pointer_motion(&mut f.comp.state, pos, 6000);
        for (pressed, time) in [(true, 6001), (false, 6002)] {
            f.manager
                .pointer_button(&mut f.comp.state, BTN_LEFT, pressed, time);
        }
    }

    /// In both windows: alpha at (0,0) and beta at (50,50), 800x600 each.
    fn shared_point() -> Point<f64, Logical> {
        (400.0, 300.0).into()
    }

    /// closeDialog.js parents the dialog to the window actor: a window
    /// raised over the hung one covers the dialog and gets the clicks.
    #[test]
    fn a_window_over_the_hung_one_covers_its_close_dialog() {
        let mut f = two_windows();
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
        let (hung, frame) = (f.id_a, f.manager.geometry(f.id_a).unwrap());
        let mut dialog = ShellDialog::map(&mut f, hung, frame);

        // Beta is above alpha: its part of the dialog is beta's.
        click(&mut f, shared_point());
        sync_windows(&mut f);
        dialog.sync(&mut f);
        assert_eq!(f.client_b.pointer_buttons.len(), 2);
        assert!(dialog.client.pointer_buttons.is_empty());
        assert!(f
            .manager
            .touch_lands_on_client(&f.comp.state, shared_point()));

        // Beside beta the dialog takes the click, and its window rises
        // and takes focus with it.
        click(&mut f, alpha_only());
        sync_windows(&mut f);
        dialog.sync(&mut f);
        assert_eq!(dialog.client.pointer_buttons.len(), 2);
        assert_eq!(dialog.client.pointer_local, Some((10.0, 10.0)));
        assert!(f.client_a.pointer_buttons.is_empty());
        assert_eq!(f.manager.model().focused(), Some(f.id_a));
        assert_eq!(top(&f), Some(f.id_a));

        // Now it is above beta.
        click(&mut f, shared_point());
        sync_windows(&mut f);
        dialog.sync(&mut f);
        assert_eq!(dialog.client.pointer_buttons.len(), 4);
        assert_eq!(f.client_b.pointer_buttons.len(), 2);

        // The dialog hides with its window.
        assert!(f.manager.minimize(&mut f.comp.state, hung));
        f.manager.reconcile(&mut f.comp.state);
        click(&mut f, alpha_only());
        dialog.sync(&mut f);
        assert_eq!(dialog.client.pointer_buttons.len(), 4);
    }

    /// closeDialog.js `vfunc_focus`: the dialog has the keyboard whenever
    /// its window has focus, without a click.
    #[test]
    fn the_close_dialog_takes_the_keyboard_with_its_window() {
        let mut f = two_windows();
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
        sync_windows(&mut f);
        let (hung, frame) = (f.id_a, f.manager.geometry(f.id_a).unwrap());
        let key = |f: &mut Fixture, dialog: &mut ShellDialog| {
            press(&mut f.manager, &mut f.comp, KEY_A);
            release(&mut f.manager, &mut f.comp, KEY_A);
            sync_windows(f);
            dialog.sync(f);
            [&f.client_a, &f.client_b, &dialog.client].map(|client| client.keys.len())
        };
        // Shown over the focused window, it takes the keyboard at once.
        let mut dialog = ShellDialog::map(&mut f, hung, frame);
        assert_eq!(key(&mut f, &mut dialog), [0, 0, 2]);
        assert_eq!(f.manager.model().focused(), Some(f.id_a));

        // Focus on another window takes it away; focus back returns it.
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(key(&mut f, &mut dialog), [0, 2, 2]);
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(key(&mut f, &mut dialog), [0, 2, 4]);

        // Unlocking hands it back to the dialog too.
        f.manager.hold_lock_focus(&mut f.comp.state, None);
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(key(&mut f, &mut dialog), [0, 2, 4]);
        f.manager.unlock_input(&mut f.comp.state);
        assert_eq!(key(&mut f, &mut dialog), [0, 2, 6]);

        // Once it hides, its window has the keyboard again.
        dialog.unmap(&mut f);
        press(&mut f.manager, &mut f.comp, KEY_A);
        release(&mut f.manager, &mut f.comp, KEY_A);
        sync_windows(&mut f);
        assert_eq!((f.client_a.keys.len(), f.client_b.keys.len()), (2, 2));
    }

    /// closeDialog.js `vfunc_hide` fades the dialog out: the shell's
    /// surface stays for that, asking for no input, and the keyboard and
    /// the pointer go back to the window beneath at once.
    #[test]
    fn a_close_dialog_on_its_way_out_takes_no_input() {
        let mut f = two_windows();
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
        sync_windows(&mut f);
        let (hung, frame) = (f.id_a, f.manager.geometry(f.id_a).unwrap());
        let mut dialog = ShellDialog::map(&mut f, hung, frame);
        let input = |f: &mut Fixture, dialog: &mut ShellDialog| {
            press(&mut f.manager, &mut f.comp, KEY_A);
            release(&mut f.manager, &mut f.comp, KEY_A);
            click(f, alpha_only());
            sync_windows(f);
            dialog.sync(f);
            [&f.client_a, &dialog.client]
                .map(|client| (client.keys.len(), client.pointer_buttons.len()))
        };
        assert_eq!(input(&mut f, &mut dialog), [(0, 0), (2, 2)]);

        dialog.leave(&mut f);
        assert_eq!(input(&mut f, &mut dialog), [(2, 2), (2, 2)]);
        // Nor does focus coming back to its window give it the keyboard.
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
        f.manager.reconcile(&mut f.comp.state);
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(input(&mut f, &mut dialog), [(4, 4), (2, 2)]);

        // Shown again, the new dialog has both.
        dialog.unmap(&mut f);
        let mut dialog = ShellDialog::map(&mut f, hung, frame);
        assert_eq!(input(&mut f, &mut dialog), [(4, 4), (2, 2)]);
    }

    /// A workspace switch slides the dialog along with its window: the
    /// pointer has it only where it is drawn, and gets it back at the end
    /// without moving.
    #[test]
    fn a_sliding_close_dialog_takes_the_pointer_where_it_is_drawn() {
        let mut f = two_windows();
        f.comp.state.add_output("tuna-0", None, 1280, 800);
        f.manager.reconcile(&mut f.comp.state);
        let (hung, frame) = (f.id_a, f.manager.geometry(f.id_a).unwrap());
        let mut dialog = ShellDialog::map(&mut f, hung, frame);
        let motion = tuna_shell_control::MotionPolicy::default();
        let ms = std::time::Duration::from_millis;
        let observe = |f: &mut Fixture, at| {
            let active = f.manager.model().active_workspace();
            let workspaces = f.manager.model().workspaces().to_vec();
            let slide = f.manager.workspace_slide_mut();
            slide.observe(active, &workspaces, 1280, motion, false, at);
        };
        observe(&mut f, ms(1000));
        assert!(f.manager.switch_relative(&mut f.comp.state, 1));
        observe(&mut f, ms(1000));
        f.manager.workspace_slide_mut().step(ms(2000));
        // Back again: the window comes in from the left.
        assert!(f.manager.switch_relative(&mut f.comp.state, -1));
        observe(&mut f, ms(3000));
        assert!(f.manager.workspace_slide_mut().step(ms(3125)));
        let dx = f.manager.slide_dx(hung);
        assert!((-400..-20).contains(&dx), "{dx}");
        f.manager.reconcile(&mut f.comp.state);

        // Its right edge has not reached this point yet.
        let right = f64::from(frame.loc.x + frame.size.w);
        let pos = Point::from((right - 10.0, f64::from(frame.loc.y) + 10.0));
        f.manager.pointer_motion(&mut f.comp.state, pos, 1);
        dialog.sync(&mut f);
        assert_eq!(dialog.client.pointer_local, None);
        // Where it is, the client hears the point drawn there.
        let drawn = Point::from((pos.x + f64::from(dx), pos.y));
        f.manager.pointer_motion(&mut f.comp.state, drawn, 2);
        dialog.sync(&mut f);
        let edge = f64::from(frame.size.w) - 10.0;
        assert_eq!(dialog.client.pointer_local, Some((edge, 10.0)));
        f.manager.pointer_motion(&mut f.comp.state, pos, 3);

        assert!(!f.manager.workspace_slide_mut().step(ms(4000)));
        f.manager.reconcile(&mut f.comp.state);
        for (pressed, time) in [(true, 4), (false, 5)] {
            f.manager
                .pointer_button(&mut f.comp.state, BTN_LEFT, pressed, time);
        }
        dialog.sync(&mut f);
        assert_eq!(dialog.client.pointer_buttons.len(), 2);
        assert_eq!(dialog.client.pointer_local, Some((edge, 10.0)));
    }

    /// The shell fades an answered dialog out over 150 ms (closeDialog.js
    /// `vfunc_hide`): still mapped, it takes no more input, and its window
    /// has the pointer and the keyboard again.
    #[test]
    fn a_hiding_close_dialog_takes_no_input() {
        let mut f = two_windows();
        f.client_a.frozen = true;
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
        let timeout = Instant::now() + Duration::from_millis(5000);
        sync_windows(&mut f);
        f.manager
            .run_alive_checks(&mut f.comp.state, timeout, false);
        let (hung, ..) = shown(&mut f.manager);
        let frame = f.manager.geometry(hung).unwrap();
        let mut dialog = ShellDialog::map(&mut f, hung, frame);
        let input = |f: &mut Fixture, dialog: &mut ShellDialog| {
            click(f, alpha_only());
            press(&mut f.manager, &mut f.comp, KEY_A);
            release(&mut f.manager, &mut f.comp, KEY_A);
            sync_windows(f);
            dialog.sync(f);
            [&f.client_a, &dialog.client]
                .map(|client| (client.pointer_buttons.len(), client.keys.len()))
        };
        assert_eq!(input(&mut f, &mut dialog), [(0, 0), (2, 2)]);

        assert!(f
            .manager
            .close_dialog_response(hung, CloseDialogResponse::Wait));
        f.manager.take_close_dialogs();
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(input(&mut f, &mut dialog), [(2, 2), (2, 2)]);

        // Still hung after Wait: the dialog shown again takes input again.
        let rearmed = Instant::now() + Duration::from_millis(5000);
        f.manager
            .run_alive_checks(&mut f.comp.state, rearmed, false);
        assert_eq!(shown(&mut f.manager).0, hung);
        dialog.unmap(&mut f);
        let mut dialog = ShellDialog::map(&mut f, hung, frame);
        assert_eq!(input(&mut f, &mut dialog), [(2, 2), (2, 2)]);
    }

    /// A child of the window actor in GNOME, the dialog moves with its
    /// window in the same frame, before the shell hears of the move.
    #[test]
    fn a_close_dialog_moves_with_its_window_at_once() {
        let mut f = two_windows();
        let (hung, frame) = (f.id_a, f.manager.geometry(f.id_a).unwrap());
        assert!(f.manager.focus(&mut f.comp.state, Some(hung)));
        let mut dialog = ShellDialog::map(&mut f, hung, frame);
        assert!(f.manager.move_window(hung, 30, 40));
        f.manager.reconcile(&mut f.comp.state);
        let pos = (frame.loc + Point::from((40, 50))).to_f64();
        f.manager.pointer_motion(&mut f.comp.state, pos, 1);
        dialog.sync(&mut f);
        assert_eq!(dialog.client.pointer_local, Some((10.0, 10.0)));
    }

    /// A dialog that shows over a window without focus leaves the
    /// keyboard where it is.
    #[test]
    fn a_close_dialog_over_an_unfocused_window_takes_no_keyboard() {
        let mut f = two_windows();
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
        sync_windows(&mut f);
        let (hung, frame) = (f.id_a, f.manager.geometry(f.id_a).unwrap());
        let mut dialog = ShellDialog::map(&mut f, hung, frame);
        press(&mut f.manager, &mut f.comp, KEY_A);
        sync_windows(&mut f);
        dialog.sync(&mut f);
        assert_eq!(f.client_b.keys, [(KEY_A, true)]);
        assert!(dialog.client.keys.is_empty());
    }

    #[test]
    fn zero_check_alive_timeout_disables_the_check() {
        let mut f = two_windows();
        f.manager.set_check_alive_timeout(0);
        f.client_a.frozen = true;
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
        f.manager.pointer_motion(&mut f.comp.state, alpha_only(), 0);
        assert!(f.manager.close_window(f.id_a));
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        assert!(f.client_a.pings.is_empty());
        assert_eq!(f.manager.alive_deadline(), None);
        let later = Instant::now() + Duration::from_secs(60);
        f.manager.run_alive_checks(&mut f.comp.state, later, false);
        assert!(f.manager.take_close_dialogs().is_empty());
        assert!(f.manager.is_alive(f.id_a));
    }

    #[test]
    fn lock_hides_the_close_dialog_and_stops_pinging() {
        let mut f = two_windows();
        f.client_a.frozen = true;
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
        let timeout = Instant::now() + Duration::from_millis(5000);
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        f.manager
            .run_alive_checks(&mut f.comp.state, timeout, false);
        assert_eq!(shown(&mut f.manager).0, f.id_a);
        // The session locks: the dialog goes and nothing pings or shows.
        f.manager.run_alive_checks(&mut f.comp.state, timeout, true);
        assert_eq!(
            f.manager.take_close_dialogs(),
            [Message::HideCloseDialog { window: f.id_a }]
        );
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
        answer_pings(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
        assert!(f.client_b.pings.is_empty());
        assert_eq!(f.manager.alive_deadline(), None);
        let later = timeout + Duration::from_secs(60);
        f.manager.run_alive_checks(&mut f.comp.state, later, true);
        assert!(f.manager.take_close_dialogs().is_empty());
    }
}

/// The invisible border of a client-decorated window (#1079, P-WM-04):
/// a GTK4 or libadwaita window is a surface larger than its window
/// geometry, with its shadow around it, and its resize handles are the
/// part of that shadow inside the surface's input region. The pointer
/// there belongs to the window, as in Mutter, which picks a surface by
/// its input region.
mod invisible_border {
    use std::os::fd::AsFd;

    use wayland_client::protocol::wl_shm::Format;
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

    use super::*;

    /// The window geometry both windows commit.
    const WINDOW: (i32, i32) = (400, 300);
    /// The shadow around it: the surface is larger by this on each side.
    const SHADOW: i32 = 30;
    /// How much of the shadow, next to the window, takes input.
    const HANDLE: i32 = 10;

    /// What a surface says about pointer input.
    #[derive(Clone, Copy)]
    enum Input {
        /// No input region: the whole surface takes input (the
        /// protocol's default).
        Whole,
        /// The window and `HANDLE` px of shadow around it, as GTK sets.
        Handles,
        /// An empty region: no input anywhere.
        Empty,
    }

    /// Make `client`'s window client-decorated: a buffer with `SHADOW`
    /// px around the `WINDOW` window geometry and the given input region.
    fn decorate(
        comp: &mut TestCompositor,
        conn: &Connection,
        queue: &mut EventQueue<Client>,
        client: &mut Client,
        input: Input,
    ) {
        let qh = queue.handle();
        let (w, h) = (WINDOW.0 + 2 * SHADOW, WINDOW.1 + 2 * SHADOW);
        let stride = w * 4;
        let file = tempfile::tempfile().unwrap();
        file.set_len((stride * h) as u64).unwrap();
        let pool = client
            .shm
            .as_ref()
            .unwrap()
            .create_pool(file.as_fd(), stride * h, &qh, ());
        let buffer = pool.create_buffer(0, w, h, stride, Format::Argb8888, &qh, ());
        let surface = client.surface.as_ref().unwrap();
        client
            .xdg_surface
            .as_ref()
            .unwrap()
            .set_window_geometry(SHADOW, SHADOW, WINDOW.0, WINDOW.1);
        let region = client.compositor.as_ref().unwrap().create_region(&qh, ());
        match input {
            Input::Whole => {}
            Input::Handles => {
                region.add(
                    SHADOW - HANDLE,
                    SHADOW - HANDLE,
                    WINDOW.0 + 2 * HANDLE,
                    WINDOW.1 + 2 * HANDLE,
                );
                surface.set_input_region(Some(&region));
            }
            Input::Empty => surface.set_input_region(Some(&region)),
        }
        region.destroy();
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        sync_client(comp, conn, queue, client);
    }

    /// Give window `id` the rectangle its client committed as its window
    /// geometry, starting at `(x, y)`.
    fn place(f: &mut Fixture, id: u64, x: i32, y: i32) {
        assert!(f.manager.resize_window(id, WINDOW.0, WINDOW.1));
        let at = f.manager.geometry(id).unwrap().loc;
        assert!(f.manager.move_window(id, x - at.x, y - at.y));
    }

    /// Two client-decorated windows. Alpha's rectangle is
    /// (100,100)-(500,400). Beta's is (450,150)-(850,450), on top: its
    /// left edge crosses alpha, so beta's shadow (from x 420) and its
    /// handles (from x 440) lie over alpha's window.
    fn decorated(alpha: Input, beta: Input) -> Fixture {
        let mut f = two_windows();
        decorate(
            &mut f.comp,
            &f.conn_a,
            &mut f.queue_a,
            &mut f.client_a,
            alpha,
        );
        decorate(
            &mut f.comp,
            &f.conn_b,
            &mut f.queue_b,
            &mut f.client_b,
            beta,
        );
        f.manager.reconcile(&mut f.comp.state);
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
        let (alpha, beta) = (f.id_a, f.id_b);
        place(&mut f, alpha, 100, 100);
        place(&mut f, beta, 450, 150);
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
        f.manager.reconcile(&mut f.comp.state);
        for id in [f.id_a, f.id_b] {
            let size = f.manager.geometry(id).unwrap().size;
            assert_eq!((size.w, size.h), WINDOW, "the window is its geometry");
        }
        assert_eq!(top(&f), Some(f.id_b));
        f
    }

    fn at(f: &Fixture, x: f64, y: f64) -> Option<u64> {
        f.manager.window_at((x, y).into())
    }

    #[test]
    fn inside_its_rectangle_a_window_takes_the_pointer() {
        let f = decorated(Input::Handles, Input::Handles);
        assert_eq!(at(&f, 300.0, 250.0), Some(f.id_a));
        assert_eq!(at(&f, 100.0, 100.0), Some(f.id_a));
        assert_eq!(at(&f, 600.0, 300.0), Some(f.id_b));
        assert_eq!(at(&f, 849.9, 449.9), Some(f.id_b));
        // Where both rectangles cover the point, the higher one.
        assert_eq!(at(&f, 470.0, 200.0), Some(f.id_b));
    }

    #[test]
    fn the_invisible_border_is_part_of_the_surface_outside_the_window() {
        let f = decorated(Input::Handles, Input::Handles);
        // Just outside each of alpha's edges clear of beta, within the
        // 10 px of shadow its input region covers.
        assert_eq!(at(&f, 99.5, 250.0), Some(f.id_a), "left");
        assert_eq!(at(&f, 90.0, 250.0), Some(f.id_a), "left, outermost");
        assert_eq!(at(&f, 300.0, 99.0), Some(f.id_a), "top");
        assert_eq!(at(&f, 300.0, 409.9), Some(f.id_a), "bottom");
        assert_eq!(at(&f, 93.0, 93.0), Some(f.id_a), "top left corner");
        assert_eq!(at(&f, 95.0, 405.0), Some(f.id_a), "bottom left corner");
        // Beta's, the top window's.
        assert_eq!(at(&f, 855.0, 300.0), Some(f.id_b), "right");
        assert_eq!(at(&f, 600.0, 455.0), Some(f.id_b), "bottom");
        assert_eq!(at(&f, 859.9, 459.9), Some(f.id_b), "bottom right corner");
    }

    #[test]
    fn shadow_outside_the_input_region_falls_through() {
        let f = decorated(Input::Handles, Input::Handles);
        // Alpha's shadow past its handles (the surface starts at x 70,
        // the input region at x 90): the desktop.
        assert_eq!(at(&f, 89.9, 250.0), None);
        assert_eq!(at(&f, 75.0, 250.0), None);
        assert_eq!(at(&f, 300.0, 415.0), None);
        assert_eq!(at(&f, 85.0, 85.0), None, "the shadow's corner");
        // Past the surface altogether.
        assert_eq!(at(&f, 69.0, 250.0), None);
        assert_eq!(at(&f, 860.0, 300.0), None);
        // Beta's shadow past its handles (x 420 to 440) lies over
        // alpha's window: the pointer there is alpha's.
        assert_eq!(at(&f, 430.0, 200.0), Some(f.id_a));
        assert_eq!(at(&f, 439.9, 300.0), Some(f.id_a));
    }

    #[test]
    fn a_higher_window_wins_with_its_rectangle_or_its_border() {
        let f = decorated(Input::Handles, Input::Handles);
        // Beta's handles (x 440 to 450) over alpha's window.
        assert_eq!(at(&f, 445.0, 200.0), Some(f.id_b));
        assert_eq!(at(&f, 440.0, 300.0), Some(f.id_b));
        // Alpha's bottom handles (y 400 to 410) under beta's window.
        assert_eq!(at(&f, 470.0, 405.0), Some(f.id_b));
        // Alpha raised: its window and its handles win over beta's.
        let mut f = f;
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
        assert_eq!(top(&f), Some(f.id_a));
        assert_eq!(at(&f, 445.0, 200.0), Some(f.id_a));
        assert_eq!(at(&f, 470.0, 405.0), Some(f.id_a));
        // Alpha's right handles (x 500 to 510) over beta's window.
        assert_eq!(at(&f, 505.0, 300.0), Some(f.id_a));
        // Its shadow past them is beta's window again.
        assert_eq!(at(&f, 515.0, 300.0), Some(f.id_b));
    }

    #[test]
    fn a_tab_segment_wins_over_the_resize_border_around_it() {
        let mut f = decorated(Input::Whole, Input::Whole);
        f.manager.set_motion_allowed(false);
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        f.manager.focus(&mut f.comp.state, Some(f.id_a));
        for key in [I_KEYCODE, W_KEYCODE] {
            press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
            press(&mut f.manager, &mut f.comp, key);
            release(&mut f.manager, &mut f.comp, key);
            release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
        }
        f.manager.step_strip_view(0.0);
        let tab = f.manager.tab_indicators()[1];
        assert_eq!((tab.id, tab.active), (f.id_b, false));
        let (x, y) = (
            f64::from(tab.rect.loc.x) + 2.0,
            f64::from(tab.rect.loc.y) + 5.0,
        );
        // Without the segment this spot is a window's resize border.
        assert!(at(&f, x, y).is_some());
        f.manager
            .pointer_motion(&mut f.comp.state, (x, y).into(), 6000);
        for (pressed, time) in [(true, 6001), (false, 6002)] {
            f.manager.on_input(
                &mut f.comp.state,
                ManagerInput::Button {
                    button: BTN_LEFT,
                    pressed,
                    time,
                },
            );
        }
        assert_eq!(f.manager.model().focused(), Some(f.id_b));
        assert_eq!(f.manager.tab_hidden_ids(), vec![f.id_a]);
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
        assert!(f.client_a.pointer_buttons.is_empty());
        assert!(f.client_b.pointer_buttons.is_empty());
    }

    #[test]
    fn an_empty_input_region_takes_nothing_outside_the_rectangle() {
        let f = decorated(Input::Empty, Input::Handles);
        assert_eq!(at(&f, 99.5, 250.0), None);
        assert_eq!(at(&f, 93.0, 93.0), None);
        // Its rectangle is still the window's: focus, raise and tiling
        // go by the rectangle.
        assert_eq!(at(&f, 300.0, 250.0), Some(f.id_a));
    }

    #[test]
    fn a_surface_without_an_input_region_takes_input_all_over() {
        let f = decorated(Input::Whole, Input::Handles);
        // The whole shadow, to the surface's last pixel.
        assert_eq!(at(&f, 75.0, 250.0), Some(f.id_a));
        assert_eq!(at(&f, 70.0, 70.0), Some(f.id_a));
        assert_eq!(at(&f, 69.9, 250.0), None);
    }

    #[test]
    fn a_minimized_or_hidden_window_s_border_takes_nothing() {
        let mut f = decorated(Input::Handles, Input::Handles);
        assert!(f.manager.minimize(&mut f.comp.state, f.id_a));
        assert_eq!(at(&f, 95.0, 250.0), None);
        assert_eq!(at(&f, 300.0, 250.0), None);
    }

    #[test]
    fn a_drag_from_the_border_resizes_the_window() {
        let mut f = decorated(Input::Handles, Input::Handles);
        let start = f.manager.geometry(f.id_b).unwrap();
        // 4 px right of beta's right edge: the pointer enters beta's
        // surface there and the press is beta's client's.
        let grip: Point<f64, Logical> = (854.0, 300.0).into();
        f.manager.pointer_motion(&mut f.comp.state, grip, 1);
        f.manager
            .pointer_button(&mut f.comp.state, BTN_LEFT, true, 2);
        pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| {
            c.pointer_press_serial.is_some()
        });
        assert!(f.client_b.pointer_enters > 0);
        assert_eq!(f.client_b.pointer_buttons, [(BTN_LEFT, true)]);
        // The client starts the resize from its right edge, as GTK does
        // for a press on its handle.
        f.client_b.toplevel.as_ref().unwrap().resize(
            f.client_b.seat.as_ref().unwrap(),
            f.client_b.pointer_press_serial.unwrap(),
            ResizeEdge::Right,
        );
        sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
        f.manager.reconcile(&mut f.comp.state);
        f.manager
            .pointer_motion(&mut f.comp.state, grip + Point::from((50.0, 0.0)), 3);
        f.manager
            .pointer_button(&mut f.comp.state, BTN_LEFT, false, 4);
        let now = f.manager.geometry(f.id_b).unwrap();
        assert_eq!(now.loc, start.loc);
        assert_eq!((now.size.w, now.size.h), (start.size.w + 50, start.size.h));
    }

    #[test]
    fn a_click_in_the_far_shadow_reaches_the_window_underneath() {
        let mut f = decorated(Input::Handles, Input::Handles);
        assert_eq!(f.manager.model().focused(), Some(f.id_b));
        // Beta's shadow past its handles, over alpha's window.
        f.manager
            .pointer_motion(&mut f.comp.state, (430.0, 200.0).into(), 1);
        f.manager
            .pointer_button(&mut f.comp.state, BTN_LEFT, true, 2);
        f.manager
            .pointer_button(&mut f.comp.state, BTN_LEFT, false, 3);
        pump(&mut f.comp, &mut f.queue_a, &mut f.client_a, |c| {
            c.pointer_buttons.len() >= 2
        });
        assert_eq!(
            f.client_a.pointer_buttons,
            [(BTN_LEFT, true), (BTN_LEFT, false)]
        );
        assert_eq!(f.manager.model().focused(), Some(f.id_a));
        sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
        assert!(f.client_b.pointer_buttons.is_empty());
        assert_eq!(f.client_b.pointer_enters, 0);
    }
}

/// A floating window whose client resizes itself (Papers sizing its
/// window to a document) takes the size the client committed, as Mutter
/// adopts a new client geometry; a configure the client has not followed
/// yet does not.
mod client_resize {
    use std::os::fd::AsFd;

    use wayland_client::protocol::wl_shm::Format;

    use super::*;

    /// Commit a buffer exactly `size` large, with that window geometry,
    /// without reading the compositor's events.
    fn attach(queue: &EventQueue<Client>, client: &Client, size: (i32, i32)) {
        let qh = queue.handle();
        let (w, h) = size;
        let stride = w * 4;
        let file = tempfile::tempfile().unwrap();
        file.set_len((stride * h) as u64).unwrap();
        let pool = client
            .shm
            .as_ref()
            .unwrap()
            .create_pool(file.as_fd(), stride * h, &qh, ());
        let buffer = pool.create_buffer(0, w, h, stride, Format::Argb8888, &qh, ());
        client
            .xdg_surface
            .as_ref()
            .unwrap()
            .set_window_geometry(0, 0, w, h);
        let surface = client.surface.as_ref().unwrap();
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
    }

    /// Draw at `size`, then drain the compositor's events.
    fn draw(
        comp: &mut TestCompositor,
        conn: &Connection,
        queue: &mut EventQueue<Client>,
        client: &mut Client,
        size: (i32, i32),
    ) {
        attach(queue, client, size);
        sync_client(comp, conn, queue, client);
    }

    fn size(f: &Fixture, id: u64) -> (i32, i32) {
        let size = f.manager.geometry(id).unwrap().size;
        (size.w, size.h)
    }

    /// `new-workspace` (#2177): between unmaximizing and the client's
    /// answer, the maximized buffer is not the window's own size.
    #[test]
    fn mosaic_ignores_the_maximized_buffer_of_a_restored_window() {
        let mut f = layout_windows();
        for (size, id) in [((500, 400), f.id_a), ((300, 200), f.id_b)] {
            assert!(f.manager.resize_window(id, size.0, size.1));
        }
        let draw_a = |f: &mut Fixture, size| {
            sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
            draw(
                &mut f.comp,
                &f.conn_a,
                &mut f.queue_a,
                &mut f.client_a,
                size,
            );
            mosaic_tick(f);
        };
        draw_a(&mut f, (500, 400));
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
        f.manager.set_mosaic(true);
        f.manager.set_mosaic_overflow(MosaicOverflow::NewWorkspace);
        mosaic_tick(&mut f);

        assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, true));
        draw_a(&mut f, (1280, 768));
        mosaic_move_when_due(&mut f);
        assert_eq!(workspace_of(&f, f.id_a), 1);

        assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, false));
        mosaic_tick(&mut f);
        assert_eq!(size(&f, f.id_a), (500, 400), "not laid out at 1280x768");
        draw_a(&mut f, (500, 400));
        mosaic_move_when_due(&mut f);
        assert_eq!(workspace_of(&f, f.id_a), 0);
        assert_eq!(size(&f, f.id_a), (500, 400));
        assert_eq!(size(&f, f.id_b), (300, 200));
    }

    #[test]
    fn a_client_that_resizes_itself_gets_the_size_it_drew() {
        let mut f = two_windows();
        let start = f.manager.geometry(f.id_a).unwrap();
        assert_eq!((start.size.w, start.size.h), (800, 600));
        draw(
            &mut f.comp,
            &f.conn_a,
            &mut f.queue_a,
            &mut f.client_a,
            (800, 600),
        );
        f.manager.reconcile(&mut f.comp.state);
        draw(
            &mut f.comp,
            &f.conn_a,
            &mut f.queue_a,
            &mut f.client_a,
            (1000, 700),
        );
        f.manager.reconcile(&mut f.comp.state);
        let now = f.manager.geometry(f.id_a).unwrap();
        assert_eq!((now.size.w, now.size.h), (1000, 700));
        assert_eq!(now.loc, start.loc, "the window grows from where it is");
        assert_eq!(size(&f, f.id_b), (800, 600), "other windows keep theirs");
    }

    /// Map `title` in scroll mode and return its client, id and the size
    /// its first configures asked for.
    fn open_column(f: &mut Fixture, title: &str) -> (Connection, EventQueue<Client>, Client, u64) {
        let (conn, mut queue, mut client) = connect(&mut f.comp);
        map_toplevel(&mut f.comp, &conn, &mut queue, &mut client, title);
        f.manager.reconcile(&mut f.comp.state);
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        let id = f
            .manager
            .model()
            .windows()
            .find(|window| window.title == title)
            .unwrap()
            .id;
        (conn, queue, client, id)
    }

    #[test]
    fn strip_default_width_fraction_applies_to_columns_opened_afterwards() {
        let mut f = layout_windows();
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        assert_eq!((size(&f, f.id_a).0, size(&f, f.id_b).0), (616, 616));

        f.manager.set_strip_default_width(0.75);
        let (_conn_c, _queue_c, client_c, c) = open_column(&mut f, "gamma");
        assert_eq!(size(&f, c), (932, 736));
        assert_eq!(client_c.configure_sizes.last(), Some(&(932, 736)));
        assert_eq!(
            (size(&f, f.id_a).0, size(&f, f.id_b).0),
            (616, 616),
            "columns already open keep their widths"
        );

        // The next live value leaves gamma alone, across a trip to
        // floating and back too.
        f.manager.set_strip_default_width(0.25);
        let (_conn_d, _queue_d, _client_d, d) = open_column(&mut f, "delta");
        assert!(f.manager.set_scroll(&mut f.comp.state, false));
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        assert_eq!(size(&f, d).0, 300);
        assert_eq!(size(&f, c).0, 932);
        assert_eq!(size(&f, f.id_a).0, 616);
    }

    /// #2027: the widest a window may choose leaves its border and gap.
    #[test]
    fn strip_border_bounds_the_width_a_window_chooses() {
        let mut f = layout_windows();
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        f.manager
            .set_strip_border(&mut f.comp.state, super::strip_border(8));
        f.manager.set_strip_default_width(0.0);
        let (conn, mut queue, mut client, id) = open_column(&mut f, "gamma");
        assert_eq!(client.configure_sizes.last(), Some(&(0, 720)));
        draw(&mut f.comp, &conn, &mut queue, &mut client, (2000, 720));
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(size(&f, id), (1280 - 2 * (8 + 16), 720));
    }

    /// `org.tuna.shell.strip window-rules`, in GVariant text.
    fn set_rules(f: &mut Fixture, text: &str) {
        let rules = gio::glib::VariantTy::new("aa{sv}").unwrap();
        let value = gio::glib::Variant::parse(Some(rules), text).unwrap();
        let (rules, skipped) = WindowRules::from_raw(&value.get::<Vec<_>>().unwrap());
        assert!(skipped.is_empty(), "{skipped:?}");
        f.manager.set_window_rules(rules);
    }

    /// [`open_column`], with an app id.
    fn open_app(
        f: &mut Fixture,
        title: &str,
        app_id: &str,
    ) -> (Connection, EventQueue<Client>, Client, u64) {
        let (conn, mut queue, mut client) = connect(&mut f.comp);
        map_toplevel(&mut f.comp, &conn, &mut queue, &mut client, title);
        client
            .toplevel
            .as_ref()
            .unwrap()
            .set_app_id(app_id.to_owned());
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        f.manager.reconcile(&mut f.comp.state);
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        let id = id_of(f, title);
        (conn, queue, client, id)
    }

    fn id_of(f: &Fixture, title: &str) -> u64 {
        let model = f.manager.model();
        let entry = model.windows().find(|window| window.title == title);
        entry.unwrap().id
    }

    #[test]
    fn strip_window_rule_sets_the_width_of_matching_windows_only() {
        let mut f = layout_windows();
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        set_rules(
            &mut f,
            "[{'app-id': <'org.tuna.Wide'>, 'default-column-width': <0.75>},
              {'title': <'/^log/'>, 'default-column-width': <0.25>}]",
        );
        let (_conn_c, _queue_c, client_c, wide) = open_app(&mut f, "gamma", "org.tuna.Wide");
        assert_eq!(size(&f, wide), (932, 736));
        assert_eq!(client_c.configure_sizes.last(), Some(&(932, 736)));
        let (_conn_d, _queue_d, _client_d, log) = open_app(&mut f, "logs", "org.tuna.Other");
        assert_eq!(size(&f, log).0, 300);
        let (_conn_e, _queue_e, _client_e, other) = open_app(&mut f, "blog", "org.tuna.Other");
        assert_eq!(size(&f, other).0, 616, "no rule matches: the default");
        assert_eq!(size(&f, f.id_a).0, 616);

        // Like the default width, only for columns opened afterwards.
        set_rules(&mut f, "[]");
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(size(&f, wide).0, 932);
        let (_conn_g, _queue_g, _client_g, again) = open_app(&mut f, "delta", "org.tuna.Wide");
        assert_eq!(size(&f, again).0, 616);
    }

    #[test]
    fn strip_window_rule_zero_lets_only_the_matching_window_choose() {
        let mut f = layout_windows();
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        set_rules(
            &mut f,
            "[{'title': <'gamma'>, 'default-column-width': <0.0>}]",
        );
        let (conn_c, mut queue_c, mut client_c, c) = open_column(&mut f, "gamma");
        assert_eq!(client_c.configure_sizes.last(), Some(&(0, 736)));
        draw(
            &mut f.comp,
            &conn_c,
            &mut queue_c,
            &mut client_c,
            (437, 736),
        );
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(size(&f, c), (437, 736));
        let (_conn_d, _queue_d, client_d, _) = open_column(&mut f, "delta");
        assert_eq!(client_d.configure_sizes.last(), Some(&(616, 736)));
    }

    /// The compositor may see a new toplevel before the requests naming it:
    /// what the window is called at its first commit decides.
    #[test]
    fn strip_window_rule_matches_an_app_id_sent_before_the_first_commit() {
        let mut f = layout_windows();
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        set_rules(
            &mut f,
            "[{'app-id': <'org.tuna.Wide'>, 'default-column-width': <0.75>}]",
        );
        let (conn, mut queue, mut client) = connect(&mut f.comp);
        let qh = queue.handle();
        let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
        let base = client.xdg_base.as_ref().unwrap();
        let xdg_surface = base.get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg_surface.get_toplevel(&qh, ());
        client.xdg_surface = Some(xdg_surface);
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        f.manager.reconcile(&mut f.comp.state);

        toplevel.set_title("gamma".to_owned());
        toplevel.set_app_id("org.tuna.Wide".to_owned());
        surface.commit();
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        f.manager.reconcile(&mut f.comp.state);
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        let id = id_of(&f, "gamma");
        assert_eq!(size(&f, id), (932, 736));
        assert_eq!(client.configure_sizes.last(), Some(&(932, 736)));

        // An open window that renames itself keeps its width.
        toplevel.set_app_id("org.tuna.Other".to_owned());
        surface.commit();
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(size(&f, id).0, 932);
    }

    /// Whether the last configure told the client it is maximized and
    /// fullscreen.
    fn told(client: &Client) -> (bool, bool) {
        let states = client.configure_states.last().unwrap();
        (has_state(states, 1), has_state(states, 2))
    }

    #[test]
    fn strip_window_rule_opens_matching_windows_maximized() {
        let mut f = layout_windows();
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        set_rules(
            &mut f,
            "[{'app-id': <'org.tuna.Big'>, 'default-column-width': <0.75>},
              {'app-id': <'/^org.tuna.(Big|Plain)$/'>, 'open-maximized': <true>}]",
        );
        assert_eq!(size(&f, f.id_a).0, 616, "already open");
        let (conn, mut queue, mut client, big) = open_app(&mut f, "gamma", "org.tuna.Big");
        assert_eq!(f.manager.window_layout(big), Some(WindowLayout::Strip));
        assert_eq!(size(&f, big), (1248, 736));
        assert_eq!(client.configure_sizes.last(), Some(&(1248, 736)));
        assert_eq!(told(&client), (true, false));
        let (_conn_d, _queue_d, client_d, other) = open_app(&mut f, "delta", "org.tuna.Other");
        assert_eq!(size(&f, other).0, 616, "no rule matches: the default");
        assert_eq!(told(&client_d), (false, false));
        let (_conn_e, _queue_e, _client_e, plain) = open_app(&mut f, "eps", "org.tuna.Plain");
        assert_eq!(size(&f, plain).0, 1248);

        // The client's own unmaximize gives the width under it.
        client.toplevel.as_ref().unwrap().unset_maximized();
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        f.manager.reconcile(&mut f.comp.state);
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        assert_eq!(size(&f, big).0, 932, "the width its other rule sets");
        assert_eq!(told(&client), (false, false));
        assert!(f.manager.set_maximized(&mut f.comp.state, plain, false));
        assert_eq!(size(&f, plain).0, 616, "the default width");
    }

    #[test]
    fn strip_window_rule_opens_matching_windows_fullscreen() {
        let mut f = layout_windows();
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        set_rules(
            &mut f,
            "[{'app-id': <'/^org.tuna.(Film|Both)$/'>, 'open-fullscreen': <true>,
               'default-column-width': <0.75>},
              {'app-id': <'org.tuna.Both'>, 'open-maximized': <true>}]",
        );
        let (_conn_d, _queue_d, client_d, other) = open_app(&mut f, "delta", "org.tuna.Other");
        assert_eq!(size(&f, other).0, 616);
        assert_eq!(told(&client_d), (false, false));
        for (title, app_id, back) in [
            ("gamma", "org.tuna.Film", 932),
            ("eps", "org.tuna.Both", 1248),
        ] {
            let (conn, mut queue, mut client, id) = open_app(&mut f, title, app_id);
            let layout = f.manager.window_layout(id);
            assert_eq!(layout, Some(WindowLayout::StripFullscreen), "{title}");
            assert_eq!(size(&f, id), (1280, 800), "{title}");
            assert_eq!(client.configure_sizes.last(), Some(&(1280, 800)));
            assert!(told(&client).1, "{title}");

            client.toplevel.as_ref().unwrap().unset_fullscreen();
            sync_client(&mut f.comp, &conn, &mut queue, &mut client);
            f.manager.reconcile(&mut f.comp.state);
            sync_client(&mut f.comp, &conn, &mut queue, &mut client);
            let layout = f.manager.window_layout(id);
            assert_eq!(layout, Some(WindowLayout::Strip), "{title}");
            assert_eq!(size(&f, id), (back, 736), "{title}");
            assert_eq!(told(&client), (back == 1248, false), "{title}");
        }
    }

    /// A toplevel the compositor maps before its first commit; `name` then
    /// sends what the client says about it, and it commits.
    fn open_late(
        f: &mut Fixture,
        name: impl FnOnce(&XdgToplevel),
    ) -> (Connection, EventQueue<Client>, Client) {
        let mut window = map_uncommitted(f, |_| {});
        first_commit(f, &mut window, name);
        window
    }

    /// A toplevel the compositor maps before its first commit, knowing only
    /// what `name` sends.
    fn map_uncommitted(
        f: &mut Fixture,
        name: impl FnOnce(&XdgToplevel),
    ) -> (Connection, EventQueue<Client>, Client) {
        let (conn, mut queue, mut client) = connect(&mut f.comp);
        let qh = queue.handle();
        let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
        let base = client.xdg_base.as_ref().unwrap();
        let xdg_surface = base.get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg_surface.get_toplevel(&qh, ());
        name(&toplevel);
        client.xdg_surface = Some(xdg_surface);
        client.surface = Some(surface);
        client.toplevel = Some(toplevel);
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        f.manager.reconcile(&mut f.comp.state);
        (conn, queue, client)
    }

    /// The client of `window` sends what `name` says, and commits.
    fn first_commit(
        f: &mut Fixture,
        (conn, queue, client): &mut (Connection, EventQueue<Client>, Client),
        name: impl FnOnce(&XdgToplevel),
    ) {
        name(client.toplevel.as_ref().unwrap());
        client.surface.as_ref().unwrap().commit();
        sync_client(&mut f.comp, conn, queue, client);
        f.manager.reconcile(&mut f.comp.state);
        sync_client(&mut f.comp, conn, queue, client);
    }

    #[test]
    fn strip_window_rule_opens_by_an_app_id_sent_before_the_first_commit() {
        let mut f = layout_windows();
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        // Mapped without a title, a window is called "untitled": the last
        // rule holds only until its real title arrives.
        set_rules(
            &mut f,
            "[{'app-id': <'org.tuna.Big'>, 'open-maximized': <true>},
              {'app-id': <'org.tuna.Film'>, 'open-fullscreen': <true>},
              {'title': <'untitled'>, 'open-maximized': <true>, 'open-fullscreen': <true>}]",
        );
        let (conn, mut queue, mut client) = open_late(&mut f, |toplevel| {
            toplevel.set_title("gamma".to_owned());
            toplevel.set_app_id("org.tuna.Big".to_owned());
        });
        let big = id_of(&f, "gamma");
        assert_eq!(size(&f, big), (1248, 736));
        assert_eq!(told(&client), (true, false));
        let (_conn_d, _queue_d, client_d) = open_late(&mut f, |toplevel| {
            toplevel.set_title("delta".to_owned());
            toplevel.set_app_id("org.tuna.Film".to_owned());
        });
        let film = id_of(&f, "delta");
        assert_eq!(size(&f, film), (1280, 800));
        assert!(told(&client_d).1);
        assert!(f.manager.set_fullscreen(&mut f.comp.state, film, false));
        assert_eq!(size(&f, film).0, 616, "not maximized under it");
        let (_conn_e, _queue_e, client_e) =
            open_late(&mut f, |toplevel| toplevel.set_title("eps".to_owned()));
        assert_eq!(size(&f, id_of(&f, "eps")).0, 616);
        assert_eq!(told(&client_e), (false, false));

        // An open window that renames itself stays as it is.
        let toplevel = client.toplevel.as_ref().unwrap();
        toplevel.set_app_id("org.tuna.Film".to_owned());
        client.surface.as_ref().unwrap().commit();
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(size(&f, big), (1248, 736));
    }

    /// What a client asks for before its first commit adds to its rules and
    /// takes nothing from them: it has not been told of them yet.
    #[test]
    fn strip_window_rule_and_the_state_a_client_asks_for_as_it_opens() {
        let mut f = layout_windows();
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        set_rules(
            &mut f,
            "[{'title': <'untitled'>, 'open-maximized': <true>},
              {'title': <'gamma'>, 'open-maximized': <false>},
              {'title': <'delta'>, 'open-maximized': <true>},
              {'title': <'eps'>, 'open-fullscreen': <true>}]",
        );
        let _gamma = open_late(&mut f, |toplevel| {
            toplevel.set_title("gamma".to_owned());
            toplevel.set_maximized();
        });
        assert_eq!(size(&f, id_of(&f, "gamma")).0, 1248, "asked for it");
        let _delta = open_late(&mut f, |toplevel| {
            toplevel.set_title("delta".to_owned());
            toplevel.unset_maximized();
        });
        assert_eq!(size(&f, id_of(&f, "delta")).0, 1248);
        let _eps = open_late(&mut f, |toplevel| {
            toplevel.set_title("eps".to_owned());
            toplevel.set_maximized();
        });
        let eps = id_of(&f, "eps");
        assert_eq!(size(&f, eps), (1280, 800));
        assert!(f.manager.set_fullscreen(&mut f.comp.state, eps, false));
        assert_eq!(size(&f, eps).0, 1248);
    }

    #[test]
    fn strip_window_rule_open_states_leave_shared_columns_and_dialogs_alone() {
        const ALL: &str = "[{'title': <'/./'>, 'open-maximized': <true>}]";
        let mut f = layout_windows();
        // Windows that opened outside scroll mode are not opening now.
        set_rules(&mut f, ALL);
        let (_conn_c, _queue_c, _client_c, floating) = open_app(&mut f, "gamma", "a");
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        assert_eq!(size(&f, floating).0, 616);
        assert_eq!(f.manager.model().focused(), Some(floating));

        // Into the focused window's column, which keeps its width.
        f.manager
            .set_open_window_position(OpenWindowPosition::Below);
        let (_conn_d, _queue_d, _client_d, below) = open_app(&mut f, "delta", "a");
        assert_eq!(size(&f, below).0, 616);
        assert!(size(&f, below).1 < 736, "shares the column");
        set_rules(&mut f, "[{'title': <'eps'>, 'open-fullscreen': <true>}]");
        let (_conn_e, _queue_e, _client_e, film) = open_app(&mut f, "eps", "a");
        assert_eq!(size(&f, film), (1280, 800));
        assert!(f.manager.set_fullscreen(&mut f.comp.state, film, false));
        assert_eq!(size(&f, film).0, 616);
        f.manager
            .set_open_window_position(OpenWindowPosition::Right);

        // A window that names its parent before its first commit floats.
        set_rules(
            &mut f,
            "[{'title': <'/./'>, 'open-maximized': <true>, 'open-fullscreen': <true>}]",
        );
        let (conn, mut queue, mut client, _) = open_app(&mut f, "parent", "a");
        let qh = queue.handle();
        let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
        let base = client.xdg_base.as_ref().unwrap();
        let xdg_surface = base.get_xdg_surface(&surface, &qh, ());
        let dialog = xdg_surface.get_toplevel(&qh, ());
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        f.manager.reconcile(&mut f.comp.state);
        dialog.set_title("dialog".to_owned());
        dialog.set_parent(client.toplevel.as_ref());
        surface.commit();
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        f.manager.reconcile(&mut f.comp.state);
        let id = id_of(&f, "dialog");
        assert_eq!(f.manager.window_layout(id), Some(WindowLayout::Floating));
        // Once its parent lets go it is a column like any other.
        dialog.set_parent(None);
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(f.manager.window_layout(id), Some(WindowLayout::Strip));
        assert_eq!(size(&f, id).0, 616);
    }

    #[test]
    fn strip_window_rule_opens_on_another_workspace_without_taking_focus() {
        let mut f = super::opening_on_mail();
        set_rules(
            &mut f,
            "[{'app-id': <'app.mail'>, 'open-maximized': <true>, 'open-fullscreen': <true>}]",
        );
        let (active, focused) = (
            f.manager.model().active_workspace(),
            f.manager.model().focused(),
        );
        let (_conn, _queue, client, film) = open_app(&mut f, "gamma", "app.mail");
        assert_ne!(workspace_of(&f, film), active);
        assert_eq!(size(&f, film), (1280, 800));
        assert!(told(&client).1);
        assert_eq!(f.manager.model().active_workspace(), active);
        assert_eq!(f.manager.model().focused(), focused);
        assert!(f.manager.set_fullscreen(&mut f.comp.state, film, false));
        assert_eq!(size(&f, film).0, 1248);
    }

    /// Scroll mode with alpha focused on 'Home', then 'Mail' and 'Code';
    /// the `open-on-workspace` key sends `app.code` to 'Code'.
    fn named_workspaces() -> Fixture {
        let mut f = super::opening_on_mail();
        f.manager.set_open_on_workspace(
            [("app.code".to_owned(), "Code".to_owned())].into(),
            ["Home", "Mail", "Code"].map(String::from).to_vec(),
        );
        f
    }

    const INBOX_ON_MAIL: &str = "[{'title': <'/Inbox/'>, 'open-on-workspace': <'Mail'>}]";

    #[test]
    fn strip_window_rule_opens_matching_windows_on_a_named_workspace() {
        for position in [OpenWindowPosition::Right, OpenWindowPosition::Below] {
            let mut f = named_workspaces();
            f.manager.set_open_window_position(position);
            set_rules(
                &mut f,
                "[{'title': <'/Inbox/'>, 'open-on-workspace': <' Mail'>},
                  {'app-id': <'app.chat'>, 'open-on-workspace': <'Mail'>}]",
            );
            let before = super::active_strip(&f);
            let _inbox = open_app(&mut f, "Inbox (3)", "app.any");
            let _chat = open_late(&mut f, |toplevel| {
                toplevel.set_title("chat".to_owned());
                toplevel.set_app_id("app.chat".to_owned());
            });
            let _last = open_late(&mut f, |toplevel| {
                toplevel.set_title("Inbox (4)".to_owned());
            });
            assert_eq!(super::active_strip(&f), before, "{position:?}");
            let ids = ["Inbox (3)", "chat", "Inbox (4)"].map(|title| id_of(&f, title));
            assert_eq!(ids.map(|id| workspace_of(&f, id)), [1; 3], "{position:?}");

            let _other = open_app(&mut f, "gamma", "app.any");
            let other = id_of(&f, "gamma");
            assert_eq!(workspace_of(&f, other), 0, "no rule matches");
            assert_eq!(f.manager.model().focused(), Some(other));

            // There, a column of its own each, in the order they opened.
            assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
            let columns = ids.map(|id| f.manager.geometry(id).unwrap());
            assert!(
                columns.windows(2).all(|pair| {
                    pair[0].loc.x < pair[1].loc.x
                        && pair[0].loc.y == pair[1].loc.y
                        && pair[0].size == pair[1].size
                }),
                "{position:?}: {columns:?}"
            );
        }
    }

    /// The title at the first commit decides, although the app id came, and
    /// `open-on-workspace` was asked, before it.
    #[test]
    fn strip_window_rule_opens_on_a_workspace_by_a_late_title_once() {
        let mut f = named_workspaces();
        set_rules(
            &mut f,
            "[{'title': <'/Inbox/'>, 'open-on-workspace': <'Mail'>},
              {'title': <'untitled'>, 'open-on-workspace': <'Code'>},
              {'title': <'Later'>, 'open-on-workspace': <'Code'>}]",
        );
        let before = super::active_strip(&f);
        let mut inbox = map_uncommitted(&mut f, |toplevel| {
            toplevel.set_app_id("app.any".to_owned());
        });
        let id = id_of(&f, "untitled");
        assert_eq!(workspace_of(&f, id), 0, "not before the first commit");
        first_commit(&mut f, &mut inbox, |toplevel| {
            toplevel.set_title("Inbox".to_owned());
        });
        assert_eq!(workspace_of(&f, id), 1);
        assert_eq!(super::active_strip(&f), before);

        // Also as the last window there closes.
        let next = map_uncommitted(&mut f, |_| {});
        let id = id_of(&f, "untitled");
        drop(inbox);
        let mut inbox = next;
        first_commit(&mut f, &mut inbox, |toplevel| {
            toplevel.set_title("Inbox".to_owned());
        });
        assert_eq!(
            f.manager.model().windows().count(),
            3,
            "the first one is gone"
        );
        assert_eq!(workspace_of(&f, id), 1);

        // Neither a rename nor new rules move an open window.
        first_commit(&mut f, &mut inbox, |toplevel| {
            toplevel.set_title("Later".to_owned());
            toplevel.set_app_id("app.code".to_owned());
        });
        assert_eq!(workspace_of(&f, id), 1);
        let mut plain = open_late(&mut f, |toplevel| toplevel.set_title("plain".to_owned()));
        let id = id_of(&f, "plain");
        first_commit(&mut f, &mut plain, |toplevel| {
            toplevel.set_title("Inbox".to_owned());
        });
        assert_eq!(workspace_of(&f, id), 0);
        set_rules(&mut f, INBOX_ON_MAIL);
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(workspace_of(&f, id), 0);
    }

    /// The rule decides over the key, whether the key was asked before the
    /// title came or not, and even if the rule's workspace does not exist.
    #[test]
    fn strip_window_rule_workspace_wins_over_open_on_workspace() {
        let name = |toplevel: &XdgToplevel| {
            toplevel.set_title("Inbox".to_owned());
            toplevel.set_app_id("app.code".to_owned());
        };
        for position in [OpenWindowPosition::Right, OpenWindowPosition::Below] {
            for (named, expected) in [("Mail", 1), ("Code", 2), ("Home", 0), ("Far", 0)] {
                for key_first in [false, true] {
                    let case = format!("{position:?} {named} key first {key_first}");
                    let mut f = named_workspaces();
                    f.manager.set_open_window_position(position);
                    let before = super::active_strip(&f);
                    // How a window that nothing sends away opens.
                    let mut usual = named_workspaces();
                    usual.manager.set_open_window_position(position);
                    let _usual = open_late(&mut usual, |toplevel| {
                        toplevel.set_title("Inbox".to_owned());
                    });
                    set_rules(
                        &mut f,
                        &format!("[{{'title': <'Inbox'>, 'open-on-workspace': <'{named}'>}}]"),
                    );
                    let mut window = map_uncommitted(&mut f, |toplevel| {
                        if key_first {
                            toplevel.set_app_id("app.code".to_owned());
                        }
                    });
                    let id = id_of(&f, "untitled");
                    assert_eq!(workspace_of(&f, id), if key_first { 2 } else { 0 });
                    first_commit(&mut f, &mut window, name);
                    assert_eq!(workspace_of(&f, id), expected, "{case}");
                    if expected == 0 {
                        assert_eq!(f.manager.model().focused(), Some(id), "{case}");
                        let opened = id_of(&usual, "Inbox");
                        assert_eq!(
                            [f.id_a, f.id_b, id].map(|id| f.manager.geometry(id)),
                            [usual.id_a, usual.id_b, opened].map(|id| usual.manager.geometry(id)),
                            "{case}: opens as usual"
                        );
                    } else {
                        assert_eq!(super::active_strip(&f), before, "{case}");
                    }
                    // The key does not move it later either.
                    first_commit(&mut f, &mut window, name);
                    assert_eq!(workspace_of(&f, id), expected, "{case}");
                }
            }
        }
        // Without such a rule the key decides.
        let mut f = named_workspaces();
        set_rules(&mut f, INBOX_ON_MAIL);
        let _code = open_app(&mut f, "main.rs", "app.code");
        assert_eq!(workspace_of(&f, id_of(&f, "main.rs")), 2);
    }

    #[test]
    fn strip_window_rule_workspace_leaves_a_window_the_user_moved() {
        for app in ["app.any", "app.code"] {
            for to in [0, 2, 3] {
                let mut f = named_workspaces();
                set_rules(&mut f, INBOX_ON_MAIL);
                let mut window =
                    map_uncommitted(&mut f, |toplevel| toplevel.set_app_id(app.to_owned()));
                let id = id_of(&f, "untitled");
                assert!(f.manager.move_to_workspace(&mut f.comp.state, id, to));
                first_commit(&mut f, &mut window, |toplevel| {
                    toplevel.set_title("Inbox".to_owned());
                });
                assert_eq!(workspace_of(&f, id), to, "{app}");
            }
        }
    }

    /// The other settings apply on the workspace the rule names, also to a
    /// window that shared the focused column until its title came.
    #[test]
    fn strip_window_rule_workspace_combines_with_the_other_settings() {
        for position in [OpenWindowPosition::Right, OpenWindowPosition::Below] {
            for late in [false, true] {
                let case = format!("{position:?} late {late}");
                let mut f = named_workspaces();
                f.manager.set_open_window_position(position);
                set_rules(
                    &mut f,
                    "[{'title': <'/Inbox/'>, 'open-on-workspace': <'Mail'>,
                       'default-column-width': <0.75>},
                      {'title': <'Inbox big'>, 'open-maximized': <true>},
                      {'title': <'Inbox film'>, 'open-fullscreen': <true>}]",
                );
                let before = super::active_strip(&f);
                // Kept open: 'Mail' is forgotten while it is empty.
                let mut open = Vec::new();
                for (title, opened, under) in [
                    ("Inbox", (932, 736), None),
                    ("Inbox big", (1248, 736), None),
                    ("Inbox film", (1280, 800), Some((932, 736))),
                ] {
                    let (conn, queue, client) = if late {
                        open_late(&mut f, |toplevel| toplevel.set_title(title.to_owned()))
                    } else {
                        let (conn, queue, client, _) = open_app(&mut f, title, "app.any");
                        (conn, queue, client)
                    };
                    let id = id_of(&f, title);
                    assert_eq!(workspace_of(&f, id), 1, "{case} {title}");
                    assert_eq!(size(&f, id), opened, "{case} {title}");
                    assert_eq!(client.configure_sizes.last(), Some(&opened), "{case}");
                    assert_eq!(super::active_strip(&f), before, "{case} {title}");
                    if let Some(under) = under {
                        assert!(told(&client).1, "{case}");
                        assert!(f.manager.set_fullscreen(&mut f.comp.state, id, false));
                        assert_eq!(size(&f, id), under, "{case}");
                    }
                    open.push((conn, queue, client));
                }
            }
        }
    }

    #[test]
    fn strip_window_rule_workspace_leaves_a_dialog_with_its_parent() {
        let mut f = named_workspaces();
        set_rules(&mut f, INBOX_ON_MAIL);
        let (conn, mut queue, mut client, _) = open_app(&mut f, "parent", "app.any");
        let qh = queue.handle();
        let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
        let base = client.xdg_base.as_ref().unwrap();
        let xdg_surface = base.get_xdg_surface(&surface, &qh, ());
        let dialog = xdg_surface.get_toplevel(&qh, ());
        dialog.set_title("Inbox".to_owned());
        dialog.set_parent(client.toplevel.as_ref());
        surface.commit();
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        f.manager.reconcile(&mut f.comp.state);
        let id = id_of(&f, "Inbox");
        assert_eq!(workspace_of(&f, id), 0);
        assert_eq!(f.manager.model().focused(), Some(id));
    }

    /// As with the key, the activation of an app's launch does not take
    /// focus, even if it comes with the first commit.
    #[test]
    fn strip_window_rule_workspace_ignores_the_launch_activation() {
        for late in [false, true] {
            let mut f = named_workspaces();
            set_rules(&mut f, INBOX_ON_MAIL);
            let before = super::active_strip(&f);
            let mut window = map_uncommitted(&mut f, |toplevel| {
                if !late {
                    toplevel.set_title("Inbox".to_owned());
                }
            });
            let (conn, queue, client) = &mut window;
            client
                .toplevel
                .as_ref()
                .unwrap()
                .set_title("Inbox".to_owned());
            client.surface.as_ref().unwrap().commit();
            sync_client(&mut f.comp, conn, queue, client);
            super::activate_last(&mut f, std::time::Instant::now());
            let id = id_of(&f, "Inbox");
            assert_eq!(workspace_of(&f, id), 1, "late {late}");
            assert_eq!(super::active_strip(&f), before, "late {late}");
            assert!(f.manager.demands_attention(id), "late {late}");
        }
    }

    /// Whether `id` is in the floating layer.
    fn floats(f: &Fixture, id: u64) -> bool {
        f.manager.strip_floated(id) == Some(true)
    }

    /// Draw the window of `window` at `size`, as its client chose, and let
    /// the compositor place it.
    fn draw_chosen(
        f: &mut Fixture,
        (conn, queue, client): (&Connection, &mut EventQueue<Client>, &mut Client),
        chosen: (i32, i32),
    ) {
        assert_eq!(client.configure_sizes.last(), Some(&(0, 0)), "its choice");
        draw(&mut f.comp, conn, queue, client, chosen);
        f.manager.reconcile(&mut f.comp.state);
        sync_client(&mut f.comp, conn, queue, client);
    }

    #[test]
    fn strip_window_rule_opens_floating_at_the_size_the_client_chooses() {
        for position in [OpenWindowPosition::Right, OpenWindowPosition::Below] {
            let mut f = layout_windows();
            assert!(f.manager.set_scroll(&mut f.comp.state, true));
            f.manager.set_open_window_position(position);
            set_rules(
                &mut f,
                "[{'app-id': <'org.tuna.Calc'>, 'open-floating': <true>,
                   'default-column-width': <0.75>},
                  {'title': <'delta'>, 'open-floating': <false>}]",
            );
            let columns = |f: &Fixture| [f.id_a, f.id_b].map(|id| f.manager.geometry(id));
            let before = (columns(&f), f.manager.strip_offset());
            let (conn, mut queue, mut client, calc) = open_app(&mut f, "gamma", "org.tuna.Calc");
            assert!(floats(&f, calc), "{position:?}");
            draw_chosen(&mut f, (&conn, &mut queue, &mut client), (420, 310));
            assert_eq!(f.manager.window_layout(calc), Some(WindowLayout::Floating));
            assert_eq!(size(&f, calc), (420, 310), "{position:?}");
            assert_eq!(f.manager.model().focused(), Some(calc));
            assert_eq!(f.manager.render_entries().last().unwrap().0, calc);
            assert_eq!((columns(&f), f.manager.strip_offset()), before);

            // The last rule that matches wins; others open as columns.
            for (title, app_id) in [("delta", "org.tuna.Calc"), ("eps", "org.tuna.Other")] {
                let (_conn, _queue, _client, id) = open_app(&mut f, title, app_id);
                assert_eq!(f.manager.window_layout(id), Some(WindowLayout::Strip));
                assert!(!floats(&f, id), "{title}");
            }
            assert!(floats(&f, calc));
            assert_eq!(size(&f, calc), (420, 310));

            // Into the strip by the user, with the width its rule sets.
            assert!(f.manager.toggle_strip_float(&mut f.comp.state, calc));
            assert_eq!(f.manager.window_layout(calc), Some(WindowLayout::Strip));
            assert_eq!(size(&f, calc).0, 932);
        }
    }

    /// What the window is called at its first commit decides, once. If it
    /// was a column until then, the others are as if it had not been.
    #[test]
    fn strip_window_rule_opens_floating_by_a_late_title_once() {
        for position in [
            OpenWindowPosition::Right,
            OpenWindowPosition::Left,
            OpenWindowPosition::Below,
            OpenWindowPosition::Above,
        ] {
            for by_title in [true, false] {
                let case = format!("{position:?} by title {by_title}");
                let mut f = layout_windows();
                f.manager.set_motion_allowed(true);
                assert!(f.manager.set_scroll(&mut f.comp.state, true));
                f.manager.set_open_window_position(position);
                set_rules(
                    &mut f,
                    "[{'title': <'gamma'>, 'open-floating': <true>},
                      {'app-id': <'org.tuna.Calc'>, 'open-floating': <true>}]",
                );
                // A height the user chose for a window alone in its column.
                for key in super::SHORTER_CHORD {
                    press(&mut f.manager, &mut f.comp, key);
                }
                for key in super::SHORTER_CHORD.into_iter().rev() {
                    release(&mut f.manager, &mut f.comp, key);
                }
                assert!(size(&f, f.id_b).1 < 736, "{case}");
                f.manager.step_strip_view(1.0);
                let columns = |f: &Fixture| {
                    (
                        [f.id_a, f.id_b].map(|id| f.manager.geometry(id)),
                        [f.id_a, f.id_b].map(|id| f.manager.render_geometry(id)),
                        f.manager.strip_offset(),
                    )
                };
                let before = columns(&f);
                let mut window = map_uncommitted(&mut f, |_| {});
                let id = id_of(&f, "untitled");
                assert!(!floats(&f, id), "{case}");
                assert_ne!(columns(&f), before, "{case}: a column until now");
                f.manager.step_strip_view(0.05);
                first_commit(&mut f, &mut window, |toplevel| {
                    if by_title {
                        toplevel.set_title("gamma".to_owned());
                    } else {
                        toplevel.set_app_id("org.tuna.Calc".to_owned());
                    }
                });
                assert!(floats(&f, id), "{case}");
                assert_eq!(columns(&f), before, "{case}");
                assert!(!f.manager.step_strip_view(0.01), "{case}: no animation");
                assert_eq!(columns(&f), before, "{case}");
                assert_eq!(f.manager.model().focused(), Some(id), "{case}");
                let (conn, queue, client) = &mut window;
                draw_chosen(&mut f, (conn, queue, client), (420, 310));
                assert_eq!(size(&f, id), (420, 310), "{case}");
                assert_eq!(columns(&f), before, "{case}");

                // Neither a rename nor new rules touch an open window.
                first_commit(&mut f, &mut window, |toplevel| {
                    toplevel.set_title("other".to_owned());
                    toplevel.set_app_id("org.tuna.Other".to_owned());
                });
                assert!(floats(&f, id), "{case}");
                let mut plain =
                    open_late(&mut f, |toplevel| toplevel.set_title("plain".to_owned()));
                let id = id_of(&f, "plain");
                first_commit(&mut f, &mut plain, |toplevel| {
                    toplevel.set_title("gamma".to_owned());
                });
                assert!(!floats(&f, id), "{case}");
            }
        }
    }

    /// Windows that open together, each named only at its first commit: one
    /// that floats then leaves no trace in the strip, whatever opened after
    /// it and whichever commits first. Named before they map, the floating
    /// ones never were columns, so both must come out the same.
    #[test]
    fn strip_window_rule_opens_floating_beside_other_opening_windows() {
        /// Its title, and whether its client asks to be maximized.
        type Opens = (&'static str, bool);
        /// Windows in the order they map, and orders they commit in.
        type Case = (&'static [Opens], &'static [&'static [usize]]);
        const FLOAT: Opens = ("float", false);
        const FLOAT_MAX: Opens = ("float", true);
        const PLAIN: Opens = ("plain", false);
        const PLAIN_MAX: Opens = ("plain", true);
        let cases: [Case; 9] = [
            (&[FLOAT, FLOAT], &[&[0, 1], &[1, 0]]),
            (&[FLOAT, PLAIN], &[&[0, 1], &[1, 0]]),
            (&[PLAIN, FLOAT], &[&[0, 1], &[1, 0]]),
            (&[FLOAT_MAX, FLOAT], &[&[0, 1], &[1, 0]]),
            (&[FLOAT_MAX, FLOAT_MAX], &[&[0, 1], &[1, 0]]),
            (&[FLOAT_MAX, PLAIN], &[&[0, 1], &[1, 0]]),
            (&[FLOAT_MAX, PLAIN_MAX], &[&[0, 1], &[1, 0]]),
            (&[FLOAT, FLOAT, FLOAT], &[&[0, 2, 1], &[1, 0, 2]]),
            (&[FLOAT, PLAIN, FLOAT], &[&[0, 1, 2], &[2, 0, 1]]),
        ];
        let run = |position, filled: bool, windows: &[Opens], order: &[usize], late: bool| {
            let mut f = layout_windows();
            assert!(f.manager.set_scroll(&mut f.comp.state, true));
            let _c = open_column(&mut f, "c");
            let _d = open_column(&mut f, "d");
            let others = ["alpha", "beta", "c", "d"].map(|title| id_of(&f, title));
            if filled {
                f.manager.focus(&mut f.comp.state, Some(others[0]));
                f.manager.focus(&mut f.comp.state, Some(others[1]));
                // A height the user chose for a window alone in its column.
                for key in super::SHORTER_CHORD {
                    press(&mut f.manager, &mut f.comp, key);
                }
                for key in super::SHORTER_CHORD.into_iter().rev() {
                    release(&mut f.manager, &mut f.comp, key);
                }
                assert_eq!(size(&f, others[1]), (616, 660));
                assert_eq!(f.manager.strip_offset(), 0.0);
            } else {
                for id in others {
                    assert!(f.manager.toggle_strip_float(&mut f.comp.state, id));
                }
            }
            f.manager.set_open_window_position(position);
            set_rules(&mut f, "[{'title': <'float'>, 'open-floating': <true>}]");
            let mut ids = others.to_vec();
            let mut clients: Vec<(Connection, EventQueue<Client>, Client)> = Vec::new();
            for (title, maximized) in windows {
                clients.push(map_uncommitted(&mut f, |toplevel| {
                    if !late {
                        toplevel.set_title((*title).to_owned());
                    }
                    if *maximized {
                        toplevel.set_maximized();
                    }
                }));
                let newest = f.manager.model().windows().map(|window| window.id).max();
                ids.push(newest.unwrap());
            }
            for index in order {
                first_commit(&mut f, &mut clients[*index], |toplevel| {
                    toplevel.set_title(windows[*index].0.to_owned());
                });
            }
            for (conn, queue, client) in &mut clients {
                sync_client(&mut f.comp, conn, queue, client);
            }
            let shown: Vec<_> = ids
                .iter()
                .map(|id| {
                    // Where a floating window is placed is not the strip's.
                    let rect = (!floats(&f, *id)).then(|| f.manager.geometry(*id));
                    (rect, f.manager.window_layout(*id))
                })
                .collect();
            let told: Vec<_> = clients.iter().map(|window| told(&window.2)).collect();
            (shown, told, f.manager.strip_offset())
        };
        for position in [
            OpenWindowPosition::Right,
            OpenWindowPosition::Left,
            OpenWindowPosition::Below,
            OpenWindowPosition::Above,
        ] {
            for (windows, orders) in cases {
                for order in orders {
                    for filled in [true, false] {
                        assert_eq!(
                            run(position, filled, windows, order, true),
                            run(position, filled, windows, order, false),
                            "{position:?} filled {filled} {windows:?} in order {order:?}"
                        );
                    }
                }
            }
        }
    }

    /// A choice made for the shared column meanwhile is not undone with the
    /// window that floats.
    #[test]
    fn strip_window_rule_floating_keeps_what_others_chose_meanwhile() {
        for (asks, full) in [(false, true), (true, true), (true, false)] {
            let mut f = layout_windows();
            assert!(f.manager.set_scroll(&mut f.comp.state, true));
            f.manager
                .set_open_window_position(OpenWindowPosition::Below);
            set_rules(&mut f, "[{'title': <'gamma'>, 'open-floating': <true>}]");
            let mut window = map_uncommitted(&mut f, |toplevel| {
                if asks {
                    toplevel.set_maximized();
                }
            });
            let id = id_of(&f, "untitled");
            let width = |f: &Fixture| size(f, f.id_b).0;
            assert_eq!(width(&f), if asks { 1248 } else { 616 });
            // Beta, open before, takes the full width or gives it up.
            assert!(f.manager.set_maximized(&mut f.comp.state, f.id_b, full));
            first_commit(&mut f, &mut window, |toplevel| {
                toplevel.set_title("gamma".to_owned());
            });
            assert!(floats(&f, id));
            assert_eq!(width(&f), if full { 1248 } else { 616 }, "asks {asks}");
            let layout = if asks && full {
                WindowLayout::Maximized
            } else {
                WindowLayout::Floating
            };
            assert_eq!(f.manager.window_layout(id), Some(layout), "asks {asks}");
        }
    }

    /// A rule that only matched what the window was called before its first
    /// commit does not keep it floating: it opens as any column does.
    #[test]
    fn strip_window_rule_floating_ends_with_the_name_it_matched() {
        for position in [
            OpenWindowPosition::Right,
            OpenWindowPosition::Left,
            OpenWindowPosition::Start,
            OpenWindowPosition::End,
            OpenWindowPosition::Below,
            OpenWindowPosition::Above,
        ] {
            for fullscreen in [false, true] {
                let open = |rules: &str| {
                    let mut f = layout_windows();
                    assert!(f.manager.set_scroll(&mut f.comp.state, true));
                    f.manager.focus(&mut f.comp.state, Some(f.id_a));
                    f.manager.set_open_window_position(position);
                    set_rules(&mut f, rules);
                    let mut window = map_uncommitted(&mut f, |toplevel| {
                        if fullscreen {
                            toplevel.set_fullscreen(None);
                        }
                    });
                    let id = id_of(&f, "untitled");
                    let floated = floats(&f, id);
                    first_commit(&mut f, &mut window, |toplevel| {
                        toplevel.set_title("gamma".to_owned());
                    });
                    let layouts = [f.id_a, f.id_b, id].map(|id| {
                        let manager = &f.manager;
                        (manager.geometry(id), manager.window_layout(id))
                    });
                    assert_eq!(f.manager.model().focused(), Some(id));
                    (floated, layouts, window.2.configure_sizes.last().copied())
                };
                let floated = open("[{'title': <'untitled'>, 'open-floating': <true>}]");
                let usual = open("[]");
                assert!(floated.0 && !usual.0);
                assert_eq!(
                    (floated.1, floated.2),
                    (usual.1, usual.2),
                    "{position:?} fullscreen {fullscreen}"
                );
            }
        }
    }

    #[test]
    fn strip_window_rule_opens_floating_on_a_named_workspace() {
        for position in [OpenWindowPosition::Right, OpenWindowPosition::Below] {
            for late in [false, true] {
                let case = format!("{position:?} late {late}");
                let mut f = named_workspaces();
                f.manager.set_open_window_position(position);
                set_rules(
                    &mut f,
                    "[{'title': <'/Inbox/'>, 'open-on-workspace': <'Mail'>,
                       'open-floating': <true>}]",
                );
                let before = (super::active_strip(&f), f.manager.strip_offset());
                let (conn, mut queue, mut client) = if late {
                    open_late(&mut f, |toplevel| toplevel.set_title("Inbox".to_owned()))
                } else {
                    let (conn, queue, client, _) = open_app(&mut f, "Inbox", "app.any");
                    (conn, queue, client)
                };
                let id = id_of(&f, "Inbox");
                assert_eq!(workspace_of(&f, id), 1, "{case}");
                draw_chosen(&mut f, (&conn, &mut queue, &mut client), (420, 310));
                assert!(floats(&f, id), "{case}");
                assert_eq!(size(&f, id), (420, 310), "{case}");
                let after = (super::active_strip(&f), f.manager.strip_offset());
                assert_eq!(after, before, "{case}");
            }
        }
    }

    /// Fullscreen by the rule or the client's own request, before or with
    /// its name, goes back to the floating layer at the client's own size.
    #[test]
    fn strip_window_rule_floating_combines_with_fullscreen() {
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Asks {
            Rule,
            BeforeName,
            WithName,
        }
        for asks in [Asks::Rule, Asks::BeforeName, Asks::WithName] {
            for late in [false, true] {
                let case = format!("{asks:?} late {late}");
                let mut f = layout_windows();
                assert!(f.manager.set_scroll(&mut f.comp.state, true));
                let rule = if asks == Asks::Rule {
                    ", 'open-fullscreen': <true>"
                } else {
                    ""
                };
                set_rules(
                    &mut f,
                    &format!("[{{'title': <'gamma'>, 'open-floating': <true>{rule}}}]"),
                );
                let columns = |f: &Fixture| [f.id_a, f.id_b].map(|id| f.manager.geometry(id));
                let before = columns(&f);
                let mut window = map_uncommitted(&mut f, |toplevel| {
                    if !late {
                        toplevel.set_title("gamma".to_owned());
                    }
                    if asks == Asks::BeforeName {
                        toplevel.set_fullscreen(None);
                    }
                });
                first_commit(&mut f, &mut window, |toplevel| {
                    toplevel.set_title("gamma".to_owned());
                    if asks == Asks::WithName {
                        toplevel.set_fullscreen(None);
                    }
                });
                let id = id_of(&f, "gamma");
                let layout = f.manager.window_layout(id);
                assert_eq!(layout, Some(WindowLayout::Fullscreen), "{case}");
                assert_eq!(size(&f, id), (1280, 800), "{case}");
                let (conn, queue, client) = &mut window;
                assert_eq!(client.configure_sizes.last(), Some(&(1280, 800)));
                assert!(told(client).1, "{case}");
                draw(&mut f.comp, conn, queue, client, (1280, 800));
                f.manager.reconcile(&mut f.comp.state);

                client.toplevel.as_ref().unwrap().unset_fullscreen();
                sync_client(&mut f.comp, conn, queue, client);
                f.manager.reconcile(&mut f.comp.state);
                sync_client(&mut f.comp, conn, queue, client);
                draw_chosen(&mut f, (conn, queue, client), (420, 310));
                assert!(floats(&f, id), "{case}");
                let layout = f.manager.window_layout(id);
                assert_eq!(layout, Some(WindowLayout::Floating), "{case}");
                assert_eq!(size(&f, id), (420, 310), "{case}");
                assert_eq!(columns(&f), before, "{case}");
            }
        }
    }

    /// `open-maximized` makes full-width columns, so floating wins; only the
    /// client's own request maximizes the window, over the strip.
    #[test]
    fn strip_window_rule_floating_wins_over_open_maximized() {
        for late in [false, true] {
            for asks in [false, true] {
                let case = format!("late {late} asks {asks}");
                let mut f = layout_windows();
                assert!(f.manager.set_scroll(&mut f.comp.state, true));
                f.manager
                    .set_open_window_position(OpenWindowPosition::Below);
                set_rules(
                    &mut f,
                    "[{'title': <'gamma'>, 'open-floating': <true>, 'open-maximized': <true>}]",
                );
                let columns = |f: &Fixture| [f.id_a, f.id_b].map(|id| f.manager.geometry(id));
                let before = columns(&f);
                let mut window = map_uncommitted(&mut f, |toplevel| {
                    if !late {
                        toplevel.set_title("gamma".to_owned());
                    }
                    if asks {
                        toplevel.set_maximized();
                    }
                });
                first_commit(&mut f, &mut window, |toplevel| {
                    toplevel.set_title("gamma".to_owned());
                });
                let id = id_of(&f, "gamma");
                assert!(floats(&f, id), "{case}");
                assert_eq!(told(&window.2), (asks, false), "{case}");
                if asks {
                    let layout = f.manager.window_layout(id);
                    assert_eq!(layout, Some(WindowLayout::Maximized), "{case}");
                    assert!(f.manager.set_maximized(&mut f.comp.state, id, false));
                    let (conn, queue, client) = &mut window;
                    sync_client(&mut f.comp, conn, queue, client);
                }
                let (conn, queue, client) = &mut window;
                draw_chosen(&mut f, (conn, queue, client), (420, 310));
                assert_eq!(size(&f, id), (420, 310), "{case}");
                assert_eq!(columns(&f), before, "{case}");
            }
        }
    }

    #[test]
    fn strip_window_rule_floating_leaves_dialogs_and_other_modes_alone() {
        const ALL: &str = "[{'title': <'/dialog|untitled|gnome/'>, 'open-floating': <true>}]";
        let mut f = layout_windows();
        set_rules(&mut f, ALL);
        let (_conn_g, _queue_g, _client_g, gnome) = open_app(&mut f, "gnome", "a");
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        assert_eq!(f.manager.window_layout(gnome), Some(WindowLayout::Strip));

        // It floats by the rule until its parent is known, over it then,
        // and is a column once the parent lets go.
        let (conn, mut queue, mut client, _) = open_app(&mut f, "parent", "a");
        let qh = queue.handle();
        let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
        let base = client.xdg_base.as_ref().unwrap();
        let xdg_surface = base.get_xdg_surface(&surface, &qh, ());
        let dialog = xdg_surface.get_toplevel(&qh, ());
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        f.manager.reconcile(&mut f.comp.state);
        let id = id_of(&f, "untitled");
        assert!(floats(&f, id));
        dialog.set_title("dialog".to_owned());
        dialog.set_parent(client.toplevel.as_ref());
        surface.commit();
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(f.manager.strip_floated(id), None, "a dialog");
        assert_eq!(f.manager.window_layout(id), Some(WindowLayout::Floating));
        assert!(!f.manager.floats_over_strip(id), "its parent is a column");
        dialog.set_parent(None);
        sync_client(&mut f.comp, &conn, &mut queue, &mut client);
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(f.manager.window_layout(id), Some(WindowLayout::Strip));
    }

    /// What the user toggled before the rule was settled stays.
    #[test]
    fn strip_window_rule_floating_leaves_a_window_the_user_toggled() {
        let mut f = layout_windows();
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        for (before, after) in [("early", "early"), ("late", "gamma"), ("early", "late")] {
            for toggles in [1, 2] {
                set_rules(
                    &mut f,
                    "[{'title': <'/early|gamma/'>, 'open-floating': <true>}]",
                );
                let mut window =
                    map_uncommitted(&mut f, |toplevel| toplevel.set_title(before.to_owned()));
                let id = id_of(&f, before);
                assert_eq!(floats(&f, id), before == "early");
                for _ in 0..toggles {
                    assert!(f.manager.toggle_strip_float(&mut f.comp.state, id));
                }
                let chosen = floats(&f, id);
                first_commit(&mut f, &mut window, |toplevel| {
                    toplevel.set_title(after.to_owned());
                });
                assert_eq!(floats(&f, id), chosen, "{before} {after} {toggles}");
                drop(window);
                sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
                f.manager.reconcile(&mut f.comp.state);
            }
        }
    }

    #[test]
    fn strip_default_width_zero_lets_the_window_choose() {
        let mut f = layout_windows();
        f.manager.set_strip_default_width(0.0);
        // Placed windows entering the strip have a width of their own.
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        assert_eq!(size(&f, f.id_a), (800, 736));

        // A new one is asked for its width at the column's height.
        let (conn_c, mut queue_c, mut client_c, c) = open_column(&mut f, "gamma");
        assert!(!client_c.configure_sizes.is_empty());
        assert!(
            client_c.configure_sizes.iter().all(|s| *s == (0, 736)),
            "the client was told a width: {:?}",
            client_c.configure_sizes
        );
        draw(
            &mut f.comp,
            &conn_c,
            &mut queue_c,
            &mut client_c,
            (437, 736),
        );
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(size(&f, c), (437, 736));
        sync_client(&mut f.comp, &conn_c, &mut queue_c, &mut client_c);
        assert_eq!(client_c.configure_sizes.last(), Some(&(437, 736)));
        let x = f.manager.geometry(c).unwrap().loc.x;
        assert_eq!(x + 437 + 16, 1280, "the focused column is shown whole");

        // The choice was the initial width only: it is a column like any
        // other now, and a new default leaves it alone.
        f.manager.set_strip_default_width(0.5);
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(size(&f, c), (437, 736));

        // Wider than the work area is clamped to it, gaps kept.
        f.manager.set_strip_default_width(0.0);
        let (conn_d, mut queue_d, mut client_d, d) = open_column(&mut f, "delta");
        draw(
            &mut f.comp,
            &conn_d,
            &mut queue_d,
            &mut client_d,
            (2000, 736),
        );
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(size(&f, d), (1248, 736));
    }

    #[test]
    fn a_configured_size_stands_until_the_client_draws_something_else() {
        let mut f = two_windows();
        draw(
            &mut f.comp,
            &f.conn_a,
            &mut f.queue_a,
            &mut f.client_a,
            (800, 600),
        );
        f.manager.reconcile(&mut f.comp.state);
        assert!(f.manager.resize_window(f.id_a, 500, 400));
        // The client acks without drawing: its committed size is unchanged.
        pump(&mut f.comp, &mut f.queue_a, &mut f.client_a, |c| {
            c.configure_sizes.last() == Some(&(500, 400))
        });
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(size(&f, f.id_a), (500, 400));
        // Told 500x400, it draws 600x450 (say, its minimum): that is its size.
        draw(
            &mut f.comp,
            &f.conn_a,
            &mut f.queue_a,
            &mut f.client_a,
            (600, 450),
        );
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(size(&f, f.id_a), (600, 450));
    }

    #[test]
    fn a_resize_the_client_has_not_acked_is_not_undone() {
        let mut f = two_windows();
        draw(
            &mut f.comp,
            &f.conn_a,
            &mut f.queue_a,
            &mut f.client_a,
            (800, 600),
        );
        f.manager.reconcile(&mut f.comp.state);
        assert!(f.manager.resize_window(f.id_a, 500, 400));
        // The client draws for its last configure before it reads the new one.
        attach(&f.queue_a, &f.client_a, (820, 610));
        f.queue_a.flush().unwrap();
        f.comp.pump();
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(size(&f, f.id_a), (500, 400));
    }

    /// Mosaic (#1722): restore a window from maximized or tiled whose client
    /// draws once more for the old state, at another size, before it answers.
    /// No managed buffer is a size the client chose: nothing moves.
    fn mosaic_restore_with_a_late_buffer(tiled: bool) {
        let mut f = layout_windows();
        assert!(f.manager.resize_window(f.id_a, 500, 400));
        assert!(f.manager.resize_window(f.id_b, 300, 200));
        let draw_a = |f: &mut Fixture, size| {
            draw(
                &mut f.comp,
                &f.conn_a,
                &mut f.queue_a,
                &mut f.client_a,
                size,
            );
            f.manager.reconcile(&mut f.comp.state);
        };
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        draw_a(&mut f, (500, 400));
        draw(
            &mut f.comp,
            &f.conn_b,
            &mut f.queue_b,
            &mut f.client_b,
            (300, 200),
        );
        f.manager.set_mosaic(true);
        f.manager.reconcile(&mut f.comp.state);
        let before = (real_rect(&f, f.id_a), real_rect(&f, f.id_b));

        let (shown, late) = if tiled {
            assert!(f
                .manager
                .set_tiled(&mut f.comp.state, f.id_a, TileSide::Left));
            ((640, 768), (640, 740))
        } else {
            assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, true));
            ((1280, 768), (1280, 740))
        };
        f.manager.reconcile(&mut f.comp.state);
        // The client reads the configure, then draws for it.
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        draw_a(&mut f, shown);

        if tiled {
            assert!(f.manager.restore_window(f.id_a));
        } else {
            assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, false));
        }
        f.manager.reconcile(&mut f.comp.state);
        let rects = |f: &Fixture| (real_rect(f, f.id_a), real_rect(f, f.id_b));
        assert_eq!(rects(&f), before, "not answered yet");
        // Drawn before the client reads the restore.
        draw_a(&mut f, late);
        assert_eq!(rects(&f), before, "a late buffer");
        draw_a(&mut f, (500, 400));
        assert_eq!(rects(&f), before, "answered");
        assert_eq!(f.manager.mosaic_summary()["shrink"], 1000);
    }

    /// The late buffer has another size than the last one the window
    /// covered the screen with.
    #[test]
    fn mosaic_ignores_a_late_maximized_buffer_after_a_restore() {
        mosaic_restore_with_a_late_buffer(false);
    }

    /// A tiled window never covered the screen.
    #[test]
    fn mosaic_ignores_a_late_tiled_buffer_after_a_restore() {
        mosaic_restore_with_a_late_buffer(true);
    }

    #[test]
    fn a_client_that_resizes_itself_again_keeps_getting_what_it_drew() {
        // Run 46196257385: Papers grew to 1280x1280 for a document, then
        // drew 600x600 again; its rect stayed the first adopted size.
        let mut f = two_windows();
        for drawn in [(800, 600), (1000, 700), (800, 600), (900, 650)] {
            draw(
                &mut f.comp,
                &f.conn_a,
                &mut f.queue_a,
                &mut f.client_a,
                drawn,
            );
            f.manager.reconcile(&mut f.comp.state);
            assert_eq!(size(&f, f.id_a), drawn);
        }
    }
}
#[test]
fn show_desktop_hides_the_workspace_and_brings_it_back_in_order() {
    use tuna_shell_control::WindowAction;
    let mut f = two_windows();
    let order: Vec<u64> = f.manager.stacking_order().to_vec();
    // The id is ignored: show-desktop needs no window.
    assert!(f
        .manager
        .window_action(&mut f.comp.state, 0, WindowAction::ToggleShowDesktop));
    assert!(f.manager.is_minimized(f.id_a) && f.manager.is_minimized(f.id_b));
    assert!(f.manager.visible_windows().is_empty());
    assert_eq!(f.manager.model().focused(), None);
    assert!(f
        .manager
        .showing_desktop(f.manager.model().active_workspace()));
    // Again: both come back, stacked as before, the top one focused.
    assert!(f
        .manager
        .window_action(&mut f.comp.state, 0, WindowAction::ToggleShowDesktop));
    assert!(!f.manager.is_minimized(f.id_a) && !f.manager.is_minimized(f.id_b));
    assert_eq!(f.manager.stacking_order(), order.as_slice());
    assert_eq!(f.manager.model().focused(), order.last().copied());
}

#[test]
fn show_desktop_keeps_hidden_windows_hidden_and_activation_ends_it() {
    use tuna_shell_control::WindowAction;
    let mut f = two_windows();
    assert!(f.manager.minimize(&mut f.comp.state, f.id_a));
    assert!(f
        .manager
        .window_action(&mut f.comp.state, 0, WindowAction::ToggleShowDesktop));
    // Activating the window show-desktop hid ends it (mutter).
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    assert!(!f
        .manager
        .showing_desktop(f.manager.model().active_workspace()));
    assert!(!f.manager.is_minimized(f.id_b));
    // Alpha was hidden before: it stays hidden.
    assert!(f.manager.is_minimized(f.id_a));
}

#[test]
fn fullscreen_raise_and_lower_keys_follow_mutter() {
    use tuna_shell_control::WindowAction;
    let mut f = two_windows();
    let top = *f.manager.stacking_order().last().unwrap();
    let bottom = *f.manager.stacking_order().first().unwrap();
    assert!(f
        .manager
        .window_action(&mut f.comp.state, top, WindowAction::ToggleFullscreen));
    assert_eq!(f.manager.window_layout(top), Some(WindowLayout::Fullscreen));
    assert!(f
        .manager
        .window_action(&mut f.comp.state, top, WindowAction::ToggleFullscreen));
    assert_eq!(f.manager.window_layout(top), Some(WindowLayout::Floating));
    // Lower sends the top window under the other; Raise brings it back.
    assert!(f
        .manager
        .window_action(&mut f.comp.state, top, WindowAction::Lower));
    assert_eq!(f.manager.stacking_order().first(), Some(&top));
    assert!(f
        .manager
        .window_action(&mut f.comp.state, top, WindowAction::Raise));
    assert_eq!(f.manager.stacking_order().last(), Some(&top));
    // raise-or-lower: on top it lowers; covered by an overlapping
    // window it raises (alpha and beta overlap).
    assert!(f
        .manager
        .window_action(&mut f.comp.state, top, WindowAction::RaiseOrLower));
    assert_eq!(f.manager.stacking_order().last(), Some(&bottom));
    assert!(f
        .manager
        .window_action(&mut f.comp.state, top, WindowAction::RaiseOrLower));
    assert_eq!(f.manager.stacking_order().last(), Some(&top));
}

#[test]
fn partial_maximize_and_move_to_place_use_the_work_area() {
    use tuna_shell_control::{WindowAction, WindowPlace};
    let mut f = layout_windows();
    let id = f.id_a;
    let before = f.manager.geometry(id).unwrap();
    let (width, height) = {
        let primary = f.comp.state.primary_size();
        (primary.w, primary.h)
    };
    let top = tuna_compositor::windows::WORK_AREA_TOP;
    assert!(f
        .manager
        .window_action(&mut f.comp.state, id, WindowAction::MaximizeVertically));
    let tall = f.manager.geometry(id).unwrap();
    assert_eq!((tall.loc.y, tall.size.h), (top, height - top));
    assert_eq!((tall.loc.x, tall.size.w), (before.loc.x, before.size.w));
    assert_eq!(f.manager.window_layout(id), Some(WindowLayout::Floating));
    assert!(f
        .manager
        .window_action(&mut f.comp.state, id, WindowAction::MaximizeVertically));
    assert_eq!(f.manager.geometry(id).unwrap(), before);
    assert!(f
        .manager
        .window_action(&mut f.comp.state, id, WindowAction::MaximizeHorizontally));
    let wide = f.manager.geometry(id).unwrap();
    assert_eq!((wide.loc.x, wide.size.w), (0, width));
    assert!(f
        .manager
        .window_action(&mut f.comp.state, id, WindowAction::MaximizeHorizontally));
    assert_eq!(f.manager.geometry(id).unwrap(), before);
    // Corners, sides and the centre keep the size (mutter's gravities).
    let place = |f: &mut Fixture, place| {
        assert!(f
            .manager
            .window_action(&mut f.comp.state, id, WindowAction::MoveTo { place }));
        let g = f.manager.geometry(id).unwrap();
        assert_eq!(g.size, before.size);
        (g.loc.x, g.loc.y)
    };
    assert_eq!(
        place(&mut f, WindowPlace::SouthEast),
        (width - before.size.w, height - before.size.h)
    );
    assert_eq!(place(&mut f, WindowPlace::NorthWest), (0, top));
    assert_eq!(
        place(&mut f, WindowPlace::East),
        (width - before.size.w, top)
    );
    assert_eq!(
        place(&mut f, WindowPlace::Center),
        (
            (width - before.size.w) / 2,
            top + (height - top - before.size.h) / 2
        )
    );
}

#[test]
fn move_to_monitor_follows_the_neighbouring_output() {
    use tuna_shell_control::{Direction, WindowAction};
    let mut f = layout_windows();
    let primary = f.comp.state.primary_size();
    f.comp.state.add_output("secondary", None, 1024, 768);
    let outputs = f.comp.state.output_slices();
    let secondary = outputs.iter().find(|(n, _)| n == "secondary").unwrap().1;
    assert_eq!(secondary.loc.x, primary.w, "secondary sits to the right");
    let id = f.id_a;
    // Nothing to the left of the primary: no move.
    let before = f.manager.geometry(id).unwrap();
    assert!(!f.manager.window_action(
        &mut f.comp.state,
        id,
        WindowAction::MoveToMonitor {
            direction: Direction::Left
        }
    ));
    assert_eq!(f.manager.geometry(id).unwrap(), before);
    // Right: onto the secondary, kept wholly inside it.
    assert!(f.manager.window_action(
        &mut f.comp.state,
        id,
        WindowAction::MoveToMonitor {
            direction: Direction::Right
        }
    ));
    let moved = f.manager.geometry(id).unwrap();
    assert!(secondary.contains_rect(moved), "{moved:?} in {secondary:?}");
    assert_eq!(f.manager.preferred_output(id), Some("secondary"));
    // A maximized window maximizes on the monitor it moved to.
    assert!(f.manager.set_maximized(&mut f.comp.state, id, true));
    let maximized = f.manager.geometry(id).unwrap();
    assert_eq!(maximized.loc.x, secondary.loc.x);
    assert_eq!(maximized.size.w, secondary.size.w);
    assert!(f.manager.window_action(
        &mut f.comp.state,
        id,
        WindowAction::MoveToMonitor {
            direction: Direction::Left
        }
    ));
    let back = f.manager.geometry(id).unwrap();
    assert_eq!(f.manager.window_layout(id), Some(WindowLayout::Maximized));
    assert_eq!((back.loc.x, back.size.w), (0, primary.w));
}

/// Mosaic (experiment, `org.tuna.shell.mosaic`): the manager moves its
/// floating windows to `mosaic_layout`'s arrangement, keeps their sizes,
/// floats the newest one when it does not fit, and stands aside in
/// scroll mode.
#[test]
fn mosaic_arranges_floating_windows_without_overlap() {
    let mut f = layout_windows();
    assert!(f.manager.resize_window(f.id_a, 500, 400));
    assert!(f.manager.resize_window(f.id_b, 300, 200));
    assert!(!f.manager.mosaic_enabled());
    let before = f.manager.geometry(f.id_a);
    f.manager.reconcile(&mut f.comp.state);
    // Off by default: GNOME placement stands.
    assert_eq!(f.manager.geometry(f.id_a), before);

    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    // Work area 1280x768 from y 32; one row 500 + 8 + 300 wide, centred
    // inside an 8px margin, the shorter window centred in the row.
    let (first, second) = (f.id_a.min(f.id_b), f.id_a.max(f.id_b));
    let rect = |m: &WindowManager, id| {
        let g = m.geometry(id).unwrap();
        (g.loc.x, g.loc.y, g.size.w, g.size.h)
    };
    let (wide, narrow) = if first == f.id_a {
        ((236, 216, 500, 400), (744, 316, 300, 200))
    } else {
        ((544, 216, 500, 400), (236, 316, 300, 200))
    };
    assert_eq!(rect(&f.manager, f.id_a), wide);
    assert_eq!(rect(&f.manager, f.id_b), narrow);
    let summary = f.manager.mosaic_summary();
    assert_eq!(summary["tiled"], serde_json::json!([first, second]));
    assert_eq!(summary["work_area"], serde_json::json!([0, 32, 1280, 768]));

    // Too wide to fit at its own size: both shrink together toward
    // their minimum (360x240 here, capped at their own size) and nothing
    // overflows (#1720).
    assert!(f.manager.resize_window(second, 1300, 200));
    f.manager.reconcile(&mut f.comp.state);
    let summary = f.manager.mosaic_summary();
    assert_eq!(summary["overflow"], serde_json::json!([]));
    let shrink = summary["shrink"].as_u64().unwrap();
    assert!(shrink < 1000, "{summary}");
    let (_, _, w2, h2) = rect(&f.manager, second);
    let (_, _, w1, h1) = rect(&f.manager, first);
    assert!((360..1300).contains(&w2) && h2 == 200, "{w2}x{h2}");
    assert!(
        (360..=500).contains(&w1) && (240..=400).contains(&h1),
        "{w1}x{h1}"
    );
    let (g1, g2) = (
        f.manager.geometry(first).unwrap(),
        f.manager.geometry(second).unwrap(),
    );
    let work = smithay::utils::Rectangle::<i32, smithay::utils::Logical>::new(
        (0, 32).into(),
        (1280, 768).into(),
    );
    assert!(!g1.overlaps(g2), "{g1:?} overlaps {g2:?}");
    assert!(
        work.contains_rect(g1) && work.contains_rect(g2),
        "{g1:?} {g2:?}"
    );
    assert_eq!(
        summary["own_sizes"][second.to_string()],
        serde_json::json!([1300, 200]),
        "Mosaic's request is not the window's own size"
    );

    // A fixed-size window (minimum = maximum) that is too wide cannot
    // shrink: it floats centred at its own size, and the other window
    // grows back to its own size alone.
    assert_eq!(second, f.id_b);
    {
        let toplevel = f.client_b.toplevel.as_ref().unwrap();
        toplevel.set_min_size(1300, 200);
        toplevel.set_max_size(1300, 200);
        f.client_b.surface.as_ref().unwrap().commit();
    }
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.manager.reconcile(&mut f.comp.state);
    let summary = f.manager.mosaic_summary();
    assert_eq!(
        summary["overflow"],
        serde_json::json!([second]),
        "{summary}"
    );
    assert_eq!(summary["shrink"], serde_json::json!(1000));
    assert_eq!(rect(&f.manager, second), (0, 316, 1300, 200));
    let alone = f.manager.geometry(first).unwrap();
    assert_eq!(
        (
            alone.loc.x * 2 + alone.size.w,
            alone.loc.y * 2 + alone.size.h
        ),
        (1280, 2 * 32 + 768),
        "a lone window is centred in the work area"
    );

    // Scroll mode wins while it is on.
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.mosaic_summary()["active"], false);
}

/// Mosaic (experiment, #2037): the least recently used window shrinks
/// first. Focus alone resizes nothing; the next layout follows it. A
/// dialog's use counts as its parent's.
#[test]
fn mosaic_shrinks_the_least_recently_used_window_first() {
    let mut f = layout_windows();
    let size = |f: &Fixture, id| {
        let size = f.manager.geometry(id).unwrap().size;
        (size.w, size.h)
    };
    assert!(f.manager.resize_window(f.id_a, 800, 600));
    assert!(f.manager.resize_window(f.id_b, 800, 600));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    let summary = f.manager.mosaic_summary();
    assert_eq!(summary["overflow"], serde_json::json!([]), "{summary}");
    assert_eq!(size(&f, f.id_a), (800, 600), "{summary}");
    assert_eq!(size(&f, f.id_b), (448, 312), "{summary}");

    // Clicking the shrunk window does not resize it under the pointer.
    let before = (f.manager.geometry(f.id_a), f.manager.geometry(f.id_b));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(
        (f.manager.geometry(f.id_a), f.manager.geometry(f.id_b)),
        before
    );

    // The next layout, here for minimizing and restoring alpha, ranks the
    // windows by their use since.
    assert!(f.manager.minimize(&mut f.comp.state, f.id_a));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(size(&f, f.id_b), (800, 600), "alone, it grows back");
    // Focusing alpha restores it; a dialog of beta's is used after that.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    let (dialog, _keep_alive) = open_beta_dialog(&mut f);
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    assert!(f.manager.minimize(&mut f.comp.state, f.id_a));
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    assert!(f.manager.focus(&mut f.comp.state, Some(dialog)));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(size(&f, f.id_b), (800, 600));
    assert_eq!(size(&f, f.id_a), (448, 312));
}

/// Mosaic (experiment, #1722): of two overflowing windows only one floats
/// centred in front; the other is stashed along the bottom edge, and
/// focusing it swaps them.
#[test]
fn mosaic_stashes_overflowing_windows_and_focus_brings_one_forward() {
    let mut f = layout_windows();
    for (client, conn, queue) in [
        (&mut f.client_a, &f.conn_a, &mut f.queue_a),
        (&mut f.client_b, &f.conn_b, &mut f.queue_b),
    ] {
        let toplevel = client.toplevel.as_ref().unwrap();
        toplevel.set_min_size(1300, 200);
        toplevel.set_max_size(1300, 200);
        client.surface.as_ref().unwrap().commit();
        sync_client(&mut f.comp, conn, queue, client);
    }
    assert!(f.manager.resize_window(f.id_a, 1300, 200));
    assert!(f.manager.resize_window(f.id_b, 1300, 200));
    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    let summary = f.manager.mosaic_summary();
    assert_eq!(
        summary["overflow"].as_array().unwrap().len(),
        2,
        "{summary}"
    );
    let front = summary["front"].as_u64().unwrap();
    let stashed = f.id_a.min(f.id_b) + f.id_a.max(f.id_b) - front;
    let stash = summary["stash"].as_array().unwrap();
    assert_eq!(stash.len(), 1, "{summary}");
    assert_eq!(stash[0]["id"], serde_json::json!(stashed));
    // About 256 px wide, flush with the bottom edge of the work area.
    let rect = stash[0]["rect"].as_array().unwrap();
    assert_eq!(rect[2], serde_json::json!(256), "{summary}");
    assert_eq!(
        rect[1].as_i64().unwrap() + rect[3].as_i64().unwrap(),
        800 - 8
    );
    let geometry = |m: &WindowManager, id| {
        let g = m.geometry(id).unwrap();
        (g.loc.x, g.loc.y, g.size.w, g.size.h)
    };
    // The slot only changes where the window is drawn and picked: its
    // real geometry stays its full size, centred on screen.
    let (slot_x, slot_y, slot_w, slot_h) = (
        rect[0].as_i64().unwrap() as i32,
        rect[1].as_i64().unwrap() as i32,
        rect[2].as_i64().unwrap() as i32,
        rect[3].as_i64().unwrap() as i32,
    );
    assert!(slot_x >= 0 && slot_y >= 32, "{summary}");
    assert!(
        slot_x + slot_w <= 1280 && slot_y + slot_h <= 800,
        "{summary}"
    );
    let (drawn, scale) = f.manager.mosaic_stash(stashed).unwrap();
    assert_eq!(
        (drawn.loc.x, drawn.loc.y, drawn.size.w, drawn.size.h),
        (slot_x, slot_y, slot_w, slot_h)
    );
    assert!((scale - 256.0 / 1300.0).abs() < 0.002, "{scale}");
    assert!(f.manager.mosaic_stash(front).is_none());
    assert_eq!(geometry(&f.manager, stashed), (0, 316, 1300, 200));
    assert_eq!(geometry(&f.manager, front), (0, 316, 1300, 200));
    let slot_center = (
        f64::from(slot_x + slot_w / 2),
        f64::from(slot_y + slot_h / 2),
    )
        .into();
    assert_eq!(f.manager.window_at(slot_center), Some(stashed));

    // Focusing the stashed window brings it forward, stashes the other.
    assert!(f.manager.focus(&mut f.comp.state, Some(stashed)));
    f.manager.reconcile(&mut f.comp.state);
    let summary = f.manager.mosaic_summary();
    assert_eq!(summary["front"], serde_json::json!(stashed), "{summary}");
    assert_eq!(summary["stash"][0]["id"], serde_json::json!(front));
    assert!(f.manager.mosaic_stash(stashed).is_none());
    assert!(f.manager.mosaic_stash(front).is_some());
    assert_eq!(geometry(&f.manager, stashed), (0, 316, 1300, 200));
    assert_eq!(geometry(&f.manager, front), (0, 316, 1300, 200));
    assert_eq!(f.manager.window_at(slot_center), Some(front));
}

/// Mosaic (experiment, #1722): stashed transients keep their slot below a
/// maximized window that covers the work area, and take no input there.
#[test]
fn mosaic_keeps_the_stash_below_a_covering_window() {
    let mut f = layout_windows();
    for (client, conn, queue) in [
        (&mut f.client_a, &f.conn_a, &mut f.queue_a),
        (&mut f.client_b, &f.conn_b, &mut f.queue_b),
    ] {
        let toplevel = client.toplevel.as_ref().unwrap();
        toplevel.set_min_size(1300, 200);
        toplevel.set_max_size(1300, 200);
        client.surface.as_ref().unwrap().commit();
        sync_client(&mut f.comp, conn, queue, client);
    }
    assert!(f.manager.resize_window(f.id_a, 1300, 200));
    assert!(f.manager.resize_window(f.id_b, 1300, 200));
    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    let summary = f.manager.mosaic_summary();
    let front = summary["front"].as_u64().unwrap();
    let stash = &summary["stash"][0];
    let stashed = stash["id"].as_u64().unwrap();
    let stash_before = summary["stash"].clone();
    let rect = stash["rect"].as_array().unwrap();
    let slot_center = (
        f64::from(rect[0].as_i64().unwrap() as i32 + rect[2].as_i64().unwrap() as i32 / 2),
        f64::from(rect[1].as_i64().unwrap() as i32 + rect[3].as_i64().unwrap() as i32 / 2),
    )
        .into();
    assert!(f.manager.mosaic_stash(stashed).is_some());
    let stashed_geometry = f.manager.geometry(stashed).unwrap();
    let front_geometry = f.manager.geometry(front).unwrap();

    assert!(f.manager.set_maximized(&mut f.comp.state, front, true));
    f.manager.reconcile(&mut f.comp.state);

    // Still a miniature behind the window while that grows over it, never
    // a full-size window.
    assert!(f.manager.mosaic_drawn_stash(stashed).is_some());
    assert!(f.manager.mosaic_stash_covered(stashed));
    assert_eq!(drawn_order(&f), [stashed, front]);
    assert_eq!(f.manager.window_at(slot_center), Some(front));
    assert_eq!(f.manager.geometry(stashed).unwrap(), stashed_geometry);
    assert_eq!(f.manager.mosaic_summary()["stash"], stash_before);

    assert!(f.manager.set_maximized(&mut f.comp.state, front, false));
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.mosaic_stash(stashed).is_some());
    assert!(!f.manager.mosaic_stash_covered(stashed));
    assert_eq!(f.manager.geometry(stashed).unwrap(), stashed_geometry);
    assert_eq!(f.manager.geometry(front).unwrap(), front_geometry);
    assert_eq!(f.manager.mosaic_summary()["stash"], stash_before);
}

/// `id`'s position and size as drawn this frame.
fn drawn(f: &Fixture, id: u64) -> smithay::utils::Rectangle<i32, smithay::utils::Logical> {
    f.manager.render_geometry(id).expect("window is mapped")
}

/// Alpha 500x400 and beta 300x200 tiled in one row, at rest.
fn mosaic_row() -> Fixture {
    let mut f = layout_windows();
    f.manager.set_motion_allowed(true);
    assert!(f.manager.resize_window(f.id_a, 500, 400));
    assert!(f.manager.resize_window(f.id_b, 300, 200));
    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    f
}

/// Step Mosaic's springs at 60 Hz until they land.
fn mosaic_land(f: &mut Fixture) {
    let mut frames = 0;
    while f.manager.step_mosaic(1.0 / 60.0) {
        frames += 1;
        assert!(frames < 60, "never settled");
    }
    assert!(!f.manager.mosaic_animating());
    for id in [f.id_a, f.id_b] {
        assert_eq!(f.manager.render_geometry(id), f.manager.geometry(id));
    }
}

/// Mosaic's moves and resizes spring (#2035): geometry and configure are
/// at the target at once, the drawn window trails it and lands on it, and
/// a retarget mid-flight goes on from where it is drawn.
#[test]
fn mosaic_springs_windows_to_their_new_places() {
    let mut f = mosaic_row();
    // Windows joining the arrangement appear in their place.
    assert!(!f.manager.mosaic_animating());
    let (a, b) = (f.id_a, f.id_b);
    let start = (drawn(&f, a), drawn(&f, b));

    // Beta grows past the room there is: both shrink and move.
    assert!(f.manager.resize_window(b, 1300, 200));
    let wide = drawn(&f, b);
    f.manager.reconcile(&mut f.comp.state);
    let target = f.manager.geometry(a).expect("alpha is mapped");
    assert_ne!(target, start.0);
    assert!(f.manager.mosaic_animating());
    assert_eq!((drawn(&f, a), drawn(&f, b)), (start.0, wide));
    // An idle session's long last frame does not eat the animation.
    assert!(f.manager.step_mosaic(10.0));
    assert_eq!(drawn(&f, a), start.0);
    assert!(f.manager.step_mosaic(0.05));
    let mid = drawn(&f, a);
    let between = |v: i32, p: i32, q: i32| v > p.min(q) && v < p.max(q);
    assert!(between(mid.loc.x, start.0.loc.x, target.loc.x), "{mid:?}");
    assert!(between(mid.size.w, 500, target.size.w), "{mid:?}");
    assert!(between(drawn(&f, b).size.w, 1300, 360), "{mid:?}");
    assert_eq!(f.manager.geometry(a), Some(target));
    // The client's 500x400 buffer is drawn scaled to the spring's size.
    let scale = f.manager.mosaic_scale(a, (500, 400).into());
    assert_eq!(
        scale,
        Some((f64::from(mid.size.w) / 500.0, f64::from(mid.size.h) / 400.0))
    );

    // Back to the row mid-flight: no jump, then home.
    assert!(f.manager.resize_window(b, 300, 200));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(drawn(&f, a), mid);
    mosaic_land(&mut f);
    assert_eq!(drawn(&f, a), start.0);
    assert_eq!(f.manager.mosaic_scale(a, (500, 400).into()), None);
}

/// Opening, overflowing and closing a window spring the ones already
/// there (#2035); the window that opens appears in its place.
#[test]
fn mosaic_springs_on_open_overflow_and_close() {
    let mut f = mosaic_row();
    let row = drawn(&f, f.id_a);
    // Overflow: beta floats to the centre, alpha moves to fill the room.
    fix_beta_size(&mut f, (1000, 700));
    let from = drawn(&f, f.id_b);
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(
        f.manager.mosaic_summary()["overflow"],
        serde_json::json!([f.id_b])
    );
    assert_eq!((drawn(&f, f.id_a), drawn(&f, f.id_b)), (row, from));
    assert_ne!(f.manager.geometry(f.id_b), Some(from));
    mosaic_land(&mut f);

    // Open: beta comes back from being minimized, beside alpha.
    assert!(f.manager.minimize(&mut f.comp.state, f.id_b));
    fix_beta_size(&mut f, (300, 200));
    f.manager.reconcile(&mut f.comp.state);
    mosaic_land(&mut f);
    let alone = drawn(&f, f.id_a);
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(drawn(&f, f.id_a), alone);
    assert_ne!(f.manager.geometry(f.id_a), Some(alone));
    assert_eq!(Some(drawn(&f, f.id_b)), f.manager.geometry(f.id_b));
    mosaic_land(&mut f);
    assert_eq!(drawn(&f, f.id_a), row);

    // Close: alpha springs back to the centre.
    f.client_b
        .toplevel
        .take()
        .expect("beta's toplevel")
        .destroy();
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.geometry(f.id_b).is_none());
    assert_eq!(drawn(&f, f.id_a), row);
    assert_eq!(f.manager.geometry(f.id_a), Some(alone));
    while f.manager.step_mosaic(1.0 / 60.0) {}
    assert_eq!(drawn(&f, f.id_a), alone);
}

/// Swapped from the keyboard (#2034), both windows spring to each other's
/// place (#2035).
#[test]
fn mosaic_springs_windows_swapped_from_the_keyboard() {
    let mut f = mosaic_row();
    let before = (drawn(&f, f.id_a), drawn(&f, f.id_b));
    assert!(before.0.loc.x < before.1.loc.x);
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    for key in [
        SUPER_LEFT_KEYCODE,
        CTRL_LEFT_KEYCODE,
        SHIFT_LEFT_KEYCODE,
        ARROW_LEFT_KEYCODE,
    ] {
        press(&mut f.manager, &mut f.comp, key);
    }
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!((drawn(&f, f.id_a), drawn(&f, f.id_b)), before);
    mosaic_land(&mut f);
    assert!(drawn(&f, f.id_b).loc.x < drawn(&f, f.id_a).loc.x);
}

/// A stashed window comes forward on a spring from its miniature; the one
/// it swaps with is in its slot at once (#2035).
#[test]
fn mosaic_springs_a_stashed_window_forward_from_its_miniature() {
    let (mut f, front, stashed) = mosaic_two_overflowing((1300, 700), (1300, 700));
    f.manager.set_motion_allowed(true);
    let (slot, _) = f.manager.mosaic_stash(stashed).unwrap();
    let place = f.manager.geometry(stashed).unwrap();
    assert!(!f.manager.mosaic_animating());

    assert!(f.manager.focus(&mut f.comp.state, Some(stashed)));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.mosaic_stash(stashed), None);
    assert!(f.manager.mosaic_stash(front).is_some());
    assert_eq!(f.manager.geometry(stashed), Some(place));
    assert_eq!(drawn(&f, stashed), slot);
    assert_eq!(f.manager.mosaic_drawn_stash(front).unwrap().0, slot);

    f.manager.step_mosaic(0.0);
    assert!(f.manager.step_mosaic(0.05));
    let now = drawn(&f, stashed);
    assert!(
        slot.size.w < now.size.w && now.size.w < place.size.w,
        "{now:?}"
    );
    // Sent back on its way, it is in its slot at once.
    assert!(f.manager.focus(&mut f.comp.state, Some(front)));
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.mosaic_stash(stashed).is_some());
    assert_eq!(Some(drawn(&f, stashed)), f.manager.geometry(stashed));
    assert_eq!(drawn(&f, front), slot);
    while f.manager.step_mosaic(1.0 / 60.0) {}
    assert_eq!(Some(drawn(&f, front)), f.manager.geometry(front));

    // Minimized from its slot, it does not spring to where nothing shows it.
    assert!(f.manager.minimize(&mut f.comp.state, stashed));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(Some(drawn(&f, stashed)), f.manager.geometry(stashed));
}

/// Without motion (Reduced Motion or `enable-animations` off) Mosaic
/// snaps, a move already in flight included (#2035).
#[test]
fn mosaic_snaps_without_motion() {
    use tuna_shell_control::MotionPolicy;
    for policy in [
        MotionPolicy::from_gnome(true, true, 1.0),
        MotionPolicy::from_gnome(false, false, 1.0),
    ] {
        let mut f = mosaic_row();
        assert!(f.manager.resize_window(f.id_b, 400, 200));
        f.manager.reconcile(&mut f.comp.state);
        f.manager.step_mosaic(0.0);
        assert!(f.manager.step_mosaic(0.05));
        assert_ne!(Some(drawn(&f, f.id_a)), f.manager.geometry(f.id_a));
        f.manager.set_motion_allowed(policy.allows_motion());
        assert!(!f.manager.mosaic_animating());
        assert_eq!(Some(drawn(&f, f.id_a)), f.manager.geometry(f.id_a));

        let before = drawn(&f, f.id_a);
        assert!(f.manager.resize_window(f.id_b, 300, 200));
        f.manager.reconcile(&mut f.comp.state);
        assert!(!f.manager.mosaic_animating());
        assert_ne!(drawn(&f, f.id_a), before);
        assert_eq!(Some(drawn(&f, f.id_a)), f.manager.geometry(f.id_a));
        assert!(!f.manager.step_mosaic(0.05));
    }
}

/// The state file tells a spring from a snap (#2035): `drawn` has where
/// each window still on its way is, `spring_frames` counts the frames that
/// left one there. Without motion neither changes.
#[test]
fn mosaic_state_reports_the_springs() {
    let state = |f: &Fixture| {
        let summary = f.manager.mosaic_summary();
        let frames = summary["spring_frames"].as_u64().expect("a frame count");
        (summary["drawn"].clone(), frames)
    };
    let mut f = mosaic_row();
    let at_rest = serde_json::json!({});
    assert_eq!(state(&f), (at_rest.clone(), 0));

    assert!(f.manager.resize_window(f.id_b, 400, 200));
    f.manager.reconcile(&mut f.comp.state);
    let start = drawn(&f, f.id_a);
    assert_ne!(f.manager.geometry(f.id_a), Some(start));
    for (frame, dt) in [0.0, 0.05].into_iter().enumerate() {
        assert!(f.manager.step_mosaic(dt));
        let (drawn_at, frames) = state(&f);
        let r = drawn(&f, f.id_a);
        assert_eq!(
            drawn_at[f.id_a.to_string()],
            serde_json::json!([r.loc.x, r.loc.y, r.size.w, r.size.h])
        );
        assert_eq!(frames, frame as u64 + 1);
    }
    assert_ne!(drawn(&f, f.id_a), start);

    mosaic_land(&mut f);
    let (drawn_at, landed) = state(&f);
    assert_eq!(drawn_at, at_rest);
    assert!(landed > 2);

    f.manager.set_motion_allowed(false);
    assert!(f.manager.resize_window(f.id_b, 300, 200));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(state(&f), (at_rest.clone(), landed));
    assert!(!f.manager.step_mosaic(0.05));
    assert_eq!(state(&f), (at_rest, landed));
}

/// A window hidden on its way lands (#2035): nothing unseen keeps the
/// frame loop awake, and it comes back in its place.
#[test]
fn mosaic_lands_a_window_that_is_hidden() {
    use tuna_shell_control::WindowAction;
    let springing = || {
        let mut f = mosaic_row();
        assert!(f.manager.resize_window(f.id_b, 700, 200));
        f.manager.reconcile(&mut f.comp.state);
        f.manager.step_mosaic(0.0);
        assert!(f.manager.step_mosaic(0.05));
        for id in [f.id_a, f.id_b] {
            assert_ne!(f.manager.render_geometry(id), f.manager.geometry(id));
        }
        f
    };

    // Minimized: beta, still shown, springs on.
    let mut f = springing();
    assert!(f.manager.minimize(&mut f.comp.state, f.id_a));
    assert_eq!(Some(drawn(&f, f.id_a)), f.manager.geometry(f.id_a));
    assert_ne!(Some(drawn(&f, f.id_b)), f.manager.geometry(f.id_b));
    assert!(f.manager.mosaic_animating());
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    assert_eq!(Some(drawn(&f, f.id_a)), f.manager.geometry(f.id_a));

    // Show Desktop hides both: nothing is left to animate.
    let mut f = springing();
    assert!(f
        .manager
        .window_action(&mut f.comp.state, 0, WindowAction::ToggleShowDesktop));
    assert!(!f.manager.mosaic_animating());
    assert!(f
        .manager
        .window_action(&mut f.comp.state, 0, WindowAction::ToggleShowDesktop));
    for id in [f.id_a, f.id_b] {
        assert_eq!(f.manager.render_geometry(id), f.manager.geometry(id));
    }

    // Moved to a workspace out of view: the next frame lands it.
    let mut f = springing();
    assert!(f.manager.move_to_workspace(&mut f.comp.state, f.id_a, 1));
    assert!(f.manager.step_mosaic(0.01));
    assert_eq!(Some(drawn(&f, f.id_a)), f.manager.geometry(f.id_a));
    assert_ne!(Some(drawn(&f, f.id_b)), f.manager.geometry(f.id_b));
}

/// Draw and commit a buffer of `size` for alpha's (or beta's) window, in a
/// client-side shadow of `shadow` px.
fn draw_window(f: &mut Fixture, beta: bool, size: (i32, i32), shadow: i32) {
    let (conn, queue, client) = if beta {
        (&f.conn_b, &mut f.queue_b, &mut f.client_b)
    } else {
        (&f.conn_a, &mut f.queue_a, &mut f.client_a)
    };
    let xdg = client.xdg_surface.as_ref().unwrap();
    xdg.set_window_geometry(shadow, shadow, size.0, size.1);
    let surface = client.surface.as_ref().unwrap();
    let whole = (size.0 + 2 * shadow, size.1 + 2 * shadow);
    attach_buffer(client, &queue.handle(), surface, whole);
    surface.commit();
    sync_client(&mut f.comp, conn, queue, client);
}

/// Attach a new buffer of `size` to `surface`.
fn attach_buffer(
    client: &Client,
    qh: &QueueHandle<Client>,
    surface: &WlSurface,
    (w, h): (i32, i32),
) {
    use std::os::fd::AsFd;
    use wayland_client::protocol::wl_shm::Format;
    let file = tempfile::tempfile().unwrap();
    file.set_len((w * h * 4) as u64).unwrap();
    let shm = client.shm.as_ref().unwrap();
    let pool = shm.create_pool(file.as_fd(), w * h * 4, qh, ());
    let buffer = pool.create_buffer(0, w, h, w * 4, Format::Argb8888, qh, ());
    surface.attach(Some(&buffer), 0, 0);
}

/// [`mosaic_row`], both clients having drawn their windows with a shadow.
fn mosaic_row_drawn(shadow: i32) -> Fixture {
    let mut f = mosaic_row();
    draw_window(&mut f, false, (500, 400), shadow);
    draw_window(&mut f, true, (300, 200), shadow);
    f.manager.reconcile(&mut f.comp.state);
    mosaic_land(&mut f);
    f
}

/// [`mosaic_row`] with a dialog over beta, on its way after beta grew to
/// 700x200.
#[allow(clippy::type_complexity)]
fn mosaic_springing_dialog() -> (Fixture, u64, (WlSurface, XdgSurface, XdgToplevel)) {
    let mut f = mosaic_row();
    let (dialog, keep) = open_beta_dialog(&mut f);
    assert!(f.manager.resize_window(dialog, 200, 100));
    f.manager.reconcile(&mut f.comp.state);
    mosaic_land(&mut f);
    assert!(f.manager.resize_window(f.id_b, 700, 200));
    f.manager.reconcile(&mut f.comp.state);
    f.manager.step_mosaic(0.0);
    assert!(f.manager.step_mosaic(0.05));
    assert_ne!(
        f.manager.render_geometry(dialog),
        f.manager.geometry(dialog)
    );
    (f, dialog, keep)
}

/// A target that changes on every frame does not hold the springs back:
/// the windows follow it (#2035).
#[test]
fn mosaic_springs_on_while_the_target_changes_every_frame() {
    let mut f = mosaic_row();
    let (a, b) = (f.id_a, f.id_b);
    let (start, mut last) = (drawn(&f, a), drawn(&f, a).loc.x);
    for frame in 1..=30 {
        assert!(f.manager.resize_window(b, 300 + 4 * frame, 200));
        f.manager.reconcile(&mut f.comp.state);
        f.manager.step_mosaic(1.0 / 60.0);
        let x = drawn(&f, a).loc.x;
        assert!(x <= last, "frame {frame}: {x} after {last}");
        last = x;
    }
    let target = f.manager.geometry(a).unwrap().loc.x;
    assert!(target <= start.loc.x - 50);
    assert!(
        last - target < (start.loc.x - target) / 2,
        "alpha is at {last}, from {} to {target}",
        start.loc.x
    );
    let width = drawn(&f, b).size.w;
    assert!(width > 360, "beta is drawn {width} px wide of 420");
}

/// Maximizing, tiling or stretching a window on its way starts the size
/// change where it is drawn, and as large; its dialog springs on (#2035).
#[test]
fn mosaic_size_changes_start_where_a_springing_window_is_drawn() {
    use tuna_shell_control::WindowAction;
    for action in [
        WindowAction::Maximize,
        WindowAction::ToggleTiledLeft,
        WindowAction::ToggleFullscreen,
        WindowAction::MaximizeVertically,
    ] {
        let (mut f, dialog, _keep) = mosaic_springing_dialog();
        f.manager.size_changes_mut().take_requests();
        let (from, over) = (drawn(&f, f.id_b), drawn(&f, dialog));
        assert_ne!(Some(from), f.manager.geometry(f.id_b));
        assert!(f.manager.window_action(&mut f.comp.state, f.id_b, action));
        assert_eq!(drawn(&f, dialog), over, "{action:?}");
        let requests = f.manager.size_changes_mut().take_requests();
        assert_eq!(requests.len(), 1, "{action:?}");
        assert_eq!((requests[0].id, requests[0].old), (f.id_b, from));
        assert_eq!(Some(requests[0].new), f.manager.geometry(f.id_b));
        // The transition draws the window from here on, not its spring.
        assert_eq!(
            f.manager.render_geometry(f.id_b),
            f.manager.geometry(f.id_b)
        );
        while f.manager.step_mosaic(1.0 / 60.0) {}
        assert_eq!(
            f.manager.render_geometry(dialog),
            f.manager.geometry(dialog)
        );
    }
}

/// Where the compositor puts the point `(x, y)` of a window's frame, drawn
/// at `frame` from a buffer of `committed`.
fn on_frame(
    frame: smithay::utils::Rectangle<i32, smithay::utils::Logical>,
    committed: (i32, i32),
    (x, y): (f64, f64),
) -> Point<f64, Logical> {
    (
        f64::from(frame.loc.x) + x * f64::from(frame.size.w) / f64::from(committed.0),
        f64::from(frame.loc.y) + y * f64::from(frame.size.h) / f64::from(committed.1),
    )
        .into()
}

fn assert_local(got: Option<(f64, f64)>, want: (f64, f64)) {
    let (x, y) = got.expect("the pointer is on the surface");
    // wl_fixed carries 1/256 px, and a scaled surface's corner is drawn on
    // a whole pixel.
    assert!(
        (x - want.0).abs() < 0.75 && (y - want.1).abs() < 0.75,
        "the client got {x},{y}, not {want:?}"
    );
}

/// The pointer on a springing window is on what is drawn there: the client
/// gets the coordinates of that point of its surface, moved and scaled as
/// the window is, and hears of it when the window moves under a pointer at
/// rest (#2035).
#[test]
fn mosaic_input_reaches_a_springing_window_where_it_is_drawn() {
    const SHADOW: i32 = 20;
    let mut f = mosaic_row_drawn(SHADOW);
    // Too wide for the row: alpha is asked to shrink, and is drawn on its
    // way there scaled from the 500x400 it has.
    draw_window(&mut f, true, (1300, 200), SHADOW);
    f.manager.reconcile(&mut f.comp.state);
    f.manager.step_mosaic(0.0);
    assert!(f.manager.step_mosaic(0.05));
    let frame = drawn(&f, f.id_a);
    let target = f.manager.geometry(f.id_a).unwrap();
    assert_ne!(frame.loc, target.loc);
    assert!(target.size.w < frame.size.w && frame.size.w < 500);

    let shadow = f64::from(SHADOW);
    let pos = on_frame(frame, (500, 400), (40.0, 30.0));
    assert_eq!(f.manager.window_at(pos), Some(f.id_a));
    f.manager.pointer_motion(&mut f.comp.state, pos, 1);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_local(f.client_a.pointer_local, (40.0 + shadow, 30.0 + shadow));
    // The far end too, where an unscaled offset would be furthest out.
    let pos = on_frame(frame, (500, 400), (490.0, 10.0));
    assert_eq!(f.manager.window_at(pos), Some(f.id_a));
    f.manager.pointer_motion(&mut f.comp.state, pos, 2);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_local(f.client_a.pointer_local, (490.0 + shadow, 10.0 + shadow));

    // The diagnostic rectangle is where the surface is drawn as well.
    let (surface, _) = f.manager.surface_input_state(f.id_a).unwrap();
    let corner = on_frame(frame, (500, 400), (-shadow, -shadow));
    let end = on_frame(frame, (500, 400), (500.0 + shadow, 400.0 + shadow));
    for (got, want) in [
        (surface[0], corner.x),
        (surface[1], corner.y),
        (surface[0] + surface[2], end.x),
        (surface[1] + surface[3], end.y),
    ] {
        assert!((f64::from(got) - want).abs() <= 1.0, "{surface:?}");
    }
    // The shadow is scaled with the window, and takes input as far.
    let edge = on_frame(frame, (500, 400), (500.0 + shadow - 1.0, 10.0));
    assert_eq!(f.manager.window_at(edge), Some(f.id_a));

    // The window moves on under the pointer at rest.
    let pos = on_frame(frame, (500, 400), (250.0, 20.0));
    f.manager.pointer_motion(&mut f.comp.state, pos, 3);
    f.manager.repick_pointer_window(&mut f.comp.state);
    assert!(f.manager.step_mosaic(0.03));
    f.manager.repick_pointer_window(&mut f.comp.state);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    let frame = drawn(&f, f.id_a);
    let local = |at: f64, loc: i32, size: i32, of: f64| {
        (at - f64::from(loc)) * of / f64::from(size) + shadow
    };
    assert_local(
        f.client_a.pointer_local,
        (
            local(pos.x, frame.loc.x, frame.size.w, 500.0),
            local(pos.y, frame.loc.y, frame.size.h, 400.0),
        ),
    );
    // Nothing moved since: the client hears nothing more.
    let motions = f.client_a.pointer_motions;
    f.manager.repick_pointer_window(&mut f.comp.state);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(f.client_a.pointer_motions, motions);
}

/// The client asks for its window menu where it drew the button, and a
/// warp or menu maps through the same point input does (#2035).
#[test]
fn mosaic_surface_points_of_a_springing_window_undo_its_input() {
    let mut f = mosaic_row_drawn(20);
    draw_window(&mut f, true, (1300, 200), 20);
    f.manager.reconcile(&mut f.comp.state);
    f.manager.step_mosaic(0.0);
    assert!(f.manager.step_mosaic(0.05));
    let surface = f.manager.surface_of(f.id_a).unwrap();
    let pos = on_frame(drawn(&f, f.id_a), (500, 400), (123.0, 45.0));
    let local = pos - f.manager.input_origin(f.id_a, &surface, pos);
    let back = f.manager.surface_point(f.id_a, &surface, local).unwrap();
    assert!((back.x - pos.x).abs() < 1e-6 && (back.y - pos.y).abs() < 1e-6);
    assert!((local.x - 143.0).abs() < 1.0 && (local.y - 65.0).abs() < 1.0);
}

/// Without motion windows are at their targets, and so is input, a button
/// held through the change included (#2035).
#[test]
fn mosaic_input_goes_by_the_target_without_motion() {
    let mut f = mosaic_row_drawn(20);
    f.manager.set_motion_allowed(false);
    draw_window(&mut f, true, (700, 200), 20);
    f.manager.reconcile(&mut f.comp.state);
    assert!(!f.manager.mosaic_animating());
    let target = f.manager.geometry(f.id_a).unwrap();
    assert_eq!(drawn(&f, f.id_a), target);
    let surface = f.manager.surface_of(f.id_a).unwrap();
    let pos = (target.loc + Point::from((30, 40))).to_f64();
    assert_eq!(f.manager.window_at(pos), Some(f.id_a));
    assert_eq!(
        f.manager.input_origin(f.id_a, &surface, pos),
        (target.loc - Point::from((20, 20))).to_f64()
    );
    f.manager.pointer_motion(&mut f.comp.state, pos, 1);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(f.client_a.pointer_local, Some((50.0, 60.0)));
}

/// Where focus follows the pointer, windows springing away from under it at
/// rest leave the focus alone until they land (#2035).
#[test]
fn mosaic_springs_past_a_resting_pointer_move_no_focus() {
    let mut f = mosaic_row();
    let (a, frame) = (f.id_a, drawn(&f, f.id_a));
    f.manager.set_focus_policy(policy(FocusMode::Mouse));
    let at = (frame.loc + Point::from((frame.size.w / 2, frame.size.h - 5))).to_f64();
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    assert_eq!(f.manager.model().focused(), Some(a));
    assert!(f.manager.resize_window(f.id_b, 700, 200));
    f.manager.reconcile(&mut f.comp.state);
    let mut left = false;
    while f.manager.step_mosaic(1.0 / 60.0) {
        f.manager.repick_pointer_window(&mut f.comp.state);
        left |= f.manager.window_at(at) != Some(a);
        assert_eq!(f.manager.model().focused(), Some(a));
    }
    assert!(left, "alpha moved away while the windows sprang");
    f.manager.repick_pointer_window(&mut f.comp.state);
    let under = f.manager.window_at(at);
    assert_ne!(under, Some(a));
    assert_eq!(f.manager.model().focused(), under);
}

/// A popup of a springing window stays at its anchor, which is scaled with
/// the window; one opened from it stays beside it (#2035).
#[test]
fn mosaic_keeps_popups_at_their_anchor_while_a_window_springs() {
    use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor as PopupAnchor, Gravity};
    let mut f = mosaic_row_drawn(0);
    let mut parent = f.client_a.xdg_surface.clone().unwrap();
    let mut keep = Vec::new();
    for _ in 0..2 {
        let qh = f.queue_a.handle();
        let base = f.client_a.xdg_base.as_ref().unwrap();
        let positioner = base.create_positioner(&qh, ());
        positioner.set_size(100, 50);
        positioner.set_anchor_rect(200, 100, 1, 1);
        positioner.set_anchor(PopupAnchor::TopLeft);
        positioner.set_gravity(Gravity::BottomLeft);
        let compositor = f.client_a.compositor.as_ref().unwrap();
        let surface = compositor.create_surface(&qh, ());
        let xdg = base.get_xdg_surface(&surface, &qh, surface.clone());
        let popup = xdg.get_popup(Some(&parent), &positioner, &qh, ());
        surface.commit();
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        parent = xdg.clone();
        keep.push((surface, xdg, popup));
    }
    let popups = |f: &Fixture| {
        let mut locs: Vec<_> = f
            .manager
            .placed_popups(&f.comp.state)
            .iter()
            .map(|p| (p.rect.loc.x, p.rect.loc.y))
            .collect();
        locs.sort_unstable();
        locs
    };
    let rest = drawn(&f, f.id_a).loc;
    assert_eq!(
        popups(&f),
        [(rest.x + 100, rest.y + 100), (rest.x + 200, rest.y + 200)]
    );

    draw_window(&mut f, true, (1300, 200), 0);
    f.manager.reconcile(&mut f.comp.state);
    f.manager.step_mosaic(0.0);
    assert!(f.manager.step_mosaic(0.05));
    let frame = drawn(&f, f.id_a);
    assert!(frame.size.w < 500);
    let anchor = on_frame(frame, (500, 400), (200.0, 100.0));
    // Unscaled, it still ends where it is anchored.
    let (x, y) = (anchor.x.round() as i32 - 100, anchor.y.round() as i32);
    assert_eq!(popups(&f), [(x, y), (x + 100, y + 100)]);

    // A button held on the popup keeps to it as it moves along.
    let pos = Point::from((f64::from(x) + 30.0, f64::from(y) + 20.0));
    f.manager.pointer_motion(&mut f.comp.state, pos, 1);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 2);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_local(f.client_a.pointer_local, (30.0, 20.0));
    mosaic_land(&mut f);
    let (left, top) = popups(&f)[0];
    assert_ne!((left, top), (x, y));
    f.manager.pointer_motion(&mut f.comp.state, pos, 3);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_local(
        f.client_a.pointer_local,
        (pos.x - f64::from(left), pos.y - f64::from(top)),
    );
}

/// Where the point `pos` of the screen is on a surface with `shadow` around
/// a window of `committed`, drawn at `frame`.
fn on_surface(
    pos: Point<f64, Logical>,
    frame: smithay::utils::Rectangle<i32, smithay::utils::Logical>,
    committed: (i32, i32),
    shadow: i32,
) -> (f64, f64) {
    let along = |at: f64, loc: i32, size: i32, of: i32| {
        (at - f64::from(loc)) * f64::from(of) / f64::from(size) + f64::from(shadow)
    };
    (
        along(pos.x, frame.loc.x, frame.size.w, committed.0),
        along(pos.y, frame.loc.y, frame.size.h, committed.1),
    )
}

/// A button held since a press on a springing window: the client keeps
/// hearing where the pointer is on its surface as that moves on, lands and
/// after, and the release adds nothing (#2035).
#[test]
fn mosaic_held_button_follows_the_surface_it_was_pressed_on() {
    const BTN_RIGHT: u32 = BTN_LEFT + 1;
    const SHADOW: i32 = 20;
    let mut f = mosaic_row_drawn(SHADOW);
    draw_window(&mut f, true, (1300, 200), SHADOW);
    f.manager.reconcile(&mut f.comp.state);
    f.manager.step_mosaic(0.0);
    assert!(f.manager.step_mosaic(0.05));
    let start = drawn(&f, f.id_a);
    let pos = on_frame(start, (500, 400), (200.0, 100.0));
    f.manager.pointer_motion(&mut f.comp.state, pos, 1);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 2);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(f.client_a.pointer_buttons, [(BTN_LEFT, true)]);
    assert_local(
        f.client_a.pointer_local,
        on_surface(pos, start, (500, 400), SHADOW),
    );

    // Still on its way, and scaled.
    assert!(f.manager.step_mosaic(0.03));
    f.manager.repick_pointer_window(&mut f.comp.state);
    let frame = drawn(&f, f.id_a);
    assert_ne!(frame, start);
    let pos = pos + Point::from((1.0, 0.0));
    f.manager.pointer_motion(&mut f.comp.state, pos, 3);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_local(
        f.client_a.pointer_local,
        on_surface(pos, frame, (500, 400), SHADOW),
    );

    // Landed, where it is not scaled, and with the pointer off the window:
    // the button keeps it there.
    mosaic_land(&mut f);
    let landed = smithay::utils::Rectangle::new(drawn(&f, f.id_a).loc, (500, 400).into());
    for pos in [pos + Point::from((0.0, 1.0)), (5.0, 780.0).into()] {
        f.manager.pointer_motion(&mut f.comp.state, pos, 4);
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        assert_local(
            f.client_a.pointer_local,
            on_surface(pos, landed, (500, 400), SHADOW),
        );
    }

    // A second button changes nothing; the last release ends the hold.
    let pos = pos + Point::from((0.0, 2.0));
    f.manager
        .pointer_button(&mut f.comp.state, BTN_RIGHT, true, 5);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 6);
    f.manager.pointer_motion(&mut f.comp.state, pos, 7);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_RIGHT, false, 8);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_local(
        f.client_a.pointer_local,
        on_surface(pos, landed, (500, 400), SHADOW),
    );
    let motions = f.client_a.pointer_motions;
    f.manager.repick_pointer_window(&mut f.comp.state);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(f.client_a.pointer_motions, motions);
    assert_eq!(f.client_a.pointer_enters, 1);
    let desktop = (5.0, 780.0).into();
    assert_ne!(f.manager.window_at(desktop), Some(f.id_a));
    f.manager.pointer_motion(&mut f.comp.state, desktop, 9);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_eq!(f.client_a.pointer_motions, motions, "nothing holds it");
}

/// A press held on a window's subsurface is as far into that as the
/// pointer is, wherever the window springs (#2035).
#[test]
fn mosaic_held_button_follows_a_subsurface() {
    let mut f = mosaic_row_drawn(0);
    let qh = f.queue_a.handle();
    let parent = f.client_a.surface.clone().unwrap();
    let child = f
        .client_a
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let subcompositor = f.client_a.subcompositor.as_ref().unwrap();
    let role = subcompositor.get_subsurface(&child, &parent, &qh, ());
    role.set_position(100, 50);
    attach_buffer(&f.client_a, &qh, &child, (60, 40));
    child.commit();
    parent.commit();
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);

    draw_window(&mut f, true, (1300, 200), 0);
    f.manager.reconcile(&mut f.comp.state);
    f.manager.step_mosaic(0.0);
    assert!(f.manager.step_mosaic(0.05));
    let pos = on_frame(drawn(&f, f.id_a), (500, 400), (130.0, 70.0));
    f.manager.pointer_motion(&mut f.comp.state, pos, 1);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 2);
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert_local(f.client_a.pointer_local, (30.0, 20.0));

    assert!(f.manager.step_mosaic(0.03));
    for landed in [false, true] {
        if landed {
            mosaic_land(&mut f);
        }
        let mut frame = drawn(&f, f.id_a);
        if landed {
            frame.size = (500, 400).into();
        }
        f.manager.pointer_motion(&mut f.comp.state, pos, 3);
        sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
        let (x, y) = on_surface(pos, frame, (500, 400), 0);
        assert_local(f.client_a.pointer_local, (x - 100.0, y - 50.0));
    }
}

/// Pressed where it is drawn and grabbed there on its way, a springing
/// window lands at its target and moves on from there (#2035).
#[test]
fn mosaic_lands_a_springing_window_when_grabbed() {
    let mut f = mosaic_row();
    assert!(f.manager.resize_window(f.id_b, 700, 200));
    f.manager.reconcile(&mut f.comp.state);
    f.manager.step_mosaic(0.0);
    assert!(f.manager.step_mosaic(0.05));
    let target = f.manager.geometry(f.id_a).unwrap();
    let frame = drawn(&f, f.id_a);
    // The row broke in two: alpha goes up.
    assert!(target.loc.y < frame.loc.y, "{frame:?} to {target:?}");

    // On the window as drawn, past the edge of its target.
    let at = Point::from((
        f64::from(frame.loc.x + frame.size.w / 2),
        f64::from(frame.loc.y + frame.size.h - 5),
    ));
    assert!(!target.to_f64().contains(at));
    assert_eq!(f.manager.window_at(at), Some(f.id_a));
    let surface = f.manager.surface_of(f.id_a).unwrap();
    assert_eq!(
        f.manager.input_origin(f.id_a, &surface, at),
        frame.loc.to_f64()
    );
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 2);
    assert!(f.manager.grab_active());
    assert_eq!(drawn(&f, f.id_a), target);
    f.manager
        .pointer_motion(&mut f.comp.state, at + Point::from((40.0, 30.0)), 3);
    assert_eq!(drawn(&f, f.id_a).loc - target.loc, (40, 30).into());
}

/// A dialog springs in step with the window it is over, and the two land
/// together when either is grabbed (#2035).
#[test]
fn mosaic_springs_a_dialog_along_with_its_window() {
    let offset = |f: &Fixture, dialog| drawn(f, dialog).loc - drawn(f, f.id_b).loc;
    let (mut f, dialog, _keep) = mosaic_springing_dialog();
    let target = f.manager.geometry(dialog).unwrap().loc - f.manager.geometry(f.id_b).unwrap().loc;
    let mut frames = 0;
    while f.manager.step_mosaic(1.0 / 60.0) {
        let off = offset(&f, dialog) - target;
        assert!(off.x.abs() <= 1 && off.y.abs() <= 1, "{off:?} apart");
        frames += 1;
    }
    assert!(frames > 3, "{frames}");

    for grab_dialog in [false, true] {
        let (mut f, dialog, _keep) = mosaic_springing_dialog();
        let id = if grab_dialog { dialog } else { f.id_b };
        f.manager
            .pointer_motion(&mut f.comp.state, (640.0, 400.0).into(), 4);
        assert!(f.manager.window_action(
            &mut f.comp.state,
            id,
            tuna_shell_control::WindowAction::Move
        ));
        assert!(f.manager.grab_active());
        for id in [dialog, f.id_b] {
            assert_eq!(Some(drawn(&f, id)), f.manager.geometry(id));
        }
        // Alpha, on its own, springs on.
        assert_ne!(Some(drawn(&f, f.id_a)), f.manager.geometry(f.id_a));
    }
}

/// Two fixed-size windows of the given sizes with Mosaic on, neither
/// fitting beside the other: `(fixture, front, stashed)`.
fn mosaic_two_overflowing(size_a: (i32, i32), size_b: (i32, i32)) -> (Fixture, u64, u64) {
    let mut f = layout_windows();
    for (client, conn, queue, (w, h)) in [
        (&mut f.client_a, &f.conn_a, &mut f.queue_a, size_a),
        (&mut f.client_b, &f.conn_b, &mut f.queue_b, size_b),
    ] {
        let toplevel = client.toplevel.as_ref().unwrap();
        toplevel.set_min_size(w, h);
        toplevel.set_max_size(w, h);
        client.surface.as_ref().unwrap().commit();
        sync_client(&mut f.comp, conn, queue, client);
    }
    assert!(f.manager.resize_window(f.id_a, size_a.0, size_a.1));
    assert!(f.manager.resize_window(f.id_b, size_b.0, size_b.1));
    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    let summary = f.manager.mosaic_summary();
    let front = summary["front"].as_u64().unwrap();
    assert_eq!(summary["stash"].as_array().unwrap().len(), 1, "{summary}");
    let stashed = summary["stash"][0]["id"].as_u64().unwrap();
    (f, front, stashed)
}

/// `id`'s real rectangle, as `(x, y, w, h)`.
fn real_rect(f: &Fixture, id: u64) -> (i32, i32, i32, i32) {
    let g = f.manager.geometry(id).unwrap();
    (g.loc.x, g.loc.y, g.size.w, g.size.h)
}

/// The centre of `id`'s stash slot.
fn slot_center(f: &Fixture, id: u64) -> Point<f64, Logical> {
    let (slot, _) = f.manager.mosaic_stash(id).expect("a stash slot");
    (
        f64::from(slot.loc.x) + f64::from(slot.size.w) / 2.0,
        f64::from(slot.loc.y) + f64::from(slot.size.h) / 2.0,
    )
        .into()
}

/// The windows this frame draws, bottom to top.
fn drawn_order(f: &Fixture) -> Vec<u64> {
    f.manager.render_entries().iter().map(|e| e.0).collect()
}

/// Mosaic (#1722): a pointer resting on a miniature does not focus it in
/// the modes where focus follows the pointer: the swap would put the other
/// window under the pointer, and swap them back, without end. A press does.
#[test]
fn mosaic_miniature_is_not_focused_by_the_pointer_resting_on_it() {
    for mode in [FocusMode::Sloppy, FocusMode::Mouse] {
        for rest in [false, true] {
            let (mut f, front, stashed) = mosaic_two_overflowing((1300, 700), (1300, 700));
            f.manager.set_focus_policy(FocusPolicy {
                focus_change_on_pointer_rest: rest,
                auto_raise: true,
                ..policy(mode)
            });
            // As the runtime does every tick, each past every deadline.
            let mut now = std::time::Instant::now();
            let mut ticks = |f: &mut Fixture| {
                let mut fronts = Vec::new();
                for _ in 0..6 {
                    now += std::time::Duration::from_secs(2);
                    f.manager.reconcile(&mut f.comp.state);
                    f.manager.repick_pointer_window(&mut f.comp.state);
                    f.manager.run_focus_timers(&mut f.comp.state, now);
                    fronts.push(f.manager.mosaic_summary()["front"].as_u64().unwrap());
                }
                fronts
            };
            // An activation's sticky focus lets go on the way (50 px).
            assert!(f.manager.focus(&mut f.comp.state, Some(front)));
            let at = slot_center(&f, stashed);
            f.manager
                .pointer_motion(&mut f.comp.state, at - Point::from((0.0, 200.0)), 1);
            f.manager.pointer_motion(&mut f.comp.state, at, 2);
            assert_eq!(ticks(&mut f), [front; 6], "{mode:?} rest={rest}");
            f.manager
                .pointer_motion(&mut f.comp.state, at + Point::from((60.0, 0.0)), 3);
            assert_eq!(ticks(&mut f), [front; 6], "{mode:?} rest={rest}");
            assert_eq!(f.manager.model().focused(), Some(front));

            f.manager
                .pointer_button(&mut f.comp.state, BTN_LEFT, true, 4);
            f.manager
                .pointer_button(&mut f.comp.state, BTN_LEFT, false, 5);
            assert_eq!(ticks(&mut f), [stashed; 6], "{mode:?} rest={rest}");
            assert_eq!(f.manager.model().focused(), Some(stashed));
        }
    }
}

/// Super+drag window `id` down from `from`, checking every step.
fn super_drag_down(f: &mut Fixture, from: Point<f64, Logical>, mut step: impl FnMut(&mut Fixture)) {
    f.manager.pointer_motion(&mut f.comp.state, from, 1);
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 2);
    for dy in 0..4 {
        let to = from + Point::from((0.0, f64::from(dy) * 100.0));
        f.manager.pointer_motion(&mut f.comp.state, to, 3);
        f.manager.reconcile(&mut f.comp.state);
        assert!(f.manager.grab_active());
        step(f);
    }
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 4);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    f.manager.reconcile(&mut f.comp.state);
}

/// Mosaic (#1722): dragging the covering window off maximize uncovers the
/// miniature in its slot, at once and through the whole drag.
#[test]
fn mosaic_miniature_keeps_its_slot_while_a_window_is_dragged_off_maximize() {
    let (mut f, front, stashed) = mosaic_two_overflowing((1300, 700), (1300, 700));
    let slot = f.manager.mosaic_stash(stashed).unwrap();
    assert!(f.manager.focus(&mut f.comp.state, Some(front)));
    assert!(f.manager.set_maximized(&mut f.comp.state, front, true));
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.mosaic_stash_covered(stashed));
    super_drag_down(&mut f, (640.0, 100.0).into(), |f| {
        assert_eq!(f.manager.window_layout(front), Some(WindowLayout::Floating));
        assert_eq!(f.manager.mosaic_drawn_stash(stashed), Some(slot));
        assert!(!f.manager.mosaic_stash_covered(stashed));
        assert!(f.manager.mosaic_stash(front).is_none());
        // It takes input there again too.
        assert_eq!(f.manager.window_at(slot_center(f, stashed)), Some(stashed));
    });
    assert_eq!(f.manager.mosaic_stash(stashed), Some(slot));
}

/// Mosaic (#1722): the arrangement held under a covering window still has a
/// slot for a stashed window that was itself maximized since. Dragged off
/// maximize, it stays the full-size window under the pointer.
#[test]
fn mosaic_stashed_window_dragged_off_maximize_is_no_miniature() {
    let (mut f, front, stashed) = mosaic_two_overflowing((1300, 700), (1300, 700));
    assert!(f.manager.set_maximized(&mut f.comp.state, front, true));
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.focus(&mut f.comp.state, Some(stashed)));
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.set_maximized(&mut f.comp.state, stashed, true));
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.minimize(&mut f.comp.state, front));
    f.manager.reconcile(&mut f.comp.state);
    super_drag_down(&mut f, (640.0, 100.0).into(), |f| {
        assert_eq!(
            f.manager.window_layout(stashed),
            Some(WindowLayout::Floating)
        );
        assert!(f.manager.mosaic_stash(stashed).is_none());
    });
    assert!(f.manager.mosaic_stash(stashed).is_none());
}

/// Mosaic (#1722): under a covering window only focus lifts a miniature out
/// of its slot, wherever it was stacked, until the covering window is back
/// on top.
#[test]
fn mosaic_only_focus_lifts_a_miniature_over_a_covering_window() {
    let (mut f, front, stashed) = mosaic_two_overflowing((1300, 700), (1300, 700));
    map_toplevel(
        &mut f.comp,
        &f.conn_a,
        &mut f.queue_a,
        &mut f.client_a,
        "gamma",
    );
    f.manager.reconcile(&mut f.comp.state);
    let gamma = f
        .manager
        .model()
        .windows()
        .find(|w| w.title == "gamma")
        .unwrap()
        .id;
    for id in [gamma, stashed, front] {
        f.manager.focus(&mut f.comp.state, Some(id));
        f.manager.reconcile(&mut f.comp.state);
    }
    // Gamma, at the bottom, goes fullscreen by itself: the miniature was
    // stacked above it, and slips below it instead of popping up.
    let slot = f.manager.mosaic_stash(stashed);
    assert!(f.manager.set_fullscreen(&mut f.comp.state, gamma, true));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.stacking_order(), [gamma, stashed, front]);
    assert_eq!(f.manager.mosaic_drawn_stash(stashed), slot);
    assert_eq!(drawn_order(&f), [stashed, gamma, front]);

    // Focused over it, it shows full size, also once the focus moves on.
    for (id, other) in [(stashed, front), (front, stashed)] {
        assert!(f.manager.focus(&mut f.comp.state, Some(id)));
        f.manager.reconcile(&mut f.comp.state);
        assert!(f.manager.mosaic_stash(stashed).is_none());
        assert_eq!(drawn_order(&f), [gamma, other, id]);
    }
    assert!(f.manager.focus(&mut f.comp.state, Some(gamma)));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.mosaic_drawn_stash(stashed), slot);
    assert_eq!(drawn_order(&f), [front, stashed, gamma]);
}

/// Mosaic (#1722): a stashed window focused over a maximized one (as
/// Alt+Tab or the dock does) shows at its normal place, not its slot's.
#[test]
fn mosaic_stashed_window_focused_while_covered_is_on_screen() {
    let (mut f, front, stashed) = mosaic_two_overflowing((1300, 700), (1300, 700));
    assert!(f.manager.set_maximized(&mut f.comp.state, front, true));
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.focus(&mut f.comp.state, Some(stashed)));
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.mosaic_stash(stashed).is_none());
    // Centred in the work area: 1280x768 from y 32.
    assert_eq!(real_rect(&f, stashed), (0, 66, 1300, 700));
    assert_eq!(f.manager.window_at((640.0, 100.0).into()), Some(stashed));
}

/// Mosaic (#1722): turning Mosaic off, or scroll mode on and off again,
/// leaves a stashed window at its normal place.
#[test]
fn mosaic_stashed_window_is_on_screen_once_mosaic_stops() {
    let (mut f, _, stashed) = mosaic_two_overflowing((1300, 700), (1300, 700));
    f.manager.set_mosaic(false);
    assert!(f.manager.mosaic_stash(stashed).is_none());
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(real_rect(&f, stashed), (0, 66, 1300, 700));

    let (mut f, _, stashed) = mosaic_two_overflowing((1300, 700), (1300, 700));
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.mosaic_stash(stashed).is_none());
    f.manager.set_mosaic(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, false));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(real_rect(&f, stashed), (0, 66, 1300, 700));
}

/// Mosaic (#1722): a stash slot at the bottom edge does not hand the
/// window to an output below the primary.
#[test]
fn mosaic_stash_survives_an_output_below_the_primary() {
    let (mut f, front, stashed) = mosaic_two_overflowing((1300, 700), (1300, 700));
    f.comp.state.add_output("below", None, 1280, 800);
    f.comp.state.set_output_location("below", (0, 800));
    for _ in 0..2 {
        f.manager.reconcile(&mut f.comp.state);
    }
    let summary = f.manager.mosaic_summary();
    assert_eq!(summary["front"], serde_json::json!(front), "{summary}");
    assert_eq!(summary["stash"].as_array().unwrap().len(), 1, "{summary}");
    assert_eq!(summary["stash"][0]["id"], serde_json::json!(stashed));
    assert!(f.manager.mosaic_stash(stashed).is_some());
}

/// Mosaic (#1722): a stashed window's full-size rectangle reaches past the
/// primary output, but it is drawn in its slot, so the top bar stays hidden
/// over a fullscreen window on the output beside it.
#[test]
fn mosaic_stashed_window_does_not_uncover_a_fullscreen_output() {
    // The narrow one overflows by its height, so it stays off the side output.
    let (mut f, _, _) = mosaic_two_overflowing((1300, 700), (1200, 780));
    let (wide, narrow) = (f.id_a, f.id_b);
    f.comp.state.add_output("side", None, 1280, 800);
    f.comp.state.set_output_location("side", (1280, 0));
    let (conn_c, mut queue_c, mut client_c) = connect(&mut f.comp);
    map_toplevel(&mut f.comp, &conn_c, &mut queue_c, &mut client_c, "gamma");
    f.manager.reconcile(&mut f.comp.state);
    let video = f
        .manager
        .model()
        .windows()
        .find(|w| w.title == "gamma")
        .unwrap()
        .id;
    f.manager.move_window(video, 1400, 100);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.set_fullscreen(&mut f.comp.state, video, true));
    // Stacks the wide window above the fullscreen one.
    for id in [video, wide, narrow] {
        f.manager.focus(&mut f.comp.state, Some(id));
        f.manager.reconcile(&mut f.comp.state);
    }
    assert_eq!(real_rect(&f, video), (1280, 0, 1280, 800));
    assert!(f.manager.mosaic_stash(wide).is_some());
    assert!(f.manager.mosaic_stash(narrow).is_none());
    let outputs = f.comp.state.output_slices();
    let (_, side) = outputs.iter().find(|(name, _)| name == "side").unwrap();
    assert!(f.manager.geometry(wide).unwrap().overlaps(*side));
    assert_eq!(f.manager.fullscreen_outputs(&outputs), vec!["side"]);
}

/// Mosaic (#1722): a stashed window takes input in its slot only, not
/// over the full-size rectangle it is not drawn in.
#[test]
fn mosaic_stashed_window_takes_no_input_outside_its_slot() {
    let (mut f, front, stashed) = mosaic_two_overflowing((1300, 700), (1300, 200));
    if front == f.id_a {
        // The small one in front leaves the large one's rectangle bare.
        assert!(f.manager.focus(&mut f.comp.state, Some(stashed)));
        f.manager.reconcile(&mut f.comp.state);
    }
    let (small, large) = (f.id_b, f.id_a);
    assert_eq!(real_rect(&f, large), (0, 66, 1300, 700));
    assert_eq!(f.manager.window_at((640.0, 416.0).into()), Some(small));
    assert_eq!(f.manager.window_at((640.0, 150.0).into()), None);
    assert_eq!(f.manager.window_at(slot_center(&f, large)), Some(large));
}

/// Mosaic (#1722): the mapping pointer, touch and tablet share. A point
/// in the slot reaches the client at the matching point of its
/// full-size surface; an ordinary window's origin is its own.
#[test]
fn mosaic_stash_input_maps_to_the_full_size_surface() {
    let (f, front, stashed) = mosaic_two_overflowing((1300, 700), (1300, 700));
    let local = |id: u64, pos: Point<f64, Logical>| {
        let surface = f.manager.surface_of(id).unwrap();
        pos - f.manager.input_origin(id, &surface, pos)
    };
    let center = local(stashed, slot_center(&f, stashed));
    assert!(
        (center.x - 650.0).abs() < 6.0 && (center.y - 350.0).abs() < 6.0,
        "{center:?}"
    );
    let (slot, _) = f.manager.mosaic_stash(stashed).unwrap();
    let corner = local(stashed, slot.loc.to_f64());
    assert!(corner.x.abs() < 0.01 && corner.y.abs() < 0.01, "{corner:?}");
    let at = local(front, (100.0, 166.0).into());
    assert_eq!((at.x, at.y), (100.0, 100.0));
}

/// Map a dialog of `owner` (one of the fixture's windows), without giving
/// it focus back to its parent: `(id, objects to keep alive)`.
fn map_dialog_of(
    f: &mut Fixture,
    owner: u64,
    modal: bool,
) -> (
    u64,
    (WlSurface, XdgSurface, XdgToplevel, Option<XdgDialogV1>),
) {
    let (client, conn, queue) = if owner == f.id_a {
        (&mut f.client_a, &f.conn_a, &mut f.queue_a)
    } else {
        (&mut f.client_b, &f.conn_b, &mut f.queue_b)
    };
    let qh = queue.handle();
    let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
    let xdg = client
        .xdg_base
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, ());
    let top = xdg.get_toplevel(&qh, ());
    top.set_title("stash dialog".into());
    top.set_parent(client.toplevel.as_ref());
    let dialog = modal.then(|| {
        let dialog = client
            .dialogs
            .as_ref()
            .unwrap()
            .get_xdg_dialog(&top, &qh, ());
        dialog.set_modal();
        dialog
    });
    surface.commit();
    sync_client(&mut f.comp, conn, queue, client);
    f.manager.reconcile(&mut f.comp.state);
    let id = f
        .manager
        .model()
        .windows()
        .find(|w| w.title == "stash dialog")
        .unwrap()
        .id;
    assert!(f.manager.resize_window(id, 400, 300));
    f.manager.reconcile(&mut f.comp.state);
    (id, (surface, xdg, top, dialog))
}

/// Mosaic (#1722): a stashed window's dialog is hidden with it, takes no
/// input and brings the window forward when focus reaches it.
#[test]
fn mosaic_dialog_waits_with_its_stashed_parent_and_brings_it_forward() {
    let (mut f, _, _) = mosaic_two_overflowing((1300, 700), (1300, 700));
    let (first, second) = (f.id_a, f.id_b);
    let (dialog, _keep) = map_dialog_of(&mut f, second, false);
    assert!(f.manager.focus(&mut f.comp.state, Some(first)));
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.mosaic_stash(second).is_some());
    let drawn: Vec<u64> = f.manager.render_entries().iter().map(|e| e.0).collect();
    assert!(!drawn.contains(&dialog), "{drawn:?}");
    assert!(drawn.contains(&second));
    // Not even where its rectangle, over the front window, would be.
    while f.manager.step_mosaic(1.0 / 60.0) {}
    let g = f.manager.geometry(dialog).unwrap();
    let center = (
        f64::from(g.loc.x + g.size.w / 2),
        f64::from(g.loc.y + g.size.h / 2),
    );
    assert_eq!(f.manager.window_at(center.into()), Some(first));

    assert!(f.manager.focus(&mut f.comp.state, Some(dialog)));
    f.manager.reconcile(&mut f.comp.state);
    let summary = f.manager.mosaic_summary();
    assert_eq!(f.manager.model().focused(), Some(dialog));
    assert_eq!(summary["front"], serde_json::json!(second), "{summary}");
    assert_eq!(summary["stash"][0]["id"], serde_json::json!(first));
    let drawn: Vec<u64> = f.manager.render_entries().iter().map(|e| e.0).collect();
    assert!(drawn.contains(&dialog), "{drawn:?}");
    while f.manager.step_mosaic(1.0 / 60.0) {}
    assert_eq!(f.manager.window_at(center.into()), Some(dialog));
}

/// Mosaic (#1722): the overview opens from and closes to what the desktop
/// shows. A miniature glides between its slot and its preview, stacked where
/// the desktop paints it, and its hidden dialog fades in over it.
#[test]
fn mosaic_overview_glides_miniatures_between_their_slot_and_preview() {
    use tuna_compositor::overview::{layout, stack_active_previews, transition};
    let output = smithay::utils::Rectangle::new((0, 0).into(), (1280, 800).into());
    let (mut f, _, _) = mosaic_two_overflowing((1300, 200), (1300, 200));
    let (front, stashed) = (f.id_a, f.id_b);
    let (dialog, _keep) = map_dialog_of(&mut f, stashed, false);
    assert!(f.manager.focus(&mut f.comp.state, Some(front)));
    f.manager.reconcile(&mut f.comp.state);
    let slot = f.manager.mosaic_stash(stashed).unwrap().0;
    let real = f.manager.geometry(stashed).unwrap();

    let windows = f.manager.overview_windows();
    // The resting overview, the thumbnails and screenshots use the real size.
    let listed = windows.iter().find(|w| w.id == stashed).unwrap();
    assert_eq!(listed.geometry, real);
    let open = layout(output, 32, &[0], 0, &windows);
    let frame = |p: f64| {
        let mut frame = transition(&open, p, output, 32, &windows);
        stack_active_previews(&mut frame, &windows);
        frame.previews.retain(|preview| preview.active);
        frame.previews
    };
    let order = |p: f64| {
        frame(p)
            .iter()
            .map(|preview| preview.id)
            .collect::<Vec<_>>()
    };
    let find = |p: f64, id: u64| frame(p).into_iter().find(|preview| preview.id == id);

    // The first frame is the desktop: the miniature above the front window,
    // in its slot, without its dialog.
    assert_eq!(order(0.0), [front, stashed]);
    let start = find(0.0, stashed).unwrap();
    assert_eq!(start.rect, slot);
    assert_eq!(start.exact, slot.to_f64());
    assert_eq!(start.alpha, 1.0);
    let scale = f64::from(slot.size.w) / f64::from(real.size.w);
    assert!((start.scale - scale).abs() < 1e-9, "{}", start.scale);
    let ahead = find(0.0, front).unwrap();
    assert_eq!(ahead.rect, f.manager.geometry(front).unwrap());

    // On the way the dialog fades in, from over the miniature.
    assert_eq!(order(0.01), [front, stashed, dialog]);
    let fading = find(0.01, dialog).unwrap();
    assert!((fading.alpha - 0.01).abs() < 1e-6, "{}", fading.alpha);
    assert!(fading.rect.size.w < f.manager.geometry(dialog).unwrap().size.w / 2);
    assert!(fading.rect.loc.y > 700, "{:?}", fading.rect);
    assert_eq!(transition(&open, 1.0, output, 32, &windows), open);

    // Under a maximized window the miniature starts below it.
    assert!(f.manager.set_maximized(&mut f.comp.state, front, true));
    f.manager.reconcile(&mut f.comp.state);
    let windows = f.manager.overview_windows();
    let open = layout(output, 32, &[0], 0, &windows);
    let mut start = transition(&open, 0.0, output, 32, &windows);
    stack_active_previews(&mut start, &windows);
    let start: Vec<_> = start
        .previews
        .iter()
        .map(|preview| (preview.id, preview.rect))
        .collect();
    assert_eq!(start[0], (stashed, slot));
    assert_eq!(start[1].0, front);
}

/// Mosaic (#1722): clicking the miniature of a window blocked by a modal
/// dialog focuses the dialog and brings both forward.
#[test]
fn mosaic_click_on_a_miniature_with_a_modal_dialog_brings_it_forward() {
    let (mut f, _, _) = mosaic_two_overflowing((1300, 700), (1300, 700));
    let (first, second) = (f.id_a, f.id_b);
    let (dialog, _keep) = map_dialog_of(&mut f, second, true);
    assert!(f.manager.focus(&mut f.comp.state, Some(first)));
    f.manager.reconcile(&mut f.comp.state);
    let at = slot_center(&f, second);
    f.manager.pointer_motion(&mut f.comp.state, at, 1);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 2);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 3);
    f.manager.reconcile(&mut f.comp.state);
    let summary = f.manager.mosaic_summary();
    assert_eq!(f.manager.model().focused(), Some(dialog));
    assert_eq!(summary["front"], serde_json::json!(second), "{summary}");
    assert_eq!(summary["stash"][0]["id"], serde_json::json!(first));
}

/// Mosaic (#1722): Super+drag and Super+resize on a miniature bring the
/// window forward and grab nothing; the full-size window stays put.
#[test]
fn mosaic_miniature_is_not_moved_or_resized_by_a_modifier_drag() {
    for button in [BTN_LEFT, BTN_LEFT + 1] {
        let (mut f, front, stashed) = mosaic_two_overflowing((1300, 700), (1300, 700));
        let mut policy = f.manager.focus_policy();
        policy.resize_with_right_button = true;
        f.manager.set_focus_policy(policy);
        let at = slot_center(&f, stashed);
        f.manager.pointer_motion(&mut f.comp.state, at, 1);
        press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
        f.manager.pointer_button(&mut f.comp.state, button, true, 2);
        assert!(!f.manager.grab_active());
        f.manager
            .pointer_motion(&mut f.comp.state, at + Point::from((40.0, -40.0)), 3);
        f.manager.reconcile(&mut f.comp.state);
        f.manager
            .pointer_button(&mut f.comp.state, button, false, 4);
        release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
        assert_eq!(f.manager.mosaic_summary()["front"], stashed);
        assert!(f.manager.mosaic_stash(front).is_some());
        assert_eq!(real_rect(&f, stashed), (0, 66, 1300, 700));
    }
}

/// The dock sees a miniature where it shows, not at the full-size
/// rectangle behind it.
#[test]
fn mosaic_miniature_overlaps_the_dock_where_it_is_drawn() {
    let (f, _, _) = mosaic_two_overflowing((1300, 200), (1300, 200));
    let output = smithay::utils::Rectangle::new((0, 0).into(), (1280, 800).into());
    let below = |x: i32| {
        let dock = smithay::utils::Rectangle::new((x, 740).into(), (200, 60).into());
        f.manager.dock_overlap(dock, output).any
    };
    assert!(below(20), "the miniature reaches the dock");
    assert!(!below(600), "nothing is drawn there");
}

/// Mosaic (#1722): a workspace switch carries the miniatures along, on
/// the way out and on the way back, and each workspace keeps its own.
#[test]
fn mosaic_stash_slides_with_its_workspace() {
    let ms = std::time::Duration::from_millis;
    let (mut f, front, stashed) = mosaic_two_overflowing((1300, 700), (1300, 700));
    let slot = f.manager.mosaic_stash(stashed).unwrap().0;
    assert_eq!(f.manager.mosaic_drawn_stash(stashed).unwrap().0, slot);
    // The user put the front window somewhere: a switch keeps it there.
    assert!(f.manager.move_window(front, -10, -20));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(real_rect(&f, front), (-10, 46, 1300, 700));

    let observe = |f: &mut Fixture, now| {
        let active = f.manager.model().active_workspace();
        let workspaces = f.manager.model().workspaces().to_vec();
        f.manager.workspace_slide_mut().observe(
            active,
            &workspaces,
            1280,
            tuna_shell_control::MotionPolicy::default(),
            false,
            now,
        );
    };
    f.manager.set_motion_allowed(true);
    let mut now = ms(10_000);
    observe(&mut f, now);
    for delta in [1, -1] {
        assert!(f.manager.switch_relative(&mut f.comp.state, delta));
        f.manager.reconcile(&mut f.comp.state);
        observe(&mut f, now);
        for at in [50, 125, 200] {
            assert!(f.manager.workspace_slide_mut().step(now + ms(at)));
            f.manager.reconcile(&mut f.comp.state);
            let dx = f.manager.slide_dx(stashed);
            assert!((-1380..0).contains(&dx), "{dx}");
            let entries = f.manager.render_entries();
            assert!(entries.iter().any(|(id, _, _)| *id == stashed));
            let (drawn, _) = f
                .manager
                .mosaic_drawn_stash(stashed)
                .expect("still a miniature while it slides");
            assert_eq!(drawn.size, slot.size);
            assert_eq!((drawn.loc.x, drawn.loc.y), (slot.loc.x + dx, slot.loc.y));
            assert!(f.manager.mosaic_drawn_stash(front).is_none());
        }
        now += ms(1000);
        f.manager.workspace_slide_mut().step(now);
    }
    assert_eq!(f.manager.mosaic_drawn_stash(stashed).unwrap().0, slot);
    assert_eq!(real_rect(&f, front), (-10, 46, 1300, 700));
}

/// Mosaic (#1722): a workspace inserted before this one renumbers it, and
/// its stash goes along before anything is laid out again.
#[test]
fn mosaic_stash_follows_its_renumbered_workspace() {
    let (mut f, _, _) = mosaic_two_overflowing((1300, 700), (1300, 700));
    map_toplevel(
        &mut f.comp,
        &f.conn_a,
        &mut f.queue_a,
        &mut f.client_a,
        "gamma",
    );
    f.manager.reconcile(&mut f.comp.state);
    let gamma = f
        .manager
        .model()
        .windows()
        .find(|w| w.title == "gamma")
        .unwrap()
        .id;
    let stash = f.manager.mosaic_summary()["stash"].clone();
    let stashed = stash[0]["id"].as_u64().unwrap();
    assert!(f
        .manager
        .insert_workspace_and_move(&mut f.comp.state, gamma, 0));
    assert_eq!(f.manager.model().window(stashed).unwrap().workspace, 1);
    assert!(f.manager.mosaic_stash(stashed).is_some());
}

/// Mosaic (experiment, #1722): while a maximized window covers the work
/// area the layout is held; restoring it with the same arrangement moves
/// nothing.
#[test]
fn mosaic_holds_layout_while_a_window_covers_the_work_area() {
    let mut f = layout_windows();
    assert!(f.manager.resize_window(f.id_a, 500, 400));
    assert!(f.manager.resize_window(f.id_b, 300, 200));
    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    let (a, b) = (
        f.manager.geometry(f.id_a).unwrap(),
        f.manager.geometry(f.id_b).unwrap(),
    );
    let tiled = f.manager.mosaic_summary()["tiled"].clone();

    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, true));
    f.manager.reconcile(&mut f.comp.state);
    // The other window did not move while alpha covers the screen.
    assert_eq!(f.manager.geometry(f.id_b).unwrap(), b);
    assert_eq!(f.manager.mosaic_summary()["tiled"], tiled);

    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, false));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), a);
    assert_eq!(f.manager.geometry(f.id_b).unwrap(), b);
    assert_eq!(f.manager.mosaic_summary()["tiled"], tiled);
}

/// Map a dialog over beta: its window id, and the protocol objects that
/// keep it open.
fn open_beta_dialog(f: &mut Fixture) -> (u64, (WlSurface, XdgSurface, XdgToplevel)) {
    let qh = f.queue_b.handle();
    let surface = f
        .client_b
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let dialog_xdg = f
        .client_b
        .xdg_base
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, ());
    let dialog_top = dialog_xdg.get_toplevel(&qh, ());
    dialog_top.set_title("dialog".to_owned());
    dialog_top.set_parent(f.client_b.toplevel.as_ref());
    surface.commit();
    f.conn_b.display().sync(&qh, ());
    pump(&mut f.comp, &mut f.queue_b, &mut f.client_b, |c| c.synced);
    f.manager.reconcile(&mut f.comp.state);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    let dialog = f
        .manager
        .model()
        .windows()
        .find(|w| w.title == "dialog")
        .unwrap()
        .id;
    (dialog, (surface, dialog_xdg, dialog_top))
}

/// Mosaic (experiment): a dialog stays over its parent when Mosaic moves
/// the parent, and a window moved to another output is arranged there.
#[test]
fn mosaic_carries_dialogs_and_arranges_a_window_moved_to_another_output() {
    use tuna_shell_control::{Direction, WindowAction};
    let mut f = layout_windows();
    let (dialog, _keep_alive) = open_beta_dialog(&mut f);
    let parent_before = f.manager.geometry(f.id_b).unwrap().loc;
    let dialog_before = f.manager.geometry(dialog).unwrap().loc;

    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    let summary = f.manager.mosaic_summary();
    let tiled = summary["tiled"].as_array().unwrap();
    assert!(!tiled.contains(&serde_json::json!(dialog)), "{summary}");
    let parent_after = f.manager.geometry(f.id_b).unwrap().loc;
    let dialog_after = f.manager.geometry(dialog).unwrap().loc;
    assert_ne!(parent_after, parent_before, "Mosaic moved the parent");
    assert_eq!(
        dialog_after - dialog_before,
        parent_after - parent_before,
        "the dialog moved with its parent"
    );

    // From the keyboard the dialog stands for its parent (#2034): alpha is
    // the first of the two, so beta's neighbour is on its left or above.
    let place = |f: &Fixture, id| f.manager.geometry(id).unwrap().loc;
    let (alpha, beta) = (place(&f, f.id_a), place(&f, f.id_b));
    let arrow = if alpha.x < beta.x {
        ARROW_LEFT_KEYCODE
    } else {
        ARROW_UP_KEYCODE
    };
    let chord = |f: &mut Fixture, keys: &[u32]| {
        for key in keys {
            press(&mut f.manager, &mut f.comp, *key);
        }
        for key in keys.iter().rev() {
            release(&mut f.manager, &mut f.comp, *key);
        }
        f.manager.reconcile(&mut f.comp.state);
    };
    assert!(f.manager.focus(&mut f.comp.state, Some(dialog)));
    let swap = [
        SUPER_LEFT_KEYCODE,
        CTRL_LEFT_KEYCODE,
        SHIFT_LEFT_KEYCODE,
        arrow,
    ];
    chord(&mut f, &swap);
    let swapped = place(&f, f.id_b);
    assert!(
        swapped.x < beta.x || swapped.y < beta.y,
        "beta did not move"
    );
    assert_eq!(place(&f, dialog) - dialog_after, swapped - beta);
    assert_eq!(f.manager.model().focused(), Some(dialog));

    // Under `new-workspace` the dialog goes along to its parent's own
    // workspace and back, and keeps focus (#2177).
    f.manager.set_mosaic_overflow(MosaicOverflow::NewWorkspace);
    assert!(f.manager.focus(&mut f.comp.state, Some(dialog)));
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_b, true));
    for (maximized, workspace) in [(true, 1), (false, 0)] {
        assert!(f
            .manager
            .set_maximized(&mut f.comp.state, f.id_b, maximized));
        mosaic_tick(&mut f);
        mosaic_move_when_due(&mut f);
        assert_eq!(workspace_of(&f, f.id_a), 0);
        assert_eq!(workspace_of(&f, f.id_b), workspace);
        assert_eq!(workspace_of(&f, dialog), workspace);
        assert_eq!(f.manager.model().active_workspace(), workspace);
        assert_eq!(f.manager.model().focused(), Some(dialog));
    }
    f.manager.set_mosaic_overflow(MosaicOverflow::Transient);

    // Alpha moves to a second output: Mosaic centres it there, alone, and
    // the primary keeps beta.
    f.comp.state.add_output("secondary", None, 1024, 768);
    assert!(f.manager.window_action(
        &mut f.comp.state,
        f.id_a,
        WindowAction::MoveToMonitor {
            direction: Direction::Right
        }
    ));
    f.manager.reconcile(&mut f.comp.state);
    assert_centred(&f, f.id_a, (1280, 32, 1024, 736));
    let summary = f.manager.mosaic_summary();
    assert_eq!(summary["tiled"], serde_json::json!([f.id_b]));
    assert_eq!(
        summary["outputs"]["secondary"]["tiled"],
        serde_json::json!([f.id_a])
    );

    // Turned off, Mosaic moves beta to fit its own size, and the dialog
    // goes along (#2246).
    assert!(f.manager.resize_window(f.id_b, 1400, 300));
    f.manager.reconcile(&mut f.comp.state);
    let parent_before = f.manager.geometry(f.id_b).unwrap().loc;
    let dialog_before = f.manager.geometry(dialog).unwrap().loc;
    f.manager.set_mosaic(false);
    f.manager.reconcile(&mut f.comp.state);
    let parent_after = f.manager.geometry(f.id_b).unwrap().loc;
    let dialog_after = f.manager.geometry(dialog).unwrap().loc;
    assert_ne!(parent_after, parent_before, "beta moved to fit");
    assert_eq!(dialog_after - dialog_before, parent_after - parent_before);
}

/// Alpha 700x520 and beta 870x690 side by side in the 1280x768 work area,
/// where only one fits at its own size (#2246). Mosaic shrinks the least
/// recently used first: alpha, or beta when `alpha_in_use`.
fn mosaic_shrunk(alpha_in_use: bool) -> Fixture {
    let mut f = layout_windows();
    assert!(f.id_a < f.id_b, "beta is the newer window");
    assert!(f.manager.resize_window(f.id_a, 700, 520));
    assert!(f.manager.resize_window(f.id_b, 870, 690));
    let used = if alpha_in_use { f.id_a } else { f.id_b };
    assert!(f.manager.focus(&mut f.comp.state, Some(used)));
    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    let summary = f.manager.mosaic_summary();
    assert_eq!(summary["overflow"], serde_json::json!([]), "{summary}");
    assert!(summary["shrink"].as_u64().unwrap() < 1000, "{summary}");
    f
}

/// Mosaic (experiment, #2246): turned off, a window whose own size would
/// cross the right and bottom edges from its Mosaic position moves just
/// enough to fit the work area of its output.
#[test]
fn mosaic_off_moves_restored_windows_back_into_the_work_area() {
    use tuna_shell_control::Direction;
    let mut f = mosaic_shrunk(true);
    let shrunk = f.manager.geometry(f.id_b).unwrap();
    assert!(
        shrunk.loc.x + 870 > 1280 && shrunk.loc.y + 690 > 800,
        "{shrunk:?} would not cross both edges"
    );
    f.manager.set_mosaic(false);
    f.manager.reconcile(&mut f.comp.state);
    let beta = f.manager.geometry(f.id_b).unwrap();
    assert_eq!((beta.size.w, beta.size.h), (870, 690));
    assert_eq!((beta.loc.x, beta.loc.y), (1280 - 870, 800 - 690));

    // On another output, that output's work area; a window larger than it
    // keeps its top left corner in reach.
    f.comp.state.add_output("secondary", None, 1024, 768);
    f.manager.set_mosaic(true);
    let beta = f.id_b;
    mosaic_move_to(&mut f, beta, Direction::Right);
    assert!(f.manager.resize_window(beta, 1100, 900));
    f.manager.reconcile(&mut f.comp.state);
    assert_ne!(f.manager.geometry(beta).unwrap().size.w, 1100);
    f.manager.set_mosaic(false);
    f.manager.reconcile(&mut f.comp.state);
    let beta = f.manager.geometry(beta).unwrap();
    assert_eq!((beta.size.w, beta.size.h), (1100, 900));
    assert_eq!((beta.loc.x, beta.loc.y), (1280, 32));
}

/// Mosaic (experiment, #2246): turned off, a window the user moved
/// meanwhile stays where it was put, not where it was before.
#[test]
fn mosaic_off_keeps_windows_where_the_user_moved_them() {
    let mut f = mosaic_shrunk(false);
    let from = f.manager.geometry(f.id_a).unwrap();
    assert!(from.size.w < 700, "alpha was not shrunk: {from:?}");
    let from = from.loc;
    assert!(f.manager.move_window(f.id_a, 50 - from.x, 100 - from.y));
    f.manager.reconcile(&mut f.comp.state);
    f.manager.set_mosaic(false);
    f.manager.reconcile(&mut f.comp.state);
    let alpha = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((alpha.loc.x, alpha.loc.y), (50, 100));
    assert_eq!((alpha.size.w, alpha.size.h), (700, 520));

    // An overflowing window Mosaic never resized stays even partly off
    // screen, where the user put it.
    let mut f = mosaic_overflowing(MosaicOverflow::Transient);
    assert!(f.manager.move_window(f.id_b, 400, 300));
    f.manager.reconcile(&mut f.comp.state);
    let moved = f.manager.geometry(f.id_b);
    f.manager.set_mosaic(false);
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.geometry(f.id_b), moved);
}

/// Mosaic (experiment, #2038): the float toggle takes a window out of the
/// tiling, above it, where it stays; toggled again it takes its place back.
#[test]
fn mosaic_float_toggle_takes_a_window_out_of_the_tiling_and_back() {
    use tuna_shell_control::WindowAction::ToggleMosaicFloat;
    let mut f = layout_windows();
    assert!(f.manager.resize_window(f.id_a, 500, 400));
    assert!(f.manager.resize_window(f.id_b, 300, 200));
    // Without Mosaic there is nothing to float above.
    assert_eq!(f.manager.mosaic_floated(f.id_a), None);
    assert!(!f
        .manager
        .window_action(&mut f.comp.state, f.id_a, ToggleMosaicFloat));

    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    let work = (0, 32, 1280, 768);
    let (tile_a, tile_b) = (f.manager.geometry(f.id_a), f.manager.geometry(f.id_b));
    assert_eq!(f.manager.mosaic_floated(f.id_a), Some(false));

    assert!(f
        .manager
        .window_action(&mut f.comp.state, f.id_a, ToggleMosaicFloat));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.mosaic_floated(f.id_a), Some(true));
    let summary = f.manager.mosaic_summary();
    assert_eq!(summary["tiled"], serde_json::json!([f.id_b]));
    assert_eq!(summary["overflow"], serde_json::json!([]));
    assert_eq!(summary["floated"], serde_json::json!([f.id_a]));
    assert_eq!(f.manager.geometry(f.id_a), tile_a, "floated in place");
    assert_centred(&f, f.id_b, work);

    // It keeps the place and size the user gives it, whatever the tiling
    // does, and stays above a focused tiled window.
    let from = tile_a.unwrap().loc;
    assert!(f.manager.move_window(f.id_a, 40 - from.x, 60 - from.y));
    assert!(f.manager.resize_window(f.id_a, 420, 310));
    assert!(f.manager.resize_window(f.id_b, 600, 300));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    f.manager.reconcile(&mut f.comp.state);
    let placed = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((placed.loc.x, placed.loc.y), (40, 60));
    assert_eq!((placed.size.w, placed.size.h), (420, 310));
    assert_centred(&f, f.id_b, work);
    assert_eq!(f.manager.stacking_order(), [f.id_b, f.id_a]);

    // A maximized window covers the floating layer too; restored, it is
    // under it again.
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_b, true));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.stacking_order(), [f.id_a, f.id_b]);
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_b, false));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.stacking_order(), [f.id_b, f.id_a]);

    // Back in the tiling, in its old place in the order.
    assert!(f.manager.resize_window(f.id_a, 500, 400));
    assert!(f.manager.resize_window(f.id_b, 300, 200));
    assert!(f
        .manager
        .window_action(&mut f.comp.state, f.id_a, ToggleMosaicFloat));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.mosaic_floated(f.id_a), Some(false));
    assert_eq!(f.manager.geometry(f.id_a), tile_a);
    assert_eq!(f.manager.geometry(f.id_b), tile_b);
}

/// Mosaic (experiment, #2038): the window menu's sensitivity and the toggle
/// agree in every layout: only a window at its own geometry toggles.
#[test]
fn mosaic_float_is_offered_only_where_the_toggle_works() {
    use tuna_shell_control::WindowAction::{
        ToggleFullscreen, ToggleMaximize, ToggleMosaicFloat, ToggleTiledLeft, ToggleTiledTopRight,
    };
    let mut f = layout_windows();
    let id = f.id_a;
    assert!(!f.manager.mosaic_can_toggle(id), "Mosaic is off");
    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    for floated in [false, true] {
        assert!(f.manager.mosaic_can_toggle(id));
        for layout in [
            ToggleMaximize,
            ToggleFullscreen,
            ToggleTiledLeft,
            ToggleTiledTopRight,
        ] {
            let act = |f: &mut Fixture, action| {
                let done = f.manager.window_action(&mut f.comp.state, id, action);
                f.manager.reconcile(&mut f.comp.state);
                done
            };
            assert!(act(&mut f, layout), "{layout:?}");
            assert!(!f.manager.mosaic_can_toggle(id), "{layout:?}");
            assert!(!act(&mut f, ToggleMosaicFloat), "{layout:?}");
            assert_eq!(f.manager.mosaic_floated(id), Some(floated), "{layout:?}");
            assert!(act(&mut f, layout), "undo {layout:?}");
            assert!(f.manager.mosaic_can_toggle(id), "undo {layout:?}");
        }
        assert!(f
            .manager
            .window_action(&mut f.comp.state, id, ToggleMosaicFloat));
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(f.manager.mosaic_floated(id), Some(!floated));
    }
}

/// Mosaic (experiment, #2038): a shrunk window gets its own size back when
/// it is floated, inside the work area, and the rest grow into its room.
#[test]
fn mosaic_float_restores_a_shrunk_windows_own_size() {
    use tuna_shell_control::WindowAction::ToggleMosaicFloat;
    let mut f = layout_windows();
    assert!(f.manager.resize_window(f.id_a, 1000, 700));
    assert!(f.manager.resize_window(f.id_b, 900, 700));
    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    let size = |f: &Fixture, id| {
        let g = f.manager.geometry(id).unwrap();
        (g.size.w, g.size.h)
    };
    assert!(f.manager.mosaic_summary()["shrink"].as_u64().unwrap() < 1000);
    assert_ne!(size(&f, f.id_b), (900, 700));

    assert!(f
        .manager
        .window_action(&mut f.comp.state, f.id_b, ToggleMosaicFloat));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(size(&f, f.id_a), (1000, 700));
    assert_eq!(size(&f, f.id_b), (900, 700));
    let floated = f.manager.geometry(f.id_b).unwrap();
    assert!(
        floated.loc.x >= 0
            && floated.loc.y >= 32
            && floated.loc.x + 900 <= 1280
            && floated.loc.y + 700 <= 800,
        "{floated:?}"
    );
}

/// Mosaic (experiment, #2038): floating a shrunk window moves it back inside
/// the work area, and its dialog with it.
#[test]
fn mosaic_float_carries_the_dialogs_of_a_window_moved_inside() {
    use tuna_shell_control::WindowAction::ToggleMosaicFloat;
    let mut f = layout_windows();
    let (dialog, ..) = open_beta_dialog(&mut f);
    assert!(f.manager.resize_window(f.id_a, 1000, 700));
    assert!(f.manager.resize_window(f.id_b, 900, 700));
    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    let loc = |f: &Fixture, id| f.manager.geometry(id).unwrap().loc;
    let (beta_tiled, dialog_tiled) = (loc(&f, f.id_b), loc(&f, dialog));

    assert!(f
        .manager
        .window_action(&mut f.comp.state, f.id_b, ToggleMosaicFloat));
    f.manager.reconcile(&mut f.comp.state);
    let moved = loc(&f, f.id_b) - beta_tiled;
    assert_ne!((moved.x, moved.y), (0, 0), "beta had to move");
    assert_eq!(loc(&f, dialog) - dialog_tiled, moved);
}

/// Mosaic (experiment, #2038): a window that grows back to its own size when
/// it is floated stays on its output, even if from its tile's corner it
/// would lie mostly on the next one.
#[test]
fn mosaic_float_keeps_a_grown_window_on_its_output() {
    use tuna_shell_control::WindowAction::ToggleMosaicFloat;
    let mut f = layout_windows();
    f.comp.state.add_output("secondary", None, 1920, 1080);
    assert!(f.manager.resize_window(f.id_a, 1278, 760));
    assert!(f.manager.resize_window(f.id_b, 1278, 760));
    // Beta, the least recently used, shrinks first: its tile is at the edge.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    let tiled = f.manager.mosaic_summary()["tiled"].clone();
    assert_eq!(tiled, serde_json::json!([f.id_a, f.id_b]));
    let tile = f.manager.geometry(f.id_b).unwrap();
    assert!(tile.loc.x + 1278 / 2 > 1280, "{tile:?}");

    assert!(f
        .manager
        .window_action(&mut f.comp.state, f.id_b, ToggleMosaicFloat));
    f.manager.reconcile(&mut f.comp.state);
    let floated = f.manager.geometry(f.id_b).unwrap();
    assert_eq!((floated.size.w, floated.size.h), (1278, 760));
    assert!(
        floated.loc.x >= 0 && floated.loc.x + 1278 <= 1280,
        "{floated:?}"
    );
}

/// Mosaic (experiment, #2304): a window floated while a maximized one holds
/// the layout never shows in the slot the held layout has for it; the other
/// miniatures keep their slots and stacking.
#[test]
fn mosaic_floated_window_is_never_a_miniature() {
    use tuna_shell_control::WindowAction::ToggleMosaicFloat;
    let (mut f, _, _) = mosaic_two_overflowing((1300, 700), (1300, 700));
    let (conn_c, mut queue_c, mut client_c) = connect(&mut f.comp);
    map_toplevel(&mut f.comp, &conn_c, &mut queue_c, &mut client_c, "gamma");
    let toplevel = client_c.toplevel.as_ref().unwrap();
    toplevel.set_min_size(1300, 700);
    toplevel.set_max_size(1300, 700);
    client_c.surface.as_ref().unwrap().commit();
    sync_client(&mut f.comp, &conn_c, &mut queue_c, &mut client_c);
    f.manager.reconcile(&mut f.comp.state);
    let front = f
        .manager
        .model()
        .windows()
        .find(|w| w.title == "gamma")
        .unwrap()
        .id;
    assert!(f.manager.resize_window(front, 1300, 700));
    assert!(f.manager.focus(&mut f.comp.state, Some(front)));
    f.manager.reconcile(&mut f.comp.state);
    let (floated, other) = (f.id_a, f.id_b);
    assert!(f.manager.mosaic_stash(floated).is_some());
    let slot = f.manager.mosaic_stash(other);
    assert!(slot.is_some());

    assert!(f.manager.set_maximized(&mut f.comp.state, front, true));
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.focus(&mut f.comp.state, Some(floated)));
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.mosaic_stash(floated).is_none());
    assert!(f
        .manager
        .window_action(&mut f.comp.state, floated, ToggleMosaicFloat));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.mosaic_floated(floated), Some(true));
    assert!(f.manager.mosaic_stash(floated).is_none());
    let place = real_rect(&f, floated);

    // Under the maximized window again, at full size.
    assert!(f.manager.focus(&mut f.comp.state, Some(front)));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.mosaic_stash(floated), None);
    assert_eq!(real_rect(&f, floated), place);
    assert_eq!(f.manager.mosaic_stash(other), slot);
    assert!(f.manager.mosaic_stash_covered(other));
    assert_eq!(drawn_order(&f), [floated, other, front]);

    // Restored, the other one is still a miniature, above every window.
    assert!(f.manager.set_maximized(&mut f.comp.state, front, false));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.mosaic_stash(floated), None);
    assert_eq!(real_rect(&f, floated), place);
    assert!(f.manager.mosaic_stash(other).is_some());
    assert!(!f.manager.mosaic_stash_covered(other));
    assert_eq!(f.manager.window_at(slot_center(&f, other)), Some(other));
    assert_eq!(f.manager.window_at((640.0, 100.0).into()), Some(floated));
}

/// Mosaic (experiment, #2304): floating a covered miniature, or tiling it
/// again, changes what is under a resting pointer without any motion.
#[test]
fn mosaic_float_toggle_repicks_the_window_under_a_resting_pointer() {
    use tuna_shell_control::WindowAction::ToggleMosaicFloat;
    let (mut f, front, stashed) = mosaic_two_overflowing((1300, 700), (1300, 700));
    f.comp.state.add_output("side", None, 1280, 800);
    f.comp.state.set_output_location("side", (1280, 0));
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.set_maximized(&mut f.comp.state, front, true));
    f.manager.reconcile(&mut f.comp.state);
    // At full size the miniature reaches past the maximized window.
    assert_eq!(real_rect(&f, stashed), (0, 66, 1300, 700));
    f.manager
        .pointer_motion(&mut f.comp.state, (1290.0, 400.0).into(), 1);
    f.manager.reconcile(&mut f.comp.state);
    f.manager.repick_pointer_window(&mut f.comp.state);
    let pointer = f.comp.test_seat().get_pointer().unwrap();
    assert!(pointer.current_focus().is_none());
    for under in [f.manager.surface_of(stashed), None] {
        assert!(f
            .manager
            .window_action(&mut f.comp.state, stashed, ToggleMosaicFloat));
        f.manager.reconcile(&mut f.comp.state);
        f.manager.repick_pointer_window(&mut f.comp.state);
        assert_eq!(pointer.current_focus(), under);
    }
}

/// Mosaic (experiment, #2038): a window maximized or made fullscreen while
/// its dialog has the focus covers the floated windows, dialog on top;
/// restored, both are under them again.
#[test]
fn mosaic_window_covers_the_floated_ones_while_its_dialog_is_focused() {
    use tuna_shell_control::WindowAction::{ToggleFullscreen, ToggleMaximize, ToggleMosaicFloat};
    let mut f = layout_windows();
    let (dialog, ..) = open_beta_dialog(&mut f);
    let (alpha, beta) = (f.id_a, f.id_b);
    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    let act = |f: &mut Fixture, id, action| {
        assert!(f.manager.window_action(&mut f.comp.state, id, action));
        f.manager.reconcile(&mut f.comp.state);
    };
    act(&mut f, alpha, ToggleMosaicFloat);
    assert!(f.manager.focus(&mut f.comp.state, Some(dialog)));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.stacking_order(), [beta, dialog, alpha]);
    for cover in [ToggleMaximize, ToggleFullscreen] {
        act(&mut f, beta, cover);
        assert_eq!(f.manager.model().focused(), Some(dialog), "{cover:?}");
        let covered = f.manager.stacking_order();
        assert_eq!(covered, [alpha, beta, dialog], "{cover:?}");
        act(&mut f, beta, cover);
        let restored = f.manager.stacking_order();
        assert_eq!(restored, [beta, dialog, alpha], "undo {cover:?}");
    }
}

/// Mosaic (experiment, #2038): under `new-workspace` a floated window that
/// would not fit stays on its workspace, as does the one tiled under it.
#[test]
fn mosaic_new_workspace_policy_leaves_floated_windows_alone() {
    use tuna_shell_control::WindowAction::ToggleMosaicFloat;
    let mut f = mosaic_overflowing(MosaicOverflow::NewWorkspace);
    assert!(f.manager.mosaic_deadline().is_some(), "beta is to move");
    assert!(f
        .manager
        .window_action(&mut f.comp.state, f.id_b, ToggleMosaicFloat));
    assert_eq!(f.manager.mosaic_deadline(), None);
    mosaic_tick(&mut f);
    assert_eq!(f.manager.mosaic_deadline(), None);
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_b, true));
    mosaic_tick(&mut f);
    assert_eq!(f.manager.mosaic_deadline(), None);
    assert_eq!((workspace_of(&f, f.id_a), workspace_of(&f, f.id_b)), (0, 0));
}

/// Window `id` is centred in `work` (x, y, width, height), to the pixel.
fn assert_centred(f: &Fixture, id: u64, work: (i32, i32, i32, i32)) {
    let g = f.manager.geometry(id).unwrap();
    let off = (
        2 * g.loc.x + g.size.w - (2 * work.0 + work.2),
        2 * g.loc.y + g.size.h - (2 * work.1 + work.3),
    );
    assert!(off.0.abs() <= 1 && off.1.abs() <= 1, "{g:?} in {work:?}");
}

/// Change the outputs as the runtime's hotplug sync does, then tick.
fn mosaic_hotplug(f: &mut Fixture, change: impl FnOnce(&mut tuna_compositor::State)) {
    let before = f.comp.state.output_slices();
    change(&mut f.comp.state);
    f.manager
        .relocate_for_monitors_changed(&f.comp.state, &before);
    f.manager.reapply_derived_layouts(&mut f.comp.state);
    f.manager.reconcile(&mut f.comp.state);
}

fn mosaic_move_to(f: &mut Fixture, id: u64, direction: tuna_shell_control::Direction) {
    assert!(f.manager.window_action(
        &mut f.comp.state,
        id,
        tuna_shell_control::WindowAction::MoveToMonitor { direction }
    ));
    f.manager.reconcile(&mut f.comp.state);
}

/// Mosaic (experiment, #2036): each output is laid out in its own work
/// area with its own overflow, and a covered output holds only its own
/// layout.
#[test]
fn mosaic_lays_out_each_output_separately() {
    use tuna_shell_control::Direction;
    let mut f = layout_windows();
    f.comp.state.add_output("secondary", None, 1024, 768);
    let primary = f.comp.state.primary_output_name().unwrap();
    assert!(f.manager.resize_window(f.id_a, 500, 400));
    // Fits the primary's 1280x768 alone, not the secondary's 1024x736.
    fix_beta_size(&mut f, (1000, 730));
    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    let summary = f.manager.mosaic_summary();
    assert_eq!(summary["overflow"], serde_json::json!([f.id_b]));

    let beta = f.id_b;
    mosaic_move_to(&mut f, beta, Direction::Right);
    let summary = f.manager.mosaic_summary();
    let (first, second) = (
        &summary["outputs"][primary.as_str()],
        &summary["outputs"]["secondary"],
    );
    assert_eq!(first["work_area"], serde_json::json!([0, 32, 1280, 768]));
    assert_eq!(first["tiled"], serde_json::json!([f.id_a]), "{summary}");
    assert_eq!(first["overflow"], serde_json::json!([]), "{summary}");
    assert_eq!(
        second["work_area"],
        serde_json::json!([1280, 32, 1024, 736])
    );
    assert_eq!(second["tiled"], serde_json::json!([]), "{summary}");
    assert_eq!(second["overflow"], serde_json::json!([beta]), "{summary}");
    assert_eq!(second["front"], serde_json::json!(beta), "{summary}");
    assert_eq!(first["front"], serde_json::Value::Null, "{summary}");
    // The top level still reports the primary's layout.
    assert_eq!(summary["tiled"], first["tiled"]);
    assert_centred(&f, f.id_a, (0, 32, 1280, 768));
    assert_centred(&f, beta, (1280, 32, 1024, 736));

    // Beta covers the secondary output: the primary still re-arranges.
    assert!(f.manager.set_maximized(&mut f.comp.state, beta, true));
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.resize_window(f.id_a, 700, 300));
    f.manager.reconcile(&mut f.comp.state);
    assert_centred(&f, f.id_a, (0, 32, 1280, 768));
}

/// Mosaic (experiment, #2036): a window moved to an output is the newest
/// there; unplugging that output lays its windows out on the primary, and
/// plugging it back restores its layout in its own order. Changing the
/// primary output moves nothing between outputs.
#[test]
fn mosaic_output_layouts_survive_hotplug() {
    use tuna_shell_control::Direction;
    let mut f = layout_windows();
    f.comp.state.add_output("secondary", None, 1024, 768);
    let primary = f.comp.state.primary_output_name().unwrap();
    assert!(f.manager.resize_window(f.id_a, 400, 300));
    assert!(f.manager.resize_window(f.id_b, 300, 250));
    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    let (a, b) = (f.id_a, f.id_b);
    assert_eq!(
        f.manager.mosaic_summary()["tiled"],
        serde_json::json!([a, b])
    );
    // Beta first, so the secondary's order is not the windows' age.
    mosaic_move_to(&mut f, b, Direction::Right);
    mosaic_move_to(&mut f, a, Direction::Right);
    let geometries = |f: &Fixture| (f.manager.geometry(a), f.manager.geometry(b));
    let before = f.manager.mosaic_summary();
    let placed = geometries(&f);
    let order = serde_json::json!([b, a]);
    assert_eq!(before["outputs"]["secondary"]["tiled"], order, "{before}");

    mosaic_hotplug(&mut f, |state| assert!(state.remove_output("secondary")));
    let summary = f.manager.mosaic_summary();
    assert_eq!(summary["tiled"], order, "{summary}");
    assert!(summary["outputs"].get("secondary").is_none(), "{summary}");
    let work = smithay::utils::Rectangle::<i32, smithay::utils::Logical>::new(
        (0, 32).into(),
        (1280, 768).into(),
    );
    let (ga, gb) = geometries(&f);
    let (ga, gb) = (ga.unwrap(), gb.unwrap());
    assert!(work.contains_rect(ga) && work.contains_rect(gb) && !ga.overlaps(gb));

    mosaic_hotplug(&mut f, |state| {
        state.add_output("secondary", None, 1024, 768)
    });
    assert_eq!(f.manager.mosaic_summary()["outputs"], before["outputs"]);
    assert_eq!(geometries(&f), placed);

    // The other output becomes the primary.
    mosaic_hotplug(&mut f, |state| assert!(state.set_primary("secondary")));
    let summary = f.manager.mosaic_summary();
    assert_eq!(summary["tiled"], order, "{summary}");
    assert_eq!(
        summary["outputs"][primary.as_str()]["tiled"],
        serde_json::json!([])
    );
    assert_eq!(geometries(&f), placed);

    // Every output gone and back, as a dock or a lid does.
    mosaic_hotplug(&mut f, |state| {
        assert!(state.remove_output("secondary"));
        assert!(state.remove_output(&primary));
    });
    assert_eq!(geometries(&f), placed);
    mosaic_hotplug(&mut f, |state| {
        state.add_output(&primary, None, 1280, 800);
        state.add_output("secondary", None, 1024, 768);
    });
    assert_eq!(f.manager.mosaic_summary()["outputs"], before["outputs"]);
    assert_eq!(geometries(&f), placed);
}

/// Mosaic (experiment, #2036): an output's overflowing windows are its own
/// again after hotplug, centred, with the same one in front.
#[test]
fn mosaic_overflow_survives_hotplug() {
    use tuna_shell_control::Direction;
    let mut f = layout_windows();
    for (client, conn, queue) in [
        (&mut f.client_a, &f.conn_a, &mut f.queue_a),
        (&mut f.client_b, &f.conn_b, &mut f.queue_b),
    ] {
        let toplevel = client.toplevel.as_ref().unwrap();
        toplevel.set_min_size(1000, 760);
        toplevel.set_max_size(1000, 760);
        client.surface.as_ref().unwrap().commit();
        sync_client(&mut f.comp, conn, queue, client);
    }
    let (a, b) = (f.id_a, f.id_b);
    assert!(f.manager.resize_window(a, 1000, 760));
    assert!(f.manager.resize_window(b, 1000, 760));
    f.comp.state.add_output("secondary", None, 1024, 768);
    f.manager.set_mosaic(true);
    mosaic_move_to(&mut f, a, Direction::Right);
    mosaic_move_to(&mut f, b, Direction::Right);
    // Alpha, the older one, stays in front once nothing has focus.
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    f.manager.reconcile(&mut f.comp.state);
    f.manager.focus(&mut f.comp.state, None);
    f.manager.reconcile(&mut f.comp.state);
    let before = f.manager.mosaic_summary()["outputs"]["secondary"].clone();
    assert_eq!(before["overflow"].as_array().unwrap().len(), 2, "{before}");
    assert_eq!(before["front"], serde_json::json!(a), "{before}");

    mosaic_hotplug(&mut f, |state| assert!(state.remove_output("secondary")));
    f.manager.focus(&mut f.comp.state, None);
    mosaic_hotplug(&mut f, |state| {
        state.add_output("secondary", None, 1024, 768)
    });
    let summary = f.manager.mosaic_summary();
    assert_eq!(summary["outputs"]["secondary"], before, "{summary}");
    assert_eq!(summary["overflow"], serde_json::json!([]), "{summary}");
    for id in [a, b] {
        let loc = f.manager.geometry(id).unwrap().loc;
        assert_eq!((loc.x, loc.y), (1280 + 12, 32));
    }
}

/// Mosaic (experiment, #2036): with workspaces spanning every output,
/// `new-workspace` moves a window its own output has no room for, and
/// brings it back once that output has.
#[test]
fn mosaic_new_workspace_policy_applies_per_output() {
    use tuna_shell_control::Direction;
    let mut f = mosaic_overflowing(MosaicOverflow::Transient);
    let policy = tuna_shell_control::WorkspacePolicy {
        only_on_primary: false,
        ..Default::default()
    };
    f.manager.apply_workspace_policy(&mut f.comp.state, policy);
    f.comp.state.add_output("secondary", None, 1280, 800);
    let (a, b) = (f.id_a, f.id_b);
    mosaic_move_to(&mut f, a, Direction::Right);
    f.manager.set_mosaic_overflow(MosaicOverflow::NewWorkspace);
    mosaic_tick(&mut f);
    // Each window has an output to itself: nothing has to leave.
    assert_eq!(f.manager.mosaic_deadline(), None);

    mosaic_move_to(&mut f, b, Direction::Right);
    mosaic_tick(&mut f);
    mosaic_move_when_due(&mut f);
    assert_eq!((workspace_of(&f, a), workspace_of(&f, b)), (0, 1));
    let summary = f.manager.mosaic_summary();
    assert_eq!(
        summary["outputs"]["secondary"]["tiled"],
        serde_json::json!([b]),
        "{summary}"
    );

    // Small enough to share the secondary output, it returns.
    fix_beta_size(&mut f, (400, 300));
    mosaic_tick(&mut f);
    mosaic_move_when_due(&mut f);
    assert_eq!((workspace_of(&f, a), workspace_of(&f, b)), (0, 0));
    let summary = f.manager.mosaic_summary();
    let tiled = summary["outputs"]["secondary"]["tiled"].as_array().unwrap();
    assert_eq!(tiled.len(), 2, "{summary}");
}

/// Alpha 500x400 and beta 300x200, tiled in one row in open order, with
/// their app ids set and the user's order kept in `store`.
fn mosaic_with_order_store(store: &std::path::Path) -> Fixture {
    let mut f = layout_windows();
    f.client_a.toplevel.as_ref().unwrap().set_app_id("a".into());
    f.client_b.toplevel.as_ref().unwrap().set_app_id("b".into());
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.resize_window(f.id_a, 500, 400));
    assert!(f.manager.resize_window(f.id_b, 300, 200));
    assert!(f.id_a < f.id_b, "beta is the newer window");
    f.manager.set_mosaic_order_store(store.to_owned());
    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    f
}

/// Super+drag `id` from near its corner to `to`, and keep holding it.
fn mosaic_hold(f: &mut Fixture, id: u64, to: Point<f64, Logical>) {
    // At its place, where the press aims.
    while f.manager.step_mosaic(1.0 / 60.0) {}
    let from = f.manager.geometry(id).unwrap().loc + Point::from((20, 20));
    mosaic_hold_from(f, id, from.to_f64(), to);
}

/// Super+drag `id`, which is under `from`, to `to`, and keep holding it.
fn mosaic_hold_from(f: &mut Fixture, id: u64, from: Point<f64, Logical>, to: Point<f64, Logical>) {
    f.manager.pointer_motion(&mut f.comp.state, from, 10);
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 11);
    assert!(f.manager.grab_active());
    assert_eq!(f.manager.model().focused(), Some(id));
    f.manager.pointer_motion(&mut f.comp.state, to, 12);
    f.manager.reconcile(&mut f.comp.state);
}

/// Let go of the window [`mosaic_hold`] holds.
fn mosaic_let_go(f: &mut Fixture) {
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 13);
    assert!(!f.manager.grab_active());
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    f.manager.reconcile(&mut f.comp.state);
}

/// Super+drag `id` from near its corner and drop it with the pointer at `to`.
fn mosaic_drag(f: &mut Fixture, id: u64, to: Point<f64, Logical>) {
    mosaic_hold(f, id, to);
    mosaic_let_go(f);
}

fn mosaic_centre(f: &Fixture, id: u64) -> Point<f64, Logical> {
    let g = f.manager.geometry(id).unwrap();
    (g.loc + Point::from((g.size.w / 2, g.size.h / 2))).to_f64()
}

/// Mosaic (experiment, #2033): a tiled window dropped with the pointer
/// over another's slot takes that slot in the order; dropped nearest its own
/// place it goes back. The order outlives the compositor.
#[test]
fn mosaic_drop_on_a_slot_reorders_and_persists_across_relaunch() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("tuna/mosaic-order.json");
    let mut f = mosaic_with_order_store(&store);
    let (a, b) = (f.id_a, f.id_b);
    let tiled = |f: &Fixture| f.manager.mosaic_summary()["tiled"].clone();
    let x = |f: &Fixture, id| f.manager.geometry(id).unwrap().loc.x;
    assert_eq!(tiled(&f), serde_json::json!([a, b]));
    assert_eq!((x(&f, a), x(&f, b)), (236, 744));

    // In free space nearest its own place, and over its own slot: back in
    // its place, nothing saved.
    let own = mosaic_centre(&f, a);
    for to in [(640.0, 700.0).into(), own] {
        mosaic_drag(&mut f, a, to);
        assert_eq!(tiled(&f), serde_json::json!([a, b]));
        assert_eq!((x(&f, a), x(&f, b)), (236, 744));
    }

    let to = mosaic_centre(&f, b);
    mosaic_drag(&mut f, a, to);
    assert_eq!(tiled(&f), serde_json::json!([b, a]));
    assert_eq!((x(&f, b), x(&f, a)), (236, 544));

    // A new compositor, its windows opened alpha first as before.
    drop(f);
    let f = mosaic_with_order_store(&store);
    assert_eq!(tiled(&f), serde_json::json!([f.id_b, f.id_a]));
    assert_eq!((x(&f, f.id_b), x(&f, f.id_a)), (236, 544));
}

/// Mosaic (experiment, #2298): a keyboard swap (Super+Ctrl+Shift+arrow) is
/// kept across relaunches as a drop is; a focus move and a refused swap
/// save nothing.
#[test]
fn mosaic_keyboard_swap_persists_across_relaunch() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("tuna/mosaic-order.json");
    let chord = |f: &mut Fixture, keys: &[u32]| {
        let keys = [&[SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE], keys].concat();
        for key in &keys {
            press(&mut f.manager, &mut f.comp, *key);
        }
        for key in keys.iter().rev() {
            release(&mut f.manager, &mut f.comp, *key);
        }
        f.manager.reconcile(&mut f.comp.state);
    };

    let mut f = mosaic_with_order_store(&store);
    let (a, b) = (f.id_a, f.id_b);
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    chord(&mut f, &[ARROW_RIGHT_KEYCODE]);
    assert_eq!(f.manager.model().focused(), Some(b), "the focus moved");
    // Beta is at the right edge already.
    chord(&mut f, &[SHIFT_LEFT_KEYCODE, ARROW_RIGHT_KEYCODE]);
    assert_mosaic_order_untouched(f, &store);

    let mut f = mosaic_with_order_store(&store);
    let (a, b) = (f.id_a, f.id_b);
    assert!(f.manager.focus(&mut f.comp.state, Some(b)));
    chord(&mut f, &[SHIFT_LEFT_KEYCODE, ARROW_LEFT_KEYCODE]);
    assert_mosaic_tiled(&f, &[b, a]);

    // A new compositor, its windows opened alpha first as before.
    drop(f);
    let f = mosaic_with_order_store(&store);
    assert_mosaic_tiled(&f, &[f.id_b, f.id_a]);
}

/// Mosaic (experiment, #2033): held over another window's slot, the tile
/// preview shows where the dragged window lands: not the slot itself, as
/// the row is centred again. Over its own slot, or in free space nearest its
/// own place, there is none.
#[test]
fn mosaic_drag_previews_where_the_window_lands() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = mosaic_with_order_store(&dir.path().join("mosaic-order.json"));
    let (a, b) = (f.id_a, f.id_b);
    for to in [(640.0, 700.0).into(), mosaic_centre(&f, a)] {
        mosaic_hold(&mut f, a, to);
        assert_eq!(f.manager.tile_preview(&f.comp.state), None, "at {to:?}");
        mosaic_let_go(&mut f);
    }

    let (to, slot) = (mosaic_centre(&f, b), f.manager.geometry(b).unwrap());
    mosaic_hold(&mut f, a, to);
    let (dragged, rect) = f.manager.tile_preview(&f.comp.state).expect("a preview");
    assert_eq!(dragged, a);
    assert_ne!(rect, slot);
    mosaic_let_go(&mut f);
    assert_mosaic_tiled(&f, &[b, a]);
    assert_eq!(f.manager.geometry(a), Some(rect));
    assert_eq!(f.manager.tile_preview(&f.comp.state), None);
}

/// Mosaic (experiment, #2033): a tiled window dropped in free space takes the
/// nearest place in the order, lands where the preview showed, and the order
/// outlives the compositor.
#[test]
fn mosaic_drop_in_free_space_takes_the_nearest_place_and_persists() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("mosaic-order.json");
    let mut f = mosaic_with_order_store(&store);
    let (a, b) = (f.id_a, f.id_b);
    let x = |f: &Fixture, id| f.manager.geometry(id).unwrap().loc.x;
    // Right of beta, which ends at 1044, clear of the screen edge.
    mosaic_hold(&mut f, a, (1150.0, 416.0).into());
    let (dragged, rect) = f.manager.tile_preview(&f.comp.state).expect("a preview");
    assert_eq!(dragged, a);
    mosaic_let_go(&mut f);
    assert_mosaic_tiled(&f, &[b, a]);
    assert_eq!(f.manager.geometry(a), Some(rect));
    assert_eq!((x(&f, b), x(&f, a)), (236, 544));
    assert_eq!(f.manager.tile_preview(&f.comp.state), None);

    // A new compositor, its windows opened alpha first as before.
    drop(f);
    let f = mosaic_with_order_store(&store);
    assert_mosaic_tiled(&f, &[f.id_b, f.id_a]);
    assert_eq!((x(&f, f.id_b), x(&f, f.id_a)), (236, 544));
}

/// Mosaic (experiment, #2033): a nudge of up to 8 px off the window's own
/// slot is no drop in free space.
#[test]
fn mosaic_nudge_into_free_space_keeps_the_order() {
    for (travel, moves) in [(8.0, false), (9.0, true)] {
        let mut f = layout_windows();
        assert!(f.manager.resize_window(f.id_a, 1000, 400));
        assert!(f.manager.resize_window(f.id_b, 300, 200));
        f.manager.set_mosaic(true);
        let c = mosaic_open(&mut f, "c");
        let (a, b) = (f.id_a, f.id_b);
        while f.manager.step_mosaic(1.0 / 60.0) {}
        assert_mosaic_tiled(&f, &[a, b, c.id]);
        // Alpha is alone in the top row: beside it, the row below is nearest.
        let slot = f.manager.geometry(a).unwrap();
        assert!(slot.loc.y + slot.size.h <= f.manager.geometry(b).unwrap().loc.y);
        let from = Point::from((slot.loc.x + slot.size.w - 4, slot.loc.y + 200)).to_f64();
        mosaic_hold_from(&mut f, a, from, from + Point::from((travel, 0.0)));
        let preview = f.manager.tile_preview(&f.comp.state);
        assert_eq!(preview.is_some(), moves, "after {travel} px");
        mosaic_let_go(&mut f);
        let order = if moves { [b, c.id, a] } else { [a, b, c.id] };
        assert_mosaic_tiled(&f, &order);
    }
}

/// Mosaic (experiment, #2033): the user chose to float this window, so
/// dropped in free space it stays there, and the others keep their order.
#[test]
fn mosaic_floated_window_dropped_in_free_space_stays_floating() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("mosaic-order.json");
    let mut f = mosaic_with_order_store(&store);
    let (a, b) = (f.id_a, f.id_b);
    let c = mosaic_open(&mut f, "c");
    let float = tuna_shell_control::WindowAction::ToggleMosaicFloat;
    assert!(f.manager.window_action(&mut f.comp.state, a, float));
    f.manager.reconcile(&mut f.comp.state);
    assert_mosaic_tiled(&f, &[b, c.id]);
    mosaic_hold(&mut f, a, (1150.0, 416.0).into());
    assert_eq!(f.manager.tile_preview(&f.comp.state), None);
    let held = f.manager.geometry(a);
    mosaic_let_go(&mut f);
    assert_mosaic_tiled(&f, &[b, c.id]);
    assert_eq!(f.manager.geometry(a), held);
    // Waits for a write under way.
    drop(f);
    assert!(!store.exists(), "an order was saved");
}

/// Mosaic (experiment, #2033): the transient in front dropped in free space
/// stays where it is dropped, in front, and changes no order.
#[test]
fn mosaic_transient_dropped_in_free_space_stays_there() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("mosaic-order.json");
    let mut f = mosaic_overflowing_with_order_store(&store);
    let (a, b) = (f.id_a, f.id_b);
    assert!(f.manager.focus(&mut f.comp.state, Some(b)));
    f.manager.reconcile(&mut f.comp.state);
    assert_mosaic_transients(&f, b, &[]);
    let to = Point::from((1200.0, 100.0));
    assert!(!f.manager.geometry(a).unwrap().to_f64().contains(to));
    mosaic_hold(&mut f, b, to);
    assert_eq!(f.manager.tile_preview(&f.comp.state), None);
    let held = f.manager.geometry(b);
    mosaic_let_go(&mut f);
    assert_mosaic_tiled(&f, &[a]);
    assert_mosaic_transients(&f, b, &[]);
    assert_eq!(f.manager.geometry(b), held);
    // Waits for a write under way.
    drop(f);
    assert!(!store.exists(), "an order was saved");
}

/// Mosaic (experiment, #2033): the drop ranks shrunk windows by their use
/// anew, so the preview has the size the dragged window grows back to.
#[test]
fn mosaic_drag_previews_the_size_a_shrunk_window_lands_at() {
    let mut f = mosaic_shrunk(true);
    let (a, b) = (f.id_a, f.id_b);
    let shrunk = f.manager.geometry(b).unwrap().size;
    assert!(shrunk.w < 870, "beta was not shrunk: {shrunk:?}");
    let to = mosaic_centre(&f, a);
    mosaic_hold(&mut f, b, to);
    let (dragged, rect) = f.manager.tile_preview(&f.comp.state).expect("a preview");
    assert_eq!(dragged, b);
    assert_eq!((rect.size.w, rect.size.h), (870, 690));
    mosaic_let_go(&mut f);
    assert_mosaic_tiled(&f, &[b, a]);
    assert_eq!(f.manager.geometry(b), Some(rect));
}

/// Mosaic (experiment, #2033): a window that goes away during the drag is
/// left out of the preview, as it is out of the layout after the drop.
#[test]
fn mosaic_drag_preview_leaves_out_a_window_minimized_meanwhile() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = mosaic_with_order_store(&dir.path().join("mosaic-order.json"));
    let (a, b) = (f.id_a, f.id_b);
    let c = mosaic_open(&mut f, "c");
    let to = mosaic_centre(&f, b);
    mosaic_hold(&mut f, a, to);
    let (_, with_c) = f.manager.tile_preview(&f.comp.state).expect("a preview");
    assert!(f.manager.minimize(&mut f.comp.state, c.id));
    let (_, rect) = f.manager.tile_preview(&f.comp.state).expect("a preview");
    assert_ne!(rect, with_c);
    mosaic_let_go(&mut f);
    assert_mosaic_tiled(&f, &[b, a]);
    assert_eq!(f.manager.geometry(a), Some(rect));
}

/// Mosaic (experiment, #2033): a window that opens, or comes back, during
/// the drag is in the preview, at the place it takes in the layout after the
/// drop.
#[test]
fn mosaic_drag_preview_makes_room_for_a_window_that_joins_meanwhile() {
    use tuna_shell_control::WindowAction::{ToggleMosaicFloat, ToggleTiledLeft};
    let lands_with = |f: &mut Fixture, alone: Option<Rectangle<i32, Logical>>, tiled: &[u64]| {
        let (_, rect) = f.manager.tile_preview(&f.comp.state).expect("a preview");
        assert_ne!(Some(rect), alone);
        mosaic_let_go(f);
        assert_mosaic_tiled(f, tiled);
        assert_eq!(f.manager.geometry(f.id_a), Some(rect));
    };

    // Opened: as the newest, also when its app had the first place before.
    for remembered in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut f = mosaic_with_order_store(&dir.path().join("mosaic-order.json"));
        let (a, b) = (f.id_a, f.id_b);
        if remembered {
            let c = mosaic_open(&mut f, "c");
            mosaic_drop_on(&mut f, c.id, a);
            assert_mosaic_tiled(&f, &[c.id, a, b]);
            mosaic_close(&mut f, c);
        }
        let to = mosaic_centre(&f, b);
        mosaic_hold(&mut f, a, to);
        let alone = f.manager.tile_preview(&f.comp.state).map(|(_, rect)| rect);
        let c = mosaic_open(&mut f, "c");
        lands_with(&mut f, alone, &[b, a, c.id]);
    }

    // Minimized, floated above the mosaic or tiled to an edge, and back.
    for action in [None, Some(ToggleMosaicFloat), Some(ToggleTiledLeft)] {
        let dir = tempfile::tempdir().unwrap();
        let mut f = mosaic_with_order_store(&dir.path().join("mosaic-order.json"));
        let (a, b) = (f.id_a, f.id_b);
        let c = mosaic_open(&mut f, "c");
        assert!(match action {
            None => f.manager.minimize(&mut f.comp.state, c.id),
            Some(action) => f.manager.window_action(&mut f.comp.state, c.id, action),
        });
        // Above the tiled one, which covers its corner.
        assert!(f.manager.focus(&mut f.comp.state, Some(a)));
        f.manager.reconcile(&mut f.comp.state);
        assert_mosaic_tiled(&f, &[a, b]);
        let to = mosaic_centre(&f, b);
        mosaic_hold(&mut f, a, to);
        let alone = f.manager.tile_preview(&f.comp.state).map(|(_, rect)| rect);
        assert!(match action {
            None => f.manager.focus(&mut f.comp.state, Some(c.id)),
            Some(action) => f.manager.window_action(&mut f.comp.state, c.id, action),
        });
        f.manager.reconcile(&mut f.comp.state);
        lands_with(&mut f, alone, &[b, a, c.id]);
    }
}

/// Mosaic (experiment, #2033): a window that changes its own size during the
/// drag has the new one in the preview, as in the layout after the drop.
#[test]
fn mosaic_drag_preview_follows_a_window_resized_meanwhile() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = mosaic_with_order_store(&dir.path().join("mosaic-order.json"));
    let (a, b) = (f.id_a, f.id_b);
    let to = mosaic_centre(&f, b);
    mosaic_hold(&mut f, a, to);
    let (_, before) = f.manager.tile_preview(&f.comp.state).expect("a preview");
    fix_beta_size(&mut f, (400, 300));
    f.manager.reconcile(&mut f.comp.state);
    let (_, rect) = f.manager.tile_preview(&f.comp.state).expect("a preview");
    assert_ne!(rect, before);
    mosaic_let_go(&mut f);
    assert_mosaic_tiled(&f, &[b, a]);
    assert_eq!(f.manager.geometry(a), Some(rect));
}

/// Mosaic (experiment, #2033): at a screen edge a tiled window's preview is
/// the area it snaps to; without `edge-tiling` it is where a drop in free
/// space lands.
#[test]
fn mosaic_drag_to_a_screen_edge_previews_the_snap() {
    for edge_tiling in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut f = mosaic_with_order_store(&dir.path().join("mosaic-order.json"));
        f.manager.apply_workspace_policy(
            &mut f.comp.state,
            tuna_shell_control::WorkspacePolicy {
                edge_tiling,
                ..Default::default()
            },
        );
        let a = f.id_a;
        mosaic_hold(&mut f, a, (1279.0, 400.0).into());
        let right = Rectangle::new((640, 32).into(), (640, 768).into());
        // Without edge tiling the edge is free space beyond beta.
        let behind = Rectangle::new((544, 216).into(), (500, 400).into());
        assert_eq!(
            f.manager.tile_preview(&f.comp.state),
            Some((a, if edge_tiling { right } else { behind }))
        );
    }
}

/// A further window of alpha's client.
struct ExtraWindow {
    id: u64,
    surface: wayland_client::protocol::wl_surface::WlSurface,
    xdg: XdgSurface,
    top: XdgToplevel,
}

/// Open a 200x200 window of `app` on the active workspace.
fn mosaic_open(f: &mut Fixture, app: &str) -> ExtraWindow {
    let before: Vec<u64> = f.manager.model().windows().map(|w| w.id).collect();
    let qh = f.queue_a.handle();
    let compositor = f.client_a.compositor.as_ref().unwrap();
    let surface = compositor.create_surface(&qh, ());
    let base = f.client_a.xdg_base.as_ref().unwrap();
    let xdg = base.get_xdg_surface(&surface, &qh, ());
    let top = xdg.get_toplevel(&qh, ());
    top.set_app_id(app.into());
    // Fixed-size, so that every window of these tests fits in one row.
    top.set_min_size(200, 200);
    top.set_max_size(200, 200);
    surface.commit();
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    f.manager.reconcile(&mut f.comp.state);
    let mut opened = f.manager.model().windows().map(|w| w.id);
    let id = opened.find(|id| !before.contains(id)).unwrap();
    drop(opened);
    assert!(f.manager.resize_window(id, 200, 200));
    f.manager.reconcile(&mut f.comp.state);
    ExtraWindow {
        id,
        surface,
        xdg,
        top,
    }
}

fn mosaic_close(f: &mut Fixture, window: ExtraWindow) {
    window.top.destroy();
    window.xdg.destroy();
    window.surface.destroy();
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.geometry(window.id).is_none());
}

/// Drop `id` on the slot of `target`.
fn mosaic_drop_on(f: &mut Fixture, id: u64, target: u64) {
    let to = mosaic_centre(f, target);
    mosaic_drag(f, id, to);
}

#[track_caller]
fn assert_mosaic_tiled(f: &Fixture, ids: &[u64]) {
    let summary = f.manager.mosaic_summary();
    assert_eq!(summary["tiled"], serde_json::json!(ids), "{summary}");
}

/// Mosaic (experiment, #2033): a reopened window takes the place its
/// closed one left, not one a window of the same app still has.
#[test]
fn mosaic_reopened_window_takes_the_place_left_among_its_apps_windows() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = mosaic_with_order_store(&dir.path().join("mosaic-order.json"));
    let b = f.id_b;
    // Alpha stays out of it.
    assert!(f.manager.minimize(&mut f.comp.state, f.id_a));
    f.manager.reconcile(&mut f.comp.state);
    let c1 = mosaic_open(&mut f, "c");
    let d = mosaic_open(&mut f, "d");
    let c2 = mosaic_open(&mut f, "c");
    let (first, last) = (c1.id, c2.id);
    mosaic_drop_on(&mut f, b, last);
    assert_mosaic_tiled(&f, &[first, d.id, last, b]);

    // The first of the app's two places.
    mosaic_close(&mut f, c1);
    assert_mosaic_tiled(&f, &[d.id, last, b]);
    let c1 = mosaic_open(&mut f, "c");
    assert_mosaic_tiled(&f, &[c1.id, d.id, last, b]);

    // The last one, and the one between, reopened alone.
    mosaic_close(&mut f, c2);
    let c2 = mosaic_open(&mut f, "c");
    assert_mosaic_tiled(&f, &[c1.id, d.id, c2.id, b]);
    mosaic_close(&mut f, c1);
    mosaic_close(&mut f, d);
    let d = mosaic_open(&mut f, "d");
    assert_mosaic_tiled(&f, &[d.id, c2.id, b]);
    let c1 = mosaic_open(&mut f, "c");
    assert_mosaic_tiled(&f, &[c1.id, d.id, c2.id, b]);

    // A third window of the app has no place: it goes last.
    let c3 = mosaic_open(&mut f, "c");
    assert_mosaic_tiled(&f, &[c1.id, d.id, c2.id, b, c3.id]);
}

/// Mosaic (experiment, #2033): a window of the same app on another
/// workspace does not take a reopened window's place.
#[test]
fn mosaic_reopened_window_takes_its_place_with_its_app_on_another_workspace() {
    use tuna_shell_control::WindowAction;
    let dir = tempfile::tempdir().unwrap();
    let mut f = mosaic_with_order_store(&dir.path().join("mosaic-order.json"));
    let (a, b) = (f.id_a, f.id_b);
    let away = mosaic_open(&mut f, "c");
    let right = WindowAction::MoveToWorkspaceRight;
    assert!(f.manager.window_action(&mut f.comp.state, away.id, right));
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!((workspace_of(&f, a), workspace_of(&f, away.id)), (0, 1));

    let c = mosaic_open(&mut f, "c");
    assert_mosaic_tiled(&f, &[a, b, c.id]);
    mosaic_drop_on(&mut f, c.id, a);
    assert_mosaic_tiled(&f, &[c.id, a, b]);
    mosaic_close(&mut f, c);
    let c = mosaic_open(&mut f, "c");
    assert_mosaic_tiled(&f, &[c.id, a, b]);

    // Nor does dragging that one, on its own workspace.
    assert!(f.manager.switch_relative(&mut f.comp.state, 1));
    f.manager.reconcile(&mut f.comp.state);
    let d = mosaic_open(&mut f, "d");
    assert_mosaic_tiled(&f, &[away.id, d.id]);
    mosaic_drop_on(&mut f, away.id, d.id);
    assert_mosaic_tiled(&f, &[d.id, away.id]);
    assert!(f.manager.switch_relative(&mut f.comp.state, -1));
    f.manager.reconcile(&mut f.comp.state);
    mosaic_close(&mut f, c);
    let c = mosaic_open(&mut f, "c");
    assert_mosaic_tiled(&f, &[c.id, a, b]);
}

/// Mosaic (experiment, #2033): after a relaunch, a window of the same app
/// that opened first on another workspace leaves the place free here.
#[test]
fn mosaic_relaunched_window_takes_its_place_with_its_app_on_another_workspace() {
    use tuna_shell_control::WindowAction;
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("mosaic-order.json");
    let mut f = mosaic_with_order_store(&store);
    let c = mosaic_open(&mut f, "c");
    let a = f.id_a;
    mosaic_drop_on(&mut f, c.id, a);
    drop(f);

    let mut f = mosaic_with_order_store(&store);
    let away = mosaic_open(&mut f, "c");
    let right = WindowAction::MoveToWorkspaceRight;
    assert!(f.manager.window_action(&mut f.comp.state, away.id, right));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    f.manager.reconcile(&mut f.comp.state);
    let c = mosaic_open(&mut f, "c");
    assert_mosaic_tiled(&f, &[c.id, f.id_a, f.id_b]);
}

/// Mosaic (experiment, #2033): a minimized window keeps its place, also
/// from a new window of its app, and a window opened since the drag stays
/// behind those the user arranged.
#[test]
fn mosaic_reopened_window_leaves_minimized_and_newer_windows_their_places() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = mosaic_with_order_store(&dir.path().join("mosaic-order.json"));
    let (a, b) = (f.id_a, f.id_b);
    let c1 = mosaic_open(&mut f, "c");
    let c2 = mosaic_open(&mut f, "c");
    mosaic_drop_on(&mut f, c1.id, a);
    assert_mosaic_tiled(&f, &[c1.id, a, b, c2.id]);
    let d = mosaic_open(&mut f, "d");

    assert!(f.manager.minimize(&mut f.comp.state, c1.id));
    f.manager.reconcile(&mut f.comp.state);
    mosaic_close(&mut f, c2);
    let c2 = mosaic_open(&mut f, "c");
    assert_mosaic_tiled(&f, &[a, b, c2.id, d.id]);

    // Minimized during a drag, too.
    mosaic_drop_on(&mut f, b, a);
    assert_mosaic_tiled(&f, &[b, a, c2.id, d.id]);
    mosaic_close(&mut f, c2);
    let c2 = mosaic_open(&mut f, "c");
    assert_mosaic_tiled(&f, &[b, a, c2.id, d.id]);
    assert!(f.manager.focus(&mut f.comp.state, Some(c1.id)));
    f.manager.reconcile(&mut f.comp.state);
    assert_mosaic_tiled(&f, &[c1.id, b, a, c2.id, d.id]);

    // A window reopened while its neighbour is minimized is ahead of it.
    assert!(f.manager.minimize(&mut f.comp.state, b));
    mosaic_close(&mut f, c1);
    let c1 = mosaic_open(&mut f, "c");
    assert!(f.manager.focus(&mut f.comp.state, Some(b)));
    f.manager.reconcile(&mut f.comp.state);
    assert_mosaic_tiled(&f, &[c1.id, b, a, c2.id, d.id]);
}

/// Mosaic (experiment, #2033): the saved order is for windows that open. One
/// that moves to another output, or back, joins there as the newest.
#[test]
fn mosaic_window_moved_to_another_output_joins_as_the_newest() {
    use tuna_shell_control::Direction;
    let dir = tempfile::tempdir().unwrap();
    let mut f = mosaic_with_order_store(&dir.path().join("mosaic-order.json"));
    let (a, b) = (f.id_a, f.id_b);
    f.comp.state.add_output("secondary", None, 1024, 768);
    f.manager.reconcile(&mut f.comp.state);
    mosaic_drop_on(&mut f, b, a);
    assert_mosaic_tiled(&f, &[b, a]);
    mosaic_move_to(&mut f, b, Direction::Right);
    assert_mosaic_tiled(&f, &[a]);
    mosaic_move_to(&mut f, b, Direction::Left);
    assert_mosaic_tiled(&f, &[a, b]);
}

/// Alpha and beta as [`mosaic_with_order_store`] has them, then beta takes
/// a fixed 1000x700, too large to fit beside alpha however small that is.
fn mosaic_overflowing_with_order_store(store: &std::path::Path) -> Fixture {
    let mut f = mosaic_with_order_store(store);
    fix_beta_size(&mut f, (1000, 700));
    f.manager.reconcile(&mut f.comp.state);
    f
}

/// What [`mosaic_with_miniature`] opened. Alpha and `small` are tiled,
/// `front` is the transient in front and beta a miniature.
struct WithMiniature {
    f: Fixture,
    small: ExtraWindow,
    front: ExtraWindow,
}

/// Alpha 1000x700 (it can shrink) and a fixed 200x200 window tiled, a
/// fixed 1000x700 beta stashed over alpha's slot, and a fixed 900x700
/// window in front.
fn mosaic_with_miniature() -> WithMiniature {
    let mut f = mosaic_overflowing(MosaicOverflow::Transient);
    assert!(f.manager.resize_window(f.id_a, 1000, 700));
    let small = mosaic_open(&mut f, "small");
    let front = mosaic_open(&mut f, "front");
    front.top.set_min_size(900, 700);
    front.top.set_max_size(900, 700);
    front.surface.commit();
    sync_client(&mut f.comp, &f.conn_a, &mut f.queue_a, &mut f.client_a);
    assert!(f.manager.resize_window(front.id, 900, 700));
    assert!(f.manager.focus(&mut f.comp.state, Some(front.id)));
    f.manager.reconcile(&mut f.comp.state);
    assert_mosaic_tiled(&f, &[f.id_a, small.id]);
    assert_mosaic_transients(&f, front.id, &[f.id_b]);
    let slot = f.manager.geometry(f.id_a).unwrap().to_f64();
    assert!(slot.contains(slot_center(&f, f.id_b)));
    WithMiniature { f, small, front }
}

/// `front` is the transient in front, and `stashed` are the miniatures.
#[track_caller]
fn assert_mosaic_transients(f: &Fixture, front: u64, stashed: &[u64]) {
    let summary = f.manager.mosaic_summary();
    assert_eq!(summary["front"], front, "{summary}");
    let stash = summary["stash"].as_array().unwrap();
    let ids: Vec<u64> = stash.iter().map(|s| s["id"].as_u64().unwrap()).collect();
    assert_eq!(ids, stashed, "{summary}");
    let overflow = summary["overflow"].as_array().unwrap();
    assert_eq!(overflow.len(), 1 + stashed.len(), "{summary}");
    assert!(overflow.contains(&front.into()), "{summary}");
}

/// Mosaic (experiment, #2033): the transient dropped on a tiled window's
/// slot swaps with it, landing where the preview showed, and the order
/// outlives the compositor.
#[test]
fn mosaic_drop_of_the_transient_on_a_slot_swaps_and_persists_across_relaunch() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("mosaic-order.json");
    let mut f = mosaic_overflowing_with_order_store(&store);
    let (a, b) = (f.id_a, f.id_b);
    assert!(f.manager.focus(&mut f.comp.state, Some(b)));
    f.manager.reconcile(&mut f.comp.state);
    assert_mosaic_tiled(&f, &[a]);
    assert_mosaic_transients(&f, b, &[]);
    let to = mosaic_centre(&f, a) + Point::from((30.0, 0.0));
    mosaic_hold(&mut f, b, to);
    let (dragged, rect) = f.manager.tile_preview(&f.comp.state).expect("a preview");
    assert_eq!(dragged, b);
    mosaic_let_go(&mut f);
    assert_mosaic_tiled(&f, &[b]);
    assert_mosaic_transients(&f, a, &[]);
    assert_eq!(f.manager.geometry(b), Some(rect));

    // A new compositor, its windows opened alpha first as before.
    drop(f);
    let f = mosaic_overflowing_with_order_store(&store);
    assert_mosaic_tiled(&f, &[f.id_b]);
    assert_mosaic_transients(&f, f.id_a, &[]);
}

/// Mosaic (experiment, #2033): the tiled window a transient swaps with is
/// the one in front, not a window that overflowed before it.
#[test]
fn mosaic_swapped_out_window_is_the_transient_in_front() {
    let WithMiniature {
        mut f,
        small,
        front,
    } = mosaic_with_miniature();
    let (a, b) = (f.id_a, f.id_b);
    let to = mosaic_centre(&f, a);
    mosaic_hold(&mut f, front.id, to);
    let (_, rect) = f.manager.tile_preview(&f.comp.state).expect("a preview");
    mosaic_let_go(&mut f);
    assert_mosaic_tiled(&f, &[front.id, small.id]);
    assert_mosaic_transients(&f, a, &[b]);
    assert_eq!(f.manager.geometry(front.id), Some(rect));
}

/// Mosaic (experiment, #2033): a tiled window dropped on a miniature, here
/// over its own slot, swaps with it and lands centred, as the preview shows.
#[test]
fn mosaic_drop_on_a_miniature_swaps_with_it() {
    let WithMiniature {
        mut f,
        small,
        front,
    } = mosaic_with_miniature();
    let (a, b) = (f.id_a, f.id_b);
    // Above the transient in front, which covers its corner.
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    f.manager.reconcile(&mut f.comp.state);
    let (tile, to) = (f.manager.geometry(a), slot_center(&f, b));
    mosaic_hold(&mut f, a, to);
    let (dragged, rect) = f.manager.tile_preview(&f.comp.state).expect("a preview");
    assert_eq!(dragged, a);
    assert_eq!(rect, Rectangle::new((140, 66).into(), (1000, 700).into()));
    assert_ne!(Some(rect), tile);
    mosaic_let_go(&mut f);
    assert_mosaic_tiled(&f, &[b, small.id]);
    assert_mosaic_transients(&f, a, &[front.id]);
    assert_eq!(f.manager.geometry(a), Some(rect));
}

/// Mosaic (experiment, #2033): a swap that would leave another tiled window
/// without room, and a transient dropped on a miniature, change nothing.
#[test]
fn mosaic_refused_swap_keeps_the_order_and_shows_no_preview() {
    let WithMiniature {
        mut f,
        small,
        front,
    } = mosaic_with_miniature();
    let (a, b) = (f.id_a, f.id_b);
    let (slot, miniature) = (mosaic_centre(&f, small.id), slot_center(&f, b));
    for (id, to) in [
        (front.id, slot),
        (front.id, miniature),
        (small.id, miniature),
    ] {
        assert!(f.manager.focus(&mut f.comp.state, Some(id)));
        f.manager.reconcile(&mut f.comp.state);
        mosaic_hold(&mut f, id, to);
        let dropped = f.manager.geometry(front.id);
        assert_eq!(f.manager.tile_preview(&f.comp.state), None, "at {to:?}");
        mosaic_let_go(&mut f);
        assert_mosaic_tiled(&f, &[a, small.id]);
        assert_mosaic_transients(&f, front.id, &[b]);
        assert_eq!(f.manager.geometry(front.id), dropped, "stays there");
    }
}

/// Mosaic (experiment, #2033): the transient lies over the tiled windows,
/// so a click or a nudge of up to 8 px on it is no swap.
#[test]
fn mosaic_nudge_of_the_transient_over_a_slot_does_not_swap() {
    for (travel, swaps) in [(0.0, false), (8.0, false), (9.0, true)] {
        let mut f = mosaic_overflowing(MosaicOverflow::Transient);
        let (a, b) = (f.id_a, f.id_b);
        let from = mosaic_centre(&f, a);
        mosaic_hold_from(&mut f, b, from, from + Point::from((travel, 0.0)));
        let preview = f.manager.tile_preview(&f.comp.state);
        assert_eq!(preview.is_some(), swaps, "after {travel} px");
        mosaic_let_go(&mut f);
        assert_mosaic_tiled(&f, &[if swaps { b } else { a }]);
    }
}

/// Mosaic (experiment, #2033): under `new-workspace` the overflowing window
/// is about to leave, so dropping it on a slot swaps nothing.
#[test]
fn mosaic_new_workspace_policy_does_not_swap() {
    let mut f = mosaic_overflowing(MosaicOverflow::NewWorkspace);
    let (a, b) = (f.id_a, f.id_b);
    let to = mosaic_centre(&f, a) + Point::from((30.0, 0.0));
    mosaic_hold(&mut f, b, to);
    assert_eq!(f.manager.tile_preview(&f.comp.state), None);
    mosaic_let_go(&mut f);
    assert_mosaic_tiled(&f, &[a]);
    assert_mosaic_transients(&f, b, &[]);
}

/// Alpha is still ahead of beta, and no order was saved.
fn assert_mosaic_order_untouched(f: Fixture, store: &std::path::Path) {
    let tiled = f.manager.mosaic_summary()["tiled"].clone();
    assert_eq!(tiled, serde_json::json!([f.id_a, f.id_b]));
    // Waits for a write under way.
    drop(f);
    assert!(!store.exists(), "an order was saved");
}

/// Mosaic (experiment, #2033): the release of a snapping (Shift) move is
/// ignored, over a slot as at a screen edge.
#[test]
fn mosaic_snapping_move_over_a_slot_keeps_the_order() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("mosaic-order.json");
    let mut f = mosaic_with_order_store(&store);
    let (a, to) = (f.id_a, mosaic_centre(&f, f.id_b));
    let home = f.manager.geometry(a).unwrap();
    mosaic_hold(&mut f, a, to);
    press(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    f.manager
        .pointer_motion(&mut f.comp.state, to + Point::from((1.0, 0.0)), 12);
    assert_eq!(f.manager.tile_preview(&f.comp.state), None);
    mosaic_let_go(&mut f);
    release(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    assert_eq!(f.manager.geometry(a).unwrap(), home);
    assert_mosaic_order_untouched(f, &store);
}

/// Mosaic (experiment, #2033): `edge-tiling` is about screen edges, so
/// drops on a slot reorder without it.
#[test]
fn mosaic_drop_on_a_slot_reorders_without_edge_tiling() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = mosaic_with_order_store(&dir.path().join("mosaic-order.json"));
    f.manager.apply_workspace_policy(
        &mut f.comp.state,
        tuna_shell_control::WorkspacePolicy {
            edge_tiling: false,
            ..Default::default()
        },
    );
    let (a, b) = (f.id_a, f.id_b);
    let to = mosaic_centre(&f, b);
    mosaic_hold(&mut f, a, to);
    let (_, rect) = f.manager.tile_preview(&f.comp.state).expect("a preview");
    mosaic_let_go(&mut f);
    assert_eq!(
        f.manager.mosaic_summary()["tiled"],
        serde_json::json!([b, a])
    );
    assert_eq!(f.manager.geometry(a), Some(rect));
}

/// Mosaic (experiment, #2033): a click that ends a keyboard move (Alt+F7)
/// is not a drop on the slot under the pointer.
#[test]
fn mosaic_click_ending_a_keyboard_move_keeps_the_order() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("mosaic-order.json");
    let mut f = mosaic_with_order_store(&store);
    let (a, to) = (f.id_a, mosaic_centre(&f, f.id_b));
    f.manager.pointer_motion(&mut f.comp.state, to, 10);
    assert!(f
        .manager
        .window_action(&mut f.comp.state, a, tuna_shell_control::WindowAction::Move));
    assert!(f.manager.grab_active());
    assert_eq!(f.manager.tile_preview(&f.comp.state), None);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 11);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 12);
    assert!(!f.manager.grab_active());
    f.manager.reconcile(&mut f.comp.state);
    assert_mosaic_order_untouched(f, &store);
}

/// Mosaic (experiment, #2033): a touch move lifted over a slot reorders,
/// one the device cancels there does not.
#[test]
fn mosaic_touch_drop_reorders_and_a_cancelled_one_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("mosaic-order.json");
    let hold = |f: &mut Fixture| {
        f.manager.set_touch_capability(&mut f.comp.state, true);
        let from = f.manager.geometry(f.id_a).unwrap().loc + Point::from((20, 20));
        let to = mosaic_centre(f, f.id_b);
        press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
        f.manager
            .touch_down(&mut f.comp.state, 0, from.to_f64(), 10);
        assert!(f.manager.grab_active());
        f.manager.touch_motion(&mut f.comp.state, 0, to, 11);
    };
    let mut f = mosaic_with_order_store(&store);
    hold(&mut f);
    f.manager.cancel_touch(&mut f.comp.state);
    assert!(!f.manager.grab_active());
    f.manager.reconcile(&mut f.comp.state);
    assert_mosaic_order_untouched(f, &store);

    let mut f = mosaic_with_order_store(&store);
    hold(&mut f);
    f.manager.touch_up(&mut f.comp.state, 0, 12);
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(
        f.manager.mosaic_summary()["tiled"],
        serde_json::json!([f.id_b, f.id_a])
    );
}

/// Mosaic (experiment, #2033): only a slot the user can see takes a drop,
/// not one whose window went away during the drag, nor one under a window
/// that covers the work area, nor any in the overview or on a workspace
/// switched to during the drag.
#[test]
fn mosaic_drop_on_a_slot_not_shown_keeps_the_order() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("mosaic-order.json");
    let mut f = mosaic_with_order_store(&store);
    let (a, b) = (f.id_a, f.id_b);
    let to = mosaic_centre(&f, b);
    mosaic_hold(&mut f, a, to);
    assert!(f.manager.tile_preview(&f.comp.state).is_some());
    assert!(f.manager.minimize(&mut f.comp.state, b));
    assert_eq!(f.manager.tile_preview(&f.comp.state), None);
    mosaic_let_go(&mut f);
    assert!(f.manager.focus(&mut f.comp.state, Some(b)));
    f.manager.reconcile(&mut f.comp.state);
    assert_mosaic_order_untouched(f, &store);

    let mut f = mosaic_with_order_store(&store);
    let (a, b) = (f.id_a, f.id_b);
    let to = mosaic_centre(&f, b);
    mosaic_hold(&mut f, a, to);
    assert!(f.manager.tile_preview(&f.comp.state).is_some());
    assert!(f.manager.set_maximized(&mut f.comp.state, b, true));
    assert_eq!(f.manager.tile_preview(&f.comp.state), None);
    mosaic_let_go(&mut f);
    assert!(f.manager.set_maximized(&mut f.comp.state, b, false));
    f.manager.reconcile(&mut f.comp.state);
    assert_mosaic_order_untouched(f, &store);

    let mut f = mosaic_with_order_store(&store);
    let (a, to) = (f.id_a, mosaic_centre(&f, f.id_b));
    mosaic_hold(&mut f, a, to);
    assert!(f.manager.tile_preview(&f.comp.state).is_some());
    f.manager.set_overview_open(true);
    assert_eq!(f.manager.tile_preview(&f.comp.state), None);
    mosaic_let_go(&mut f);
    f.manager.set_overview_open(false);
    f.manager.reconcile(&mut f.comp.state);
    assert_mosaic_order_untouched(f, &store);

    // Both windows are on every workspace, so only the layout is not.
    let mut f = mosaic_with_order_store(&store);
    let (a, b) = (f.id_a, f.id_b);
    for id in [a, b] {
        let action = tuna_shell_control::WindowAction::ToggleSticky;
        assert!(f.manager.window_action(&mut f.comp.state, id, action));
    }
    f.manager.reconcile(&mut f.comp.state);
    let to = mosaic_centre(&f, b);
    mosaic_hold(&mut f, a, to);
    assert!(f.manager.tile_preview(&f.comp.state).is_some());
    assert!(f.manager.switch_relative(&mut f.comp.state, 1));
    assert_eq!(f.manager.tile_preview(&f.comp.state), None);
    mosaic_let_go(&mut f);
    assert_mosaic_order_untouched(f, &store);
}

/// Alpha 500x400 and beta a fixed 1000x700, which does not fit beside it
/// (1280x768 work area), with Mosaic on under `policy`; beta has focus.
fn mosaic_overflowing(policy: MosaicOverflow) -> Fixture {
    let mut f = layout_windows();
    assert!(f.manager.resize_window(f.id_a, 500, 400));
    fix_beta_size(&mut f, (1000, 700));
    assert!(f.id_a < f.id_b, "beta is the newer window");
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    f.manager.set_mosaic(true);
    f.manager.set_mosaic_overflow(policy);
    f.manager.reconcile(&mut f.comp.state);
    f
}

/// Beta's client makes `size` its minimum and maximum, and takes it.
fn fix_beta_size(f: &mut Fixture, size: (i32, i32)) {
    let toplevel = f.client_b.toplevel.as_ref().unwrap();
    toplevel.set_min_size(size.0, size.1);
    toplevel.set_max_size(size.0, size.1);
    f.client_b.surface.as_ref().unwrap().commit();
    sync_client(&mut f.comp, &f.conn_b, &mut f.queue_b, &mut f.client_b);
    assert!(f.manager.resize_window(f.id_b, size.0, size.1));
}

fn workspace_of(f: &Fixture, id: u64) -> u32 {
    f.manager.model().window(id).unwrap().workspace
}

/// One runtime tick's workspace work: reconcile, then compaction.
fn mosaic_tick(f: &mut Fixture) {
    f.manager.reconcile(&mut f.comp.state);
    f.manager.reconcile_dynamic_workspaces(
        false,
        std::time::Duration::ZERO,
        1280,
        tuna_shell_control::motion::MotionPolicy::default(),
    );
}

/// Make the pending Mosaic move: not a millisecond early, then on time.
fn mosaic_move_when_due(f: &mut Fixture) {
    let due = f.manager.mosaic_deadline().expect("a move is pending");
    let left = due.saturating_duration_since(std::time::Instant::now());
    assert!(left <= std::time::Duration::from_millis(200), "{left:?}");
    let early = due - std::time::Duration::from_millis(1);
    assert!(!f.manager.run_mosaic_timers(&mut f.comp.state, early));
    assert!(f.manager.run_mosaic_timers(&mut f.comp.state, due));
    mosaic_tick(f);
}

/// Mosaic's default `transient` overflow policy (#2177): a window that
/// does not fit, and a maximized one, stay on their workspace.
#[test]
fn mosaic_transient_policy_keeps_overflow_on_its_workspace() {
    assert_eq!(MosaicOverflow::default(), MosaicOverflow::Transient);
    let mut f = mosaic_overflowing(MosaicOverflow::Transient);
    let summary = f.manager.mosaic_summary();
    assert_eq!(summary["overflow_policy"], "transient");
    assert_eq!(summary["overflow"], serde_json::json!([f.id_b]));
    assert_eq!(f.manager.mosaic_deadline(), None);
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, true));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.mosaic_deadline(), None);
    assert_eq!((workspace_of(&f, f.id_a), workspace_of(&f, f.id_b)), (0, 0));
}

/// `new-workspace` (#2177): the window that does not fit moves alone to a
/// new workspace after 200 ms, with the view, and returns once it fits.
#[test]
fn mosaic_new_workspace_policy_moves_overflow_and_returns_it_when_it_fits() {
    let mut f = mosaic_overflowing(MosaicOverflow::NewWorkspace);
    assert_eq!((workspace_of(&f, f.id_a), workspace_of(&f, f.id_b)), (0, 0));
    mosaic_move_when_due(&mut f);
    assert_eq!((workspace_of(&f, f.id_a), workspace_of(&f, f.id_b)), (0, 1));
    assert_eq!(f.manager.model().active_workspace(), 1);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    let summary = f.manager.mosaic_summary();
    assert_eq!(summary["overflow_policy"], "new-workspace");
    assert_eq!(
        summary["moved"],
        serde_json::json!([{"id": f.id_b, "home": 0}])
    );
    // It still does not fit: nothing more happens.
    mosaic_tick(&mut f);
    assert_eq!(f.manager.mosaic_deadline(), None);

    // Smaller, it fits beside alpha again.
    fix_beta_size(&mut f, (300, 200));
    mosaic_tick(&mut f);
    mosaic_move_when_due(&mut f);
    assert_eq!(workspace_of(&f, f.id_b), 0);
    assert_eq!(f.manager.model().active_workspace(), 0);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    let summary = f.manager.mosaic_summary();
    assert_eq!(summary["tiled"], serde_json::json!([f.id_a, f.id_b]));
    assert_eq!(summary["moved"], serde_json::json!([]));
    assert_eq!(f.manager.mosaic_deadline(), None);
}

/// `new-workspace`: a maximized or fullscreen window goes to its own
/// workspace and comes back when restored; a change shorter than the
/// debounce moves nothing, and neither does covering a workspace alone.
#[test]
fn mosaic_new_workspace_policy_moves_maximized_and_fullscreen_windows() {
    let mut f = layout_windows();
    assert!(f.manager.resize_window(f.id_a, 500, 400));
    assert!(f.manager.resize_window(f.id_b, 300, 200));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    f.manager.set_mosaic(true);
    f.manager.set_mosaic_overflow(MosaicOverflow::NewWorkspace);
    mosaic_tick(&mut f);
    let start = (f.manager.geometry(f.id_a), f.manager.geometry(f.id_b));

    // Restored before the debounce ends.
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, true));
    mosaic_tick(&mut f);
    assert!(f.manager.mosaic_deadline().is_some());
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, false));
    mosaic_tick(&mut f);
    assert_eq!(f.manager.mosaic_deadline(), None);

    let cover = |f: &mut Fixture, fullscreen: bool, on: bool| {
        let state = &mut f.comp.state;
        assert!(match fullscreen {
            true => f.manager.set_fullscreen(state, f.id_a, on),
            false => f.manager.set_maximized(state, f.id_a, on),
        });
        mosaic_tick(f);
    };
    for fullscreen in [false, true] {
        cover(&mut f, fullscreen, true);
        mosaic_move_when_due(&mut f);
        assert_eq!((workspace_of(&f, f.id_a), workspace_of(&f, f.id_b)), (1, 0));
        assert_eq!(f.manager.model().active_workspace(), 1);
        assert_eq!(f.manager.model().focused(), Some(f.id_a));
        // Alone there, it stays while it covers the screen.
        mosaic_tick(&mut f);
        assert_eq!(f.manager.mosaic_deadline(), None);

        cover(&mut f, fullscreen, false);
        mosaic_move_when_due(&mut f);
        assert_eq!((workspace_of(&f, f.id_a), workspace_of(&f, f.id_b)), (0, 0));
        assert_eq!(f.manager.model().active_workspace(), 0);
        assert_eq!(f.manager.model().focused(), Some(f.id_a));
        assert_eq!(
            (f.manager.geometry(f.id_a), f.manager.geometry(f.id_b)),
            start,
            "both windows are back in their places"
        );
    }
}

/// `new-workspace`: the way home survives workspaces being renumbered,
/// and a window coming back unfocused does not take the view or focus.
#[test]
fn mosaic_new_workspace_policy_follows_renumbering_and_keeps_focus() {
    let mut f = mosaic_overflowing(MosaicOverflow::NewWorkspace);
    mosaic_move_when_due(&mut f);
    // A third window on alpha's workspace goes to one prepended before
    // it, so alpha's is now 1 and beta's 2.
    let (conn, mut queue, mut client) = connect(&mut f.comp);
    assert!(f.manager.switch_workspace(&mut f.comp.state, 0));
    map_toplevel(&mut f.comp, &conn, &mut queue, &mut client, "gamma");
    f.manager.reconcile(&mut f.comp.state);
    let gamma = f.manager.model().focused().unwrap();
    assert!(gamma != f.id_a && gamma != f.id_b);
    assert!(f
        .manager
        .insert_workspace_and_move(&mut f.comp.state, gamma, 0));
    assert_eq!((workspace_of(&f, f.id_a), workspace_of(&f, f.id_b)), (1, 2));
    assert_eq!(
        f.manager.mosaic_summary()["moved"],
        serde_json::json!([{"id": f.id_b, "home": 1}])
    );
    fix_beta_size(&mut f, (300, 200));
    mosaic_tick(&mut f);
    mosaic_move_when_due(&mut f);
    assert_eq!(workspace_of(&f, f.id_b), workspace_of(&f, f.id_a));

    // With the user back on alpha's workspace, beta returns behind alpha's
    // focus.
    let mut f = mosaic_overflowing(MosaicOverflow::NewWorkspace);
    mosaic_move_when_due(&mut f);
    assert!(f.manager.switch_workspace(&mut f.comp.state, 0));
    fix_beta_size(&mut f, (300, 200));
    mosaic_tick(&mut f);
    mosaic_move_when_due(&mut f);
    assert_eq!(workspace_of(&f, f.id_b), 0);
    assert_eq!(f.manager.model().active_workspace(), 0);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
}

/// `new-workspace`: a fixed number of workspaces leaves nowhere to make a
/// new one, so the window stays, as under `transient`; a window the user
/// moves elsewhere, or a policy change, ends the way back.
#[test]
fn mosaic_new_workspace_policy_yields_to_fixed_workspaces_and_the_user() {
    let mut f = mosaic_overflowing(MosaicOverflow::Transient);
    f.manager.model_mut().set_fixed_workspace_count(Some(3));
    f.manager.set_mosaic_overflow(MosaicOverflow::NewWorkspace);
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.mosaic_deadline(), None);
    assert_eq!(workspace_of(&f, f.id_b), 0);

    let mut f = mosaic_overflowing(MosaicOverflow::NewWorkspace);
    mosaic_move_when_due(&mut f);
    assert!(f.manager.move_to_workspace(&mut f.comp.state, f.id_b, 2));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.mosaic_summary()["moved"], serde_json::json!([]));

    let mut f = mosaic_overflowing(MosaicOverflow::NewWorkspace);
    mosaic_move_when_due(&mut f);
    f.manager.set_mosaic_overflow(MosaicOverflow::Transient);
    fix_beta_size(&mut f, (300, 200));
    mosaic_tick(&mut f);
    assert_eq!(f.manager.mosaic_deadline(), None);
    assert_eq!(workspace_of(&f, f.id_b), 1, "windows stay where they are");
}

/// Map a parented toplevel of alpha's client, as a file chooser does.
fn map_strip_dialog(
    f: &mut ThreeFixture,
    title: &str,
) -> (u64, WlSurface, XdgSurface, XdgToplevel) {
    let qh = f.queue_a.handle();
    let surface = f
        .client_a
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let xdg = f
        .client_a
        .xdg_base
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, ());
    let top = xdg.get_toplevel(&qh, ());
    top.set_title(title.into());
    top.set_parent(f.client_a.toplevel.as_ref());
    surface.commit();
    sync_three(f);
    f.manager.reconcile(&mut f.comp.state);
    let id = f
        .manager
        .model()
        .windows()
        .find(|window| window.title == title)
        .unwrap()
        .id;
    (id, surface, xdg, top)
}

fn assert_centered_on(manager: &WindowManager, dialog: u64, parent: u64) {
    let d = manager.geometry(dialog).unwrap();
    let p = manager.geometry(parent).unwrap();
    // Centered, but on the 1280px output while the parent is.
    let x = (p.loc.x + (p.size.w - d.size.w) / 2)
        .min((p.loc.x + p.size.w).max(1280) - d.size.w)
        .max(p.loc.x.min(0));
    assert_eq!(d.loc.x, x);
    // Vertically too, but never under the top bar (32px).
    assert_eq!(d.loc.y, (p.loc.y + (p.size.h - d.size.h) / 2).max(32));
}

#[test]
fn scroll_dialog_floats_over_its_parent_and_takes_no_column() {
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let ids = [f.id_a, f.id_b, f.id_c];
    let columns = ids.map(|id| f.manager.geometry(id).unwrap());
    let (dialog, ..) = map_strip_dialog(&mut f, "chooser");
    assert_eq!(
        f.manager.window_layout(dialog),
        Some(WindowLayout::Floating)
    );
    assert_eq!(f.manager.model().focused(), Some(dialog));
    assert_eq!(ids.map(|id| f.manager.geometry(id).unwrap()), columns);
    assert_centered_on(&f.manager, dialog, f.id_a);
    // The unsized 800px dialog is wider than its 616px column.
    assert_eq!(f.manager.geometry(dialog).unwrap().loc.x, 0);
    assert_eq!(f.manager.render_entries().last().unwrap().0, dialog);

    // It follows its parent as the strip scrolls. A plain wheel event
    // would go to the client, so pan the view directly.
    f.manager.set_motion_allowed(false);
    assert!(f.manager.scroll_strip_view(&mut f.comp.state, 100.0));
    f.manager.reconcile(&mut f.comp.state);
    assert_ne!(f.manager.geometry(f.id_a).unwrap(), columns[0]);
    assert_centered_on(&f.manager, dialog, f.id_a);

    // Maximize and unmaximize requests never turn it into a column.
    f.manager.set_maximized(&mut f.comp.state, dialog, false);
    assert_eq!(
        f.manager.window_layout(dialog),
        Some(WindowLayout::Floating)
    );
}

/// Focus on a tab's dialog shows that tab: a modal dialog takes the focus
/// its parent is asked for, so the parent itself is never focused.
#[test]
fn focusing_a_dialog_shows_its_parents_tab() {
    let mut f = three_tabs();
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    assert_eq!(f.manager.tab_hidden_ids(), vec![f.id_a, f.id_c]);
    let (dialog, ..) = map_strip_dialog(&mut f, "chooser");
    f.manager.focus(&mut f.comp.state, Some(dialog));
    assert_eq!(f.manager.tab_hidden_ids(), vec![f.id_b, f.id_c]);
}

#[test]
fn scroll_column_keys_start_from_the_dialogs_parent() {
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let (dialog, ..) = map_strip_dialog(&mut f, "chooser");
    let chord = |f: &mut ThreeFixture, shift: bool, key: u32| {
        press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
        if shift {
            press(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
        }
        press(&mut f.manager, &mut f.comp, key);
        release(&mut f.manager, &mut f.comp, key);
        if shift {
            release(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
        }
        release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    };
    // Left of the first column there is nothing: the dialog keeps focus.
    chord(&mut f, false, ARROW_LEFT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(dialog));
    chord(&mut f, false, ARROW_RIGHT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    f.manager.focus(&mut f.comp.state, Some(dialog));
    chord(&mut f, true, ARROW_RIGHT_KEYCODE);
    let a = f.manager.geometry(f.id_a).unwrap();
    let b = f.manager.geometry(f.id_b).unwrap();
    assert!(a.loc.x > b.loc.x, "the parent's column moved");
    assert_centered_on(&f.manager, dialog, f.id_a);
    assert_eq!(f.manager.model().focused(), Some(dialog));
}

#[test]
fn scroll_toggle_keeps_a_dialog_floating_and_restores_its_place() {
    let mut f = three_windows();
    let (dialog, ..) = map_strip_dialog(&mut f, "chooser");
    let before = f.manager.geometry(dialog).unwrap();
    f.manager.set_scroll(&mut f.comp.state, true);
    // A repeated enable (settings echo) must not lose the stash.
    f.manager.set_scroll(&mut f.comp.state, true);
    assert_eq!(
        f.manager.window_layout(dialog),
        Some(WindowLayout::Floating)
    );
    assert_centered_on(&f.manager, dialog, f.id_a);
    f.manager.set_scroll(&mut f.comp.state, false);
    assert_eq!(f.manager.geometry(dialog).unwrap(), before);
}

#[test]
fn scroll_dialog_follows_parent_changes_after_mapping() {
    let mut f = three_windows();
    f.manager.set_scroll(&mut f.comp.state, true);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let (dialog, _surface, _xdg, top) = map_strip_dialog(&mut f, "chooser");
    top.set_parent(None);
    sync_three(&mut f);
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.window_layout(dialog), Some(WindowLayout::Strip));
    top.set_parent(f.client_a.toplevel.as_ref());
    sync_three(&mut f);
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(
        f.manager.window_layout(dialog),
        Some(WindowLayout::Floating)
    );
    assert_centered_on(&f.manager, dialog, f.id_a);
}

/// Titles of the strip's windows left to right, a, b then the new "gamma"
/// mapped under `position` (focus is on b, the last of two columns... a
/// is first).
fn open_position_order(position: OpenWindowPosition, focus_a: bool) -> Vec<String> {
    let mut f = layout_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    if focus_a {
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    }
    f.manager.set_open_window_position(position);
    let (conn_c, mut queue_c, mut client_c) = connect(&mut f.comp);
    map_toplevel(&mut f.comp, &conn_c, &mut queue_c, &mut client_c, "gamma");
    f.manager.reconcile(&mut f.comp.state);
    let mut windows: Vec<_> = f
        .manager
        .model()
        .windows()
        .map(|w| (w.id, w.title.clone()))
        .collect();
    windows.sort_by_key(|(id, _)| f.manager.geometry(*id).unwrap().loc.x);
    windows.into_iter().map(|(_, title)| title).collect()
}

#[test]
fn open_window_position_places_new_column() {
    let title = |f: &Fixture, id| {
        f.manager
            .model()
            .windows()
            .find(|w| w.id == id)
            .unwrap()
            .title
            .clone()
    };
    let f = layout_windows();
    let (a, b) = (title(&f, f.id_a), title(&f, f.id_b));
    drop(f);
    let g = || "gamma".to_string();
    // Focus on a (first column).
    assert_eq!(
        open_position_order(OpenWindowPosition::Right, true),
        vec![a.clone(), g(), b.clone()]
    );
    assert_eq!(
        open_position_order(OpenWindowPosition::Left, true),
        vec![g(), a.clone(), b.clone()]
    );
    assert_eq!(
        open_position_order(OpenWindowPosition::Start, false),
        vec![g(), a.clone(), b.clone()]
    );
    assert_eq!(
        open_position_order(OpenWindowPosition::End, true),
        vec![a.clone(), b.clone(), g()]
    );
    // Below and above join the focused column, so the strip keeps two
    // columns and gamma shares a's.
    for position in [OpenWindowPosition::Below, OpenWindowPosition::Above] {
        let mut f = layout_windows();
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
        f.manager.set_open_window_position(position);
        let (conn_c, mut queue_c, mut client_c) = connect(&mut f.comp);
        map_toplevel(&mut f.comp, &conn_c, &mut queue_c, &mut client_c, "gamma");
        f.manager.reconcile(&mut f.comp.state);
        let gamma = f
            .manager
            .model()
            .windows()
            .find(|w| w.title == "gamma")
            .unwrap()
            .id;
        let (ga, gg, gb) = (
            f.manager.geometry(f.id_a).unwrap(),
            f.manager.geometry(gamma).unwrap(),
            f.manager.geometry(f.id_b).unwrap(),
        );
        assert_eq!(ga.loc.x, gg.loc.x, "{position:?} shares a's column");
        assert!(gb.loc.x > ga.loc.x, "{position:?} leaves b in its column");
        if position == OpenWindowPosition::Below {
            assert!(gg.loc.y > ga.loc.y);
        } else {
            assert!(gg.loc.y < ga.loc.y);
        }
    }
    // Focus on b (last): left lands between a and b.
    assert_eq!(
        open_position_order(OpenWindowPosition::Left, false),
        vec![a, g(), b]
    );
}

#[test]
fn super_shift_w_cycles_open_window_position() {
    let mut f = layout_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert_eq!(f.manager.open_window_position(), OpenWindowPosition::Right);
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    let mut seen = Vec::new();
    for _ in 0..6 {
        press(&mut f.manager, &mut f.comp, W_KEYCODE);
        release(&mut f.manager, &mut f.comp, W_KEYCODE);
        seen.push(f.manager.open_window_position());
    }
    assert_eq!(
        seen,
        vec![
            OpenWindowPosition::Left,
            OpenWindowPosition::Start,
            OpenWindowPosition::End,
            OpenWindowPosition::Below,
            OpenWindowPosition::Above,
            OpenWindowPosition::Right
        ]
    );
}

#[test]
fn super_shift_w_asks_for_the_position_to_be_saved() {
    let mut f = layout_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.take_position_writes().is_empty());
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, SHIFT_LEFT_KEYCODE);
    for _ in 0..2 {
        press(&mut f.manager, &mut f.comp, W_KEYCODE);
        release(&mut f.manager, &mut f.comp, W_KEYCODE);
    }
    assert_eq!(
        f.manager.take_position_writes(),
        vec![OpenWindowPosition::Left, OpenWindowPosition::Start]
    );
    // Applying the key (read back) writes nothing.
    f.manager.set_open_window_position(OpenWindowPosition::End);
    assert!(f.manager.take_position_writes().is_empty());
}

const FOCUS_MODE_CHORD: [u32; 3] = [SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, C_KEYCODE];

/// Super+Shift+C (PaperWM's focus-mode switch, #2009) steps through every
/// centering mode and wraps, and asks once per press for it to be saved.
#[test]
fn super_shift_c_cycles_the_focus_mode_and_asks_for_it_to_be_saved() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    clear_three(&mut f);
    assert_eq!(f.manager.centering_mode(), CenterFocusedColumn::Never);
    for mode in [
        CenterFocusedColumn::Always,
        CenterFocusedColumn::Edge,
        CenterFocusedColumn::OnOverflow,
        CenterFocusedColumn::Never,
    ] {
        chord3(&mut f, &FOCUS_MODE_CHORD);
        assert_eq!(f.manager.centering_mode(), mode);
        assert_eq!(f.manager.take_centering_writes(), vec![mode]);
    }
    sync_three(&mut f);
    assert!(!f.client_a.keys.contains(&(C_KEYCODE, true)));
    // Applying the setting (read back) writes nothing.
    assert!(f.manager.set_strip_preferences(
        &mut f.comp.state,
        24,
        vec![0.5],
        CenterFocusedColumn::Always
    ));
    assert!(f.manager.take_centering_writes().is_empty());
}

/// The new mode moves the view at once, without a focus change, while
/// Super+C centers once and leaves the mode alone.
#[test]
fn super_shift_c_centers_the_focused_column_at_once() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    assert_eq!(f.manager.strip_offset(), 632.0);
    chord3(&mut f, &FOCUS_MODE_CHORD);
    // Centered: gap + start - (work - width) / 2 = 16 + 632 - 332.
    assert_eq!(f.manager.strip_offset(), 316.0);
    assert_eq!(f.manager.geometry(f.id_b).unwrap().loc.x, 332);

    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, C_KEYCODE]);
    assert_eq!(f.manager.strip_offset(), 316.0);
    assert_eq!(f.manager.centering_mode(), CenterFocusedColumn::Never);
    assert!(f.manager.take_centering_writes().is_empty());
}

/// PaperWM's edge focus mode (#2009): the focused column sits at the nearer
/// edge of the work area, even when it was already wholly visible.
#[test]
fn edge_focus_mode_aligns_the_focused_column_to_the_nearer_edge() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    let set = |f: &mut ThreeFixture, mode| {
        f.manager
            .set_strip_preferences(&mut f.comp.state, 16, vec![0.5], mode);
    };
    // The middle column is at the left edge at 632, at the right edge at 0
    // and centered at 316: a tie, which goes right.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, C_KEYCODE]);
    assert_eq!(f.manager.strip_offset(), 316.0);
    set(&mut f, CenterFocusedColumn::Edge);
    assert_eq!(f.manager.strip_offset(), 0.0);
    let column = f.manager.geometry(f.id_b).unwrap();
    assert_eq!(column.loc.x + column.size.w, 1280 - 16);

    for (view, aligned) in [(400.0, 632.0), (317.0, 632.0), (315.0, 0.0), (200.0, 0.0)] {
        set(&mut f, CenterFocusedColumn::Never);
        let delta = view - f.manager.strip_offset();
        assert!(f.manager.scroll_strip_view(&mut f.comp.state, delta));
        assert_eq!(f.manager.model().focused(), Some(f.id_b));
        assert_eq!(f.manager.strip_offset(), view);
        set(&mut f, CenterFocusedColumn::Edge);
        assert_eq!(f.manager.strip_offset(), aligned, "from {view}");
        // Following the focus again moves nothing.
        f.manager.focus(&mut f.comp.state, Some(f.id_b));
        assert_eq!(f.manager.strip_offset(), aligned, "again from {view}");
    }

    // The first and last columns stop at the strip's ends.
    for (id, end) in [(f.id_a, 0.0), (f.id_c, 632.0), (f.id_a, 0.0)] {
        f.manager.focus(&mut f.comp.state, Some(id));
        assert_eq!(f.manager.strip_offset(), end);
    }
}

fn strip_titles(f: &Fixture) -> Vec<String> {
    let mut windows: Vec<_> = f
        .manager
        .model()
        .windows()
        .map(|w| (w.id, w.title.clone()))
        .collect();
    windows.sort_by_key(|(id, _)| f.manager.geometry(*id).unwrap().loc.x);
    windows.into_iter().map(|(_, title)| title).collect()
}

fn tap_super(f: &mut Fixture, keys: &[u32]) {
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    for key in keys {
        press(&mut f.manager, &mut f.comp, *key);
    }
    press(&mut f.manager, &mut f.comp, T_KEYCODE);
    release(&mut f.manager, &mut f.comp, T_KEYCODE);
    for key in keys.iter().rev() {
        release(&mut f.manager, &mut f.comp, *key);
    }
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
}

#[test]
fn take_mode_drops_taken_windows_as_columns() {
    let mut f = layout_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    let (conn_c, mut queue_c, mut client_c) = connect(&mut f.comp);
    map_toplevel(&mut f.comp, &conn_c, &mut queue_c, &mut client_c, "gamma");
    f.manager.reconcile(&mut f.comp.state);
    let titles = |f: &Fixture| strip_titles(f);
    assert_eq!(titles(&f), vec!["alpha", "beta", "gamma"]);
    let id_of = |f: &Fixture, title: &str| {
        f.manager
            .model()
            .windows()
            .find(|w| w.title == title)
            .unwrap()
            .id
    };
    let (a, b, g) = (id_of(&f, "alpha"), id_of(&f, "beta"), id_of(&f, "gamma"));
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    tap_super(&mut f, &[]);
    assert_eq!(f.manager.taken_windows(), &[a]);
    assert!(f.manager.focus(&mut f.comp.state, Some(b)));
    tap_super(&mut f, &[CTRL_LEFT_KEYCODE]);
    assert_eq!(f.manager.taken_windows(), &[a, b]);
    assert_eq!(
        titles(&f),
        vec!["alpha", "beta", "gamma"],
        "taking moves nothing"
    );
    assert!(f.manager.focus(&mut f.comp.state, Some(g)));
    tap_super(&mut f, &[]);
    assert!(f.manager.taken_windows().is_empty());
    assert_eq!(titles(&f), vec!["gamma", "alpha", "beta"]);
}

#[test]
fn take_mode_drops_in_place_and_clears_on_mode_change() {
    let mut f = layout_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    let before = strip_titles(&f);
    tap_super(&mut f, &[]);
    assert_eq!(f.manager.taken_windows().len(), 1);
    tap_super(&mut f, &[]);
    assert!(f.manager.taken_windows().is_empty());
    assert_eq!(strip_titles(&f), before);
    tap_super(&mut f, &[]);
    assert_eq!(f.manager.taken_windows().len(), 1);
    assert!(f.manager.set_scroll(&mut f.comp.state, false));
    assert!(f.manager.taken_windows().is_empty());
}

/// Mosaic (#2034): Super+Ctrl+arrows focus the neighbouring window, with
/// Shift they swap the focused window with it.
#[test]
fn mosaic_arrow_chords_focus_and_swap_neighbours() {
    let mut f = three_windows();
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);
    for id in [a, b, c] {
        assert!(f.manager.resize_window(id, 600, 300));
    }
    // A shell owns GNOME's window keys, as in a session.
    f.manager
        .set_accelerators(vec![tuna_shell_control::Accelerator {
            action: 1,
            keysym: 0xff51,
            mods: tuna_shell_control::MOD_LOGO,
            modes: tuna_shell_control::MODE_NORMAL,
        }]);
    assert!(f.manager.focus(&mut f.comp.state, Some(b)));
    let chord = |f: &mut ThreeFixture, keys: &[u32]| {
        let keys = [&[SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE], keys].concat();
        chord3(f, &keys);
        f.manager.reconcile(&mut f.comp.state);
    };

    // Off: nothing moves, neither focus nor windows.
    let floating = rects3(&f);
    for arrow in [
        ARROW_LEFT_KEYCODE,
        ARROW_RIGHT_KEYCODE,
        ARROW_UP_KEYCODE,
        ARROW_DOWN_KEYCODE,
    ] {
        chord(&mut f, &[arrow]);
        chord(&mut f, &[SHIFT_LEFT_KEYCODE, arrow]);
    }
    assert_eq!(f.manager.model().focused(), Some(b));
    assert_eq!(rects3(&f), floating);

    // On: a alone on the top row, b and c below it.
    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    let [top, left, right] = rects3(&f);
    assert!(top.loc.y < left.loc.y && left.loc.y == right.loc.y && left.loc.x < right.loc.x);
    for (arrow, focused) in [
        (ARROW_RIGHT_KEYCODE, c),
        (ARROW_RIGHT_KEYCODE, c), // the edge: focus stays
        (ARROW_LEFT_KEYCODE, b),
        (ARROW_UP_KEYCODE, a),
        (ARROW_DOWN_KEYCODE, b),
    ] {
        chord(&mut f, &[arrow]);
        assert_eq!(f.manager.model().focused(), Some(focused), "{arrow}");
    }
    assert_eq!(rects3(&f), [top, left, right], "focus moves no window");

    // Shift: b changes places with c, then with a, and keeps the focus.
    chord(&mut f, &[SHIFT_LEFT_KEYCODE, ARROW_RIGHT_KEYCODE]);
    assert_eq!(rects3(&f), [top, right, left]);
    chord(&mut f, &[SHIFT_LEFT_KEYCODE, ARROW_UP_KEYCODE]);
    assert_eq!(rects3(&f), [right, top, left]);
    chord(&mut f, &[SHIFT_LEFT_KEYCODE, ARROW_UP_KEYCODE]);
    assert_eq!(rects3(&f), [right, top, left], "the edge: nothing moves");
    assert_eq!(f.manager.model().focused(), Some(b));

    // Under a maximized window the arrangement is held.
    assert!(f.manager.set_maximized(&mut f.comp.state, b, true));
    chord(&mut f, &[ARROW_DOWN_KEYCODE]);
    assert_eq!(f.manager.model().focused(), Some(b));
    assert!(f.manager.set_maximized(&mut f.comp.state, b, false));
    f.manager.reconcile(&mut f.comp.state);

    // A chord the user bound in the shell stays the shell's.
    f.manager
        .set_accelerators(vec![tuna_shell_control::Accelerator {
            action: 7,
            keysym: 0xff54,
            mods: tuna_shell_control::MOD_LOGO | tuna_shell_control::MOD_CTRL,
            modes: tuna_shell_control::MODE_NORMAL,
        }]);
    f.manager.take_accelerators_fired();
    chord(&mut f, &[ARROW_DOWN_KEYCODE]);
    assert_eq!(f.manager.model().focused(), Some(b));
    assert_eq!(f.manager.take_accelerators_fired().len(), 1);
}

/// Mosaic (#2034, #2036): the arrows work on the layout of the output the
/// focused window is on, not only the primary's.
#[test]
fn mosaic_arrow_chords_work_on_a_secondary_output() {
    use tuna_shell_control::Direction;
    let mut f = layout_windows();
    f.comp.state.add_output("secondary", None, 1024, 768);
    let (a, b) = (f.id_a, f.id_b);
    assert!(f.manager.resize_window(a, 400, 300));
    assert!(f.manager.resize_window(b, 300, 250));
    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    mosaic_move_to(&mut f, b, Direction::Right);
    mosaic_move_to(&mut f, a, Direction::Right);
    let tiled = |f: &Fixture| f.manager.mosaic_summary()["outputs"]["secondary"]["tiled"].clone();
    assert_eq!(tiled(&f), serde_json::json!([b, a]));
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));

    let place = |f: &Fixture, id| f.manager.geometry(id).unwrap().loc;
    let before = place(&f, a);
    let arrow = if place(&f, b).x < before.x {
        ARROW_LEFT_KEYCODE
    } else {
        ARROW_UP_KEYCODE
    };
    let chord = |f: &mut Fixture, keys: &[u32]| {
        let keys = [&[SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE], keys].concat();
        for key in &keys {
            press(&mut f.manager, &mut f.comp, *key);
        }
        for key in keys.iter().rev() {
            release(&mut f.manager, &mut f.comp, *key);
        }
        f.manager.reconcile(&mut f.comp.state);
    };
    chord(&mut f, &[arrow]);
    assert_eq!(f.manager.model().focused(), Some(b));
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    chord(&mut f, &[SHIFT_LEFT_KEYCODE, arrow]);
    assert_eq!(f.manager.model().focused(), Some(a));
    assert_eq!(tiled(&f), serde_json::json!([a, b]));
    let after = place(&f, a);
    assert!(after.x < before.x || after.y < before.y, "a did not move");
}

/// Mosaic (#2034, #2037): a swap keeps the recency ranks of the layout it
/// started from, though the focus has moved since: no window changes size.
#[test]
fn mosaic_arrow_chords_swap_shrunk_windows_at_their_sizes() {
    let mut f = layout_windows();
    let (a, b) = (f.id_a, f.id_b);
    assert!(f.manager.resize_window(a, 800, 600));
    assert!(f.manager.resize_window(b, 800, 600));
    assert!(f.manager.focus(&mut f.comp.state, Some(b)));
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    f.manager.set_mosaic(true);
    f.manager.reconcile(&mut f.comp.state);
    let rects = |f: &Fixture| [a, b].map(|id| f.manager.geometry(id).unwrap());
    let chord = |f: &mut Fixture, keys: &[u32]| {
        let keys = [&[SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE], keys].concat();
        for key in &keys {
            press(&mut f.manager, &mut f.comp, *key);
        }
        for key in keys.iter().rev() {
            release(&mut f.manager, &mut f.comp, *key);
        }
        f.manager.reconcile(&mut f.comp.state);
    };

    // Side by side, only b, the less recently used, is shrunk.
    let before = rects(&f);
    assert_eq!((before[0].size.w, before[0].size.h), (800, 600));
    assert_eq!((before[1].size.w, before[1].size.h), (448, 312));
    assert!(before[0].loc.x < before[1].loc.x);
    chord(&mut f, &[ARROW_RIGHT_KEYCODE]);
    assert_eq!(f.manager.model().focused(), Some(b));
    assert_eq!(rects(&f), before, "focus moves no window");

    chord(&mut f, &[SHIFT_LEFT_KEYCODE, ARROW_LEFT_KEYCODE]);
    let after = rects(&f);
    assert_eq!(after.map(|r| r.size), before.map(|r| r.size));
    assert!(after[1].loc.x < before[1].loc.x, "b did not move left");
    assert!(after[1].loc.x < after[0].loc.x, "b is not left of a");
    assert_eq!(f.manager.model().focused(), Some(b));
    let summary = f.manager.mosaic_summary();
    assert_eq!(summary["tiled"], serde_json::json!([b, a]), "{summary}");
    assert_eq!(summary["overflow"], serde_json::json!([]), "{summary}");
}

/// Mosaic (#2034): the arrows lead from an overflowing window back into
/// the arrangement, and never swap it.
#[test]
fn mosaic_arrow_chords_leave_an_overflowing_window() {
    let mut f = mosaic_overflowing(MosaicOverflow::Transient);
    assert_eq!(
        f.manager.mosaic_summary()["overflow"],
        serde_json::json!([f.id_b])
    );
    // Moved aside, alpha lies to its left.
    assert!(f.manager.move_window(f.id_b, 270, 60));
    f.manager.reconcile(&mut f.comp.state);
    let before = f.manager.geometry(f.id_b);
    for keys in [
        &[SHIFT_LEFT_KEYCODE, ARROW_LEFT_KEYCODE][..],
        &[ARROW_RIGHT_KEYCODE][..],
        &[ARROW_LEFT_KEYCODE][..],
    ] {
        assert_eq!(f.manager.model().focused(), Some(f.id_b));
        assert_eq!(f.manager.geometry(f.id_b), before);
        let all = [&[SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE], keys].concat();
        for key in &all {
            press(&mut f.manager, &mut f.comp, *key);
        }
        for key in all.iter().rev() {
            release(&mut f.manager, &mut f.comp, *key);
        }
        f.manager.reconcile(&mut f.comp.state);
    }
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
}

/// Mosaic (#2034): where focus follows the pointer, a swap that puts the
/// neighbour under the resting pointer leaves the focus with the window it
/// moved, so the chord repeats on that window. The pointer takes the focus
/// again once it moves on.
#[test]
fn mosaic_arrow_chords_swap_keeps_the_focus_under_a_resting_pointer() {
    for mode in [FocusMode::Sloppy, FocusMode::Mouse] {
        for rest in [false, true] {
            let mut f = three_windows();
            let (a, b, c) = (f.id_a, f.id_b, f.id_c);
            for id in [a, b, c] {
                assert!(f.manager.resize_window(id, 600, 300));
            }
            assert!(f.manager.focus(&mut f.comp.state, Some(b)));
            f.manager.set_mosaic(true);
            f.manager.reconcile(&mut f.comp.state);
            f.manager.set_focus_policy(FocusPolicy {
                focus_change_on_pointer_rest: rest,
                ..policy(mode)
            });
            // As the runtime does every tick, each past every deadline.
            let mut now = std::time::Instant::now();
            let mut tick = |f: &mut ThreeFixture| {
                now += std::time::Duration::from_secs(2);
                f.manager.reconcile(&mut f.comp.state);
                // Windows spring past the pointer: none takes the focus.
                while f.manager.step_mosaic(1.0 / 60.0) {
                    f.manager.repick_pointer_window(&mut f.comp.state);
                }
                f.manager.repick_pointer_window(&mut f.comp.state);
                f.manager.run_focus_timers(&mut f.comp.state, now);
            };
            let [top, left, right] = rects3(&f);
            let at = left.to_f64().loc + Point::from((300.0, 150.0));
            f.manager.pointer_motion(&mut f.comp.state, at, 1);
            tick(&mut f);
            assert_eq!(f.manager.model().focused(), Some(b));

            let swap = |f: &mut ThreeFixture, arrow| {
                chord3(
                    f,
                    &[
                        SUPER_LEFT_KEYCODE,
                        CTRL_LEFT_KEYCODE,
                        SHIFT_LEFT_KEYCODE,
                        arrow,
                    ],
                );
            };
            swap(&mut f, ARROW_RIGHT_KEYCODE);
            tick(&mut f);
            assert_eq!(rects3(&f), [top, right, left], "{mode:?} rest={rest}");
            assert_eq!(f.manager.window_at(at), Some(c), "c is under the pointer");
            assert_eq!(
                f.manager.model().focused(),
                Some(b),
                "{mode:?} rest={rest}: the swap lost the focus"
            );
            swap(&mut f, ARROW_UP_KEYCODE);
            tick(&mut f);
            assert_eq!(rects3(&f), [right, top, left], "{mode:?} rest={rest}");
            assert_eq!(f.manager.model().focused(), Some(b));

            f.manager
                .pointer_motion(&mut f.comp.state, at + Point::from((60.0, 0.0)), 2);
            tick(&mut f);
            assert_eq!(f.manager.model().focused(), Some(c), "{mode:?} rest={rest}");
        }
    }
}

/// Mosaic (#2034): where focus follows the pointer, the window an arrow
/// focuses keeps the focus when raising it changes what is under the
/// resting pointer: here its dialog, until then below the overflowing
/// window the arrow leaves.
#[test]
fn mosaic_arrow_chords_focus_survives_the_restack_under_a_resting_pointer() {
    for mode in [FocusMode::Sloppy, FocusMode::Mouse] {
        let mut f = mosaic_overflowing(MosaicOverflow::Transient);
        let owner = f.id_a;
        let (dialog, _keep) = map_dialog_of(&mut f, owner, false);
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
        // Moved aside, alpha lies to its left.
        assert!(f.manager.move_window(f.id_b, 270, 60));
        f.manager.reconcile(&mut f.comp.state);
        f.manager.set_focus_policy(policy(mode));
        let g = f.manager.geometry(dialog).unwrap().to_f64();
        let at = g.loc + Point::from((g.size.w / 2.0, g.size.h / 2.0));
        f.manager.pointer_motion(&mut f.comp.state, at, 1);
        f.manager.repick_pointer_window(&mut f.comp.state);
        assert_eq!(f.manager.window_at(at), Some(f.id_b));
        assert_eq!(f.manager.model().focused(), Some(f.id_b));

        let keys = [SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, ARROW_LEFT_KEYCODE];
        for key in keys {
            press(&mut f.manager, &mut f.comp, key);
        }
        for key in keys.iter().rev() {
            release(&mut f.manager, &mut f.comp, *key);
        }
        f.manager.reconcile(&mut f.comp.state);
        f.manager.repick_pointer_window(&mut f.comp.state);
        assert_eq!(f.manager.window_at(at), Some(dialog), "raised with alpha");
        assert_eq!(f.manager.model().focused(), Some(f.id_a), "{mode:?}");
    }
}

/// `org.tuna.shell.strip`'s animation keys, over the defaults (#2025).
fn animation_settings(
    edit: impl FnOnce(&mut tuna_compositor::animation_settings::AnimationKeys),
) -> tuna_compositor::animation_settings::AnimationSettings {
    let mut keys = Default::default();
    edit(&mut keys);
    let (settings, invalid) =
        tuna_compositor::animation_settings::AnimationSettings::from_keys(&keys);
    assert!(invalid.is_empty(), "{invalid:?}");
    settings
}

/// Switch to the next workspace and back at `start`, and return how the
/// switch back was recorded: its motion, planned duration and frames.
fn timed_switch(
    f: &mut ThreeFixture,
    policy: tuna_shell_control::MotionPolicy,
    start: std::time::Duration,
) -> (String, f64) {
    let ms = std::time::Duration::from_millis;
    f.manager
        .observe_workspace_slide(1280, policy, false, start);
    assert!(f.manager.switch_relative(&mut f.comp.state, 1));
    f.manager
        .observe_workspace_slide(1280, policy, false, start);
    let slide = f.manager.workspace_slide_mut();
    slide.step(start);
    slide.step(start + ms(20_000));
    assert!(!slide.running(), "the switch did not settle");
    let last = slide.snapshot(start)["history"]
        .as_array()
        .and_then(|history| history.last().cloned())
        .expect("a recorded switch");
    assert!(f.manager.switch_relative(&mut f.comp.state, -1));
    // Settle the way back at once, as the overview does.
    f.manager
        .observe_workspace_slide(1280, policy, true, start + ms(20_000));
    (
        last["motion"].as_str().unwrap().to_owned(),
        last["duration_ms"].as_f64().unwrap(),
    )
}

#[test]
fn strip_animation_settings_time_workspace_switches_in_scroll_mode_only() {
    use tuna_shell_control::{MotionLevel, MotionPolicy};
    let mut f = three_windows();
    let full = MotionPolicy::default();
    let reduced = MotionPolicy::new(MotionLevel::FadeOnly, 1.0);
    let off = MotionPolicy::new(MotionLevel::Off, 1.0);
    let mut start = std::time::Duration::from_secs(10);
    let mut switch = |f: &mut ThreeFixture, policy| {
        start += std::time::Duration::from_secs(100);
        timed_switch(f, policy, start)
    };
    let slide = |ms: f64| ("slide".to_owned(), ms);
    let fade = |ms: f64| ("fade".to_owned(), ms);

    // The floating layout keeps GNOME's 250 ms whatever the strip's keys say.
    let eased = animation_settings(|keys| {
        keys.workspace_switch = "easing duration-ms=100 curve=linear".into();
    });
    f.manager.set_animation_settings(eased);
    assert_eq!(switch(&mut f, full), slide(250.0));

    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert_eq!(switch(&mut f, full), slide(100.0));
    assert_eq!(
        switch(&mut f, MotionPolicy::new(MotionLevel::Full, 2.0)),
        slide(200.0)
    );
    // Defaults are unchanged; `animation-time` alone retimes them.
    f.manager.set_animation_settings(Default::default());
    assert_eq!(switch(&mut f, full), slide(250.0));
    f.manager
        .set_animation_settings(animation_settings(|keys| keys.time = 0.4));
    assert_eq!(switch(&mut f, full), slide(400.0));

    // niri's spring settles in its own time. Reduced Motion crossfades
    // over `animation-time` instead, and animations off stays instant.
    let sprung = animation_settings(|keys| keys.workspace_switch = "spring".into());
    f.manager.set_animation_settings(sprung);
    let (motion, duration) = switch(&mut f, full);
    assert_eq!(motion, "slide");
    assert!((300.0..450.0).contains(&duration), "{duration} ms");
    assert_eq!(switch(&mut f, reduced), fade(250.0));
    assert_eq!(switch(&mut f, off), ("off".to_owned(), 0.0));

    // `off` switches at once with motion on.
    let instant = animation_settings(|keys| keys.workspace_switch = "off".into());
    f.manager.set_animation_settings(instant);
    assert_eq!(switch(&mut f, full).1, 0.0);
}

#[test]
fn strip_animation_settings_drive_view_and_window_motion() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    let settle = |f: &mut ThreeFixture| while f.manager.step_strip_view(1.0 / 60.0) {};
    settle(&mut f);
    let linear = "easing duration-ms=100 curve=linear";
    f.manager.set_animation_settings(animation_settings(|keys| {
        keys.view_movement = linear.into();
        keys.window_movement = linear.into();
        keys.window_resize = "off".into();
    }));

    // The view crosses its 632 px in 100 ms, linearly.
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    let from = f.manager.strip_view();
    assert_eq!((from, f.manager.strip_offset()), (632.0, 0.0));
    f.manager.step_strip_view(0.0);
    assert!(f.manager.step_strip_view(0.05));
    assert!((f.manager.strip_view() - 316.0).abs() < 1e-6);
    assert!(!f.manager.step_strip_view(0.05));
    assert_eq!(f.manager.strip_view(), 0.0);

    // Super+R widens alpha at once and pushes beta over 100 ms.
    let before = f.manager.render_geometry(f.id_b).unwrap();
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    let target = f.manager.geometry(f.id_b).unwrap();
    assert_ne!(target.loc.x, before.loc.x);
    assert!(f.manager.step_strip_view(0.05));
    assert_eq!(
        strip_drawn_geometry(&f.manager, f.id_a).unwrap().size,
        f.manager.geometry(f.id_a).unwrap().size
    );
    let shown = strip_drawn_geometry(&f.manager, f.id_b).unwrap().loc.x;
    assert!(
        (shown - (before.loc.x + target.loc.x) / 2).abs() <= 1,
        "{shown}"
    );

    // Reduced Motion lands everything at once.
    f.manager.set_motion_allowed(false);
    assert!(!f.manager.step_strip_view(0.0));
    assert_eq!(
        strip_drawn_geometry(&f.manager, f.id_b).unwrap().loc.x,
        target.loc.x
    );
}

/// Scroll mode, settled, with every strip animation a 250 ms linear easing.
fn linear_strip() -> ThreeFixture {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    while f.manager.step_strip_view(1.0 / 60.0) {}
    f.manager.set_animation_settings(animation_settings(|keys| {
        let linear = "easing duration-ms=250 curve=linear";
        keys.view_movement = linear.into();
        keys.window_movement = linear.into();
        keys.window_resize = linear.into();
    }));
    f
}

/// Super+R: the focused column takes its next preset width.
fn cycle_column_width(f: &mut ThreeFixture) {
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, R_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
}

#[test]
fn strip_animation_settings_ease_the_focus_mark_onto_a_moving_column() {
    // The newly focused column resizes while the mark comes to it.
    let mut f = linear_strip();
    let from = f.manager.selection_rect().unwrap();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    cycle_column_width(&mut f);
    let to = f.manager.geometry(f.id_a).unwrap();
    assert_ne!(from.size.w, to.size.w);
    f.manager.step_strip_view(0.0);
    for step in 1..=25 {
        let moving = f.manager.step_strip_view(0.01);
        assert_eq!(moving, step < 25, "at {step}0 ms");
        let mark = f.manager.selection_rect().unwrap();
        let part = f64::from(step) / 25.0;
        for (from, to, shown) in [
            (from.loc.x, to.loc.x, mark.loc.x),
            (from.size.w, to.size.w, mark.size.w),
        ] {
            let due = f64::from(from) + f64::from(to - from) * part;
            assert!(
                (f64::from(shown) - due).abs() <= 2.0,
                "at {step}0 ms: {shown}, not {due}"
            );
        }
    }
    assert_eq!(f.manager.selection_rect(), Some(to));
    assert!(!f.manager.strip_animating());

    // Focus reaches a column already half way through its own move: the
    // mark closes on it steadily and lands 250 ms after the focus change.
    cycle_column_width(&mut f);
    f.manager.step_strip_view(0.0);
    assert!(f.manager.step_strip_view(0.125));
    let before = f.manager.selection_rect().unwrap();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    f.manager.step_strip_view(0.0);
    assert_eq!(f.manager.selection_rect(), Some(before));
    let apart = |f: &ThreeFixture| {
        let window = strip_drawn_geometry(&f.manager, f.id_b).unwrap();
        f64::from(window.loc.x - f.manager.selection_rect().unwrap().loc.x)
    };
    let start = apart(&f);
    assert!(start.abs() > 100.0, "{start}");
    for step in 1..=25 {
        assert_eq!(f.manager.step_strip_view(0.01), step < 25, "at {step}0 ms");
        let due = start * (1.0 - f64::from(step) / 25.0);
        assert!((apart(&f) - due).abs() <= 2.0, "at {step}0 ms");
    }
    assert_eq!(
        f.manager.selection_rect(),
        strip_drawn_geometry(&f.manager, f.id_b)
    );
}

#[test]
fn strip_animation_settings_keep_time_while_the_view_scrolls_by_part_pixels() {
    let mut f = linear_strip();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    while f.manager.step_strip_view(1.0 / 60.0) {}
    let before = f.manager.geometry(f.id_b).unwrap().loc.x;
    cycle_column_width(&mut f);
    let pushed = f.manager.geometry(f.id_b).unwrap().loc.x - before;
    assert!(pushed.abs() > 100, "{pushed}");
    f.manager.step_strip_view(0.0);
    for step in 1..=25 {
        assert!(f.manager.scroll_strip_view(&mut f.comp.state, 0.6));
        f.manager.step_strip_view(0.01);
        let drawn = strip_drawn_geometry(&f.manager, f.id_b).unwrap().loc.x;
        let due =
            f64::from(before) + f64::from(pushed) * f64::from(step) / 25.0 - f.manager.strip_view();
        assert!(
            (f64::from(drawn) - due).abs() <= 2.0,
            "at {step}0 ms: {drawn}, not {due}"
        );
    }
    // Settled, windows are drawn exactly where input finds them.
    assert!(!f.manager.strip_animating());
    assert_eq!(
        strip_drawn_geometry(&f.manager, f.id_b),
        f.manager.geometry(f.id_b)
    );
}

/// Hold a client drag-and-drop at the output's edge `x` until the view is
/// about to scroll.
fn dwell_client_drag(f: &mut ThreeFixture, x: f64) {
    f.manager
        .pointer_motion(&mut f.comp.state, (x, 400.0).into(), 20);
    f.manager.set_client_dnd_edge(&f.comp.state, true);
    let before = f.manager.strip_offset();
    f.manager.step_strip_view_with_pointer_dt(0.0, 0.05); // first frame
    f.manager.step_strip_view_with_pointer_dt(0.0, 0.05);
    f.manager.step_strip_view_with_pointer_dt(0.0, 0.05);
    assert_eq!(f.manager.strip_offset(), before);
}

/// Where window `id` is drawn along the strip, whatever the view shows.
fn drawn_strip_x(f: &ThreeFixture, id: u64) -> f64 {
    f64::from(strip_drawn_geometry(&f.manager, id).unwrap().loc.x) + f.manager.strip_view()
}

#[test]
fn strip_animation_settings_keep_time_while_a_client_drag_scrolls_the_edge() {
    // Pressures that scroll by parts of a pixel, toward either end.
    for (edge, scroll) in [(1257.3, 1.0), (22.7, -1.0)] {
        let mut f = linear_strip();
        assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
        while f.manager.step_strip_view(1.0 / 60.0) {}
        if scroll < 0.0 {
            assert!(f.manager.scroll_strip_view(&mut f.comp.state, 200.0));
            f.manager.step_strip_view(0.0);
        }
        let from = drawn_strip_x(&f, f.id_b);
        dwell_client_drag(&mut f, edge);
        let laid_out = |f: &ThreeFixture| {
            f64::from(f.manager.geometry(f.id_b).unwrap().loc.x) + f.manager.strip_offset()
        };
        let before = laid_out(&f);
        // Alpha widens under the drag, and pushes beta along.
        cycle_column_width(&mut f);
        let to = from + laid_out(&f) - before;
        assert!(to - from > 100.0, "{from} to {to}");
        if scroll < 0.0 {
            // Following focus brought the view back to alpha.
            assert!(f.manager.scroll_strip_view(&mut f.comp.state, 200.0));
        }
        f.manager.step_strip_view(0.0);
        let start = f.manager.strip_offset();
        let mut fractions = 0;
        for step in 1..=30 {
            let old = f.manager.strip_offset();
            f.manager.step_strip_view(0.01);
            let offset = f.manager.strip_offset();
            assert!((offset - old) * scroll > 0.0, "at {step}0 ms: {offset}");
            fractions += i32::from(offset.fract() >= 0.5);
            let due = from + (to - from) * f64::from(step.min(25)) / 25.0;
            let drawn = drawn_strip_x(&f, f.id_b);
            assert!(
                (drawn - due).abs() <= 2.0,
                "edge {edge} at {step}0 ms: {drawn}, not {due}"
            );
        }
        assert!((f.manager.strip_offset() - start).abs() > 20.0);
        assert!((1..30).contains(&fractions), "{fractions}");
        // Only the drag still asks for frames, and every window has landed
        // where input finds it.
        f.manager.set_client_dnd_edge(&f.comp.state, false);
        assert!(!f.manager.strip_animating());
        for id in [f.id_a, f.id_b, f.id_c] {
            assert_eq!(strip_drawn_geometry(&f.manager, id), f.manager.geometry(id));
        }
    }
}

#[test]
fn strip_animation_settings_leave_settled_columns_at_rest_while_a_client_drag_scrolls() {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    while f.manager.step_strip_view(1.0 / 60.0) {}
    dwell_client_drag(&mut f, 1257.3);
    for step in 1..30 {
        f.manager.step_strip_view(0.01);
        for id in [f.id_a, f.id_b, f.id_c] {
            assert_eq!(
                strip_drawn_geometry(&f.manager, id),
                f.manager.geometry(id),
                "window {id} at step {step}"
            );
        }
    }
    // The scrolled geometry is the layout's own: laying out moves nothing.
    let ids = [f.id_a, f.id_b, f.id_c];
    let scrolled = ids.map(|id| f.manager.geometry(id));
    let offset = f.manager.strip_offset();
    assert!(offset.fract() >= 0.5, "{offset}");
    assert!(f.manager.scroll_strip_view(&mut f.comp.state, 1e-6));
    assert_eq!(ids.map(|id| f.manager.geometry(id)), scrolled);
}

/// Scroll mode at rest at the strip's start, 632 px from its end, with
/// alpha focused and the default `drift-speed`: 2 px/ms, so the 160 px step
/// takes 80 ms.
fn drift_fixture() -> ThreeFixture {
    let mut f = three_windows();
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    while f.manager.step_strip_view(1.0 / 60.0) {}
    assert_eq!(f.manager.strip_offset(), 0.0);
    f
}

/// Press Super and `keycode`, and draw the first frame, which only starts
/// the clock however long ago the last one was.
fn hold_drift(f: &mut ThreeFixture, keycode: u32) {
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, keycode);
    f.manager.step_strip_view_with_pointer_dt(0.0, 60.0);
}

/// Draw `frames` frames, 10 ms each.
fn drift_frames(f: &mut ThreeFixture, frames: u32) {
    for _ in 0..frames {
        f.manager.step_strip_view(0.01);
    }
}

fn assert_offset(f: &ThreeFixture, due: f64) {
    let offset = f.manager.strip_offset();
    assert!((offset - due).abs() < 1e-6, "{offset}, not {due}");
}

/// The view settles where it is and then asks for no more frames.
fn assert_drift_over(f: &mut ThreeFixture) {
    let offset = f.manager.strip_offset();
    let mut frames = 0;
    while f.manager.step_strip_view(0.01) {
        frames += 1;
        assert!(frames < 200, "frames keep coming");
    }
    assert_eq!(f.manager.strip_offset(), offset);
    assert_eq!(f.manager.strip_view(), offset);
    assert!(!f.manager.strip_animating());
}

#[test]
fn strip_animation_settings_drift_tap_moves_one_eighth() {
    let mut f = drift_fixture();
    for (keycode, due) in [
        (RIGHT_BRACE_KEYCODE, 160.0),
        (RIGHT_BRACE_KEYCODE, 320.0),
        (LEFT_BRACE_KEYCODE, 160.0),
    ] {
        hold_drift(&mut f, keycode);
        drift_frames(&mut f, 7);
        release(&mut f.manager, &mut f.comp, keycode);
        release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
        assert_drift_over(&mut f);
        assert_offset(&f, due);
        assert_eq!(f.manager.model().focused(), Some(f.id_a));
    }
}

#[test]
fn strip_animation_settings_drift_hold_slides_at_the_set_speed_until_release() {
    let mut f = drift_fixture();
    f.manager.set_animation_settings(animation_settings(|keys| {
        keys.view_movement = "easing duration-ms=100 curve=linear".into();
    }));
    hold_drift(&mut f, RIGHT_BRACE_KEYCODE);
    assert_offset(&f, 160.0);
    for step in 1..=20 {
        // GNOME's slow-down factor stretches animations, not the drift.
        assert!(f.manager.strip_animating());
        assert!(f.manager.step_strip_view_with_pointer_dt(0.005, 0.01));
        let at = f64::from(step) * 10.0;
        let due = 160.0 + (at - 80.0).max(0.0) * 2.0;
        assert_offset(&f, due);
        // The step's own animation runs on under the drift: it neither
        // jumps nor starts over.
        let left = 160.0 * (1.0 - at / 200.0);
        let view = f.manager.strip_view();
        assert!((view - (due - left)).abs() < 1e-6, "{at} ms: {view}");
    }
    assert_offset(&f, 400.0);
    release(&mut f.manager, &mut f.comp, RIGHT_BRACE_KEYCODE);
    assert_drift_over(&mut f);
    assert_offset(&f, 400.0);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));

    // Windows are where laying out puts them.
    let ids = [f.id_a, f.id_b, f.id_c];
    let slid = ids.map(|id| f.manager.geometry(id));
    assert!(f.manager.scroll_strip_view(&mut f.comp.state, 1e-9));
    assert_eq!(ids.map(|id| f.manager.geometry(id)), slid);

    // Super is still down: the other key drifts back. A late frame counts
    // as 50 ms at most.
    press(&mut f.manager, &mut f.comp, LEFT_BRACE_KEYCODE);
    f.manager.step_strip_view(60.0);
    assert_offset(&f, 240.0);
    f.manager.step_strip_view(60.0);
    f.manager.step_strip_view(60.0);
    assert_offset(&f, 200.0);
}

#[test]
fn strip_animation_settings_drift_stops_at_the_strips_ends() {
    let mut f = drift_fixture();
    for (keycode, end) in [(RIGHT_BRACE_KEYCODE, 632.0), (LEFT_BRACE_KEYCODE, 0.0)] {
        hold_drift(&mut f, keycode);
        drift_frames(&mut f, 100);
        assert_eq!(f.manager.strip_offset(), end);
        // Still held, but there is nowhere left to go.
        assert_drift_over(&mut f);
        // Nor does pressing it again there wait for anything.
        release(&mut f.manager, &mut f.comp, keycode);
        press(&mut f.manager, &mut f.comp, keycode);
        assert!(!f.manager.strip_animating());
        assert!(!f.manager.step_strip_view(0.01));
        release(&mut f.manager, &mut f.comp, keycode);
        release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    }
}

#[test]
fn strip_animation_settings_drift_is_one_step_at_speed_zero_or_without_motion() {
    for motion in [true, false] {
        let mut f = drift_fixture();
        if motion {
            f.manager.set_strip_drift_speed(0);
        } else {
            f.manager.set_motion_allowed(false);
        }
        hold_drift(&mut f, RIGHT_BRACE_KEYCODE);
        drift_frames(&mut f, 100);
        assert_drift_over(&mut f);
        assert_offset(&f, 160.0);
    }
    // Turned off under a held key, motion ends the drift for good.
    let mut f = drift_fixture();
    hold_drift(&mut f, RIGHT_BRACE_KEYCODE);
    drift_frames(&mut f, 10);
    assert_offset(&f, 200.0);
    f.manager.set_motion_allowed(false);
    assert!(!f.manager.strip_animating());
    f.manager.set_motion_allowed(true);
    drift_frames(&mut f, 10);
    assert_offset(&f, 200.0);
}

#[test]
fn strip_animation_settings_drift_speed_applies_live() {
    let mut f = drift_fixture();
    // At 4 px/ms the step takes 40 ms.
    f.manager.set_strip_drift_speed(4);
    hold_drift(&mut f, RIGHT_BRACE_KEYCODE);
    drift_frames(&mut f, 5);
    assert_offset(&f, 200.0);
    // Under way, a new speed takes over from the next frame.
    f.manager.set_strip_drift_speed(1);
    drift_frames(&mut f, 12);
    let slower = f.manager.strip_offset();
    f.manager.set_strip_drift_speed(8);
    drift_frames(&mut f, 1);
    assert_offset(&f, slower + 80.0);
    f.manager.set_strip_drift_speed(0);
    drift_frames(&mut f, 1);
    assert_drift_over(&mut f);
    assert_offset(&f, slower + 80.0);
}

#[test]
fn strip_animation_settings_drift_ends_with_whatever_takes_over() {
    type Stop = (&'static str, fn(&mut ThreeFixture));
    let stops: [Stop; 12] = [
        ("Super released first", |f| {
            release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
        }),
        ("released on the lock screen", |f| {
            f.manager.note_modifiers(&ManagerInput::Key {
                keycode: RIGHT_BRACE_KEYCODE,
                pressed: false,
                time: 5001,
            });
        }),
        ("a consumed release", |f| {
            f.manager.discard_key_input(
                &mut f.comp.state,
                &ManagerInput::Key {
                    keycode: RIGHT_BRACE_KEYCODE,
                    pressed: false,
                    time: 5001,
                },
            );
        }),
        ("another scroll chord", |f| {
            press(&mut f.manager, &mut f.comp, R_KEYCODE);
            release(&mut f.manager, &mut f.comp, R_KEYCODE);
        }),
        ("a workspace switch and back", |f| {
            assert!(f.manager.switch_relative(&mut f.comp.state, 1));
            assert!(f.manager.switch_relative(&mut f.comp.state, -1));
        }),
        ("the overview", |f| {
            f.manager.set_overview_open(true);
            f.manager.set_overview_open(false);
        }),
        ("the lock", |f| {
            f.manager.hold_lock_focus(&mut f.comp.state, None);
            f.manager.unlock_input(&mut f.comp.state);
        }),
        ("leaving scroll mode", |f| {
            assert!(f.manager.set_scroll(&mut f.comp.state, false));
            assert!(f.manager.set_scroll(&mut f.comp.state, true));
        }),
        ("a pointer press", |f| {
            f.manager.on_input(
                &mut f.comp.state,
                ManagerInput::Button {
                    button: 0x110,
                    pressed: true,
                    time: 5002,
                },
            );
        }),
        ("a touch", |f| {
            f.manager.on_input(
                &mut f.comp.state,
                ManagerInput::TouchDown {
                    slot: 0,
                    pos: (640.0, 400.0).into(),
                    time: 5002,
                },
            );
        }),
        ("a strip swipe", |f| {
            assert!(f
                .manager
                .strip_swipe_begin(&mut f.comp.state, 5002, SwipeTuning::default()));
        }),
        ("a focus change", |f| {
            assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
        }),
    ];
    for (name, stop) in stops {
        let mut f = drift_fixture();
        hold_drift(&mut f, RIGHT_BRACE_KEYCODE);
        drift_frames(&mut f, 9);
        assert_offset(&f, 180.0);
        stop(&mut f);
        let offset = f.manager.strip_offset();
        let mut frames = 0;
        while f.manager.step_strip_view(0.01) {
            frames += 1;
            assert!(frames < 200, "{name}: frames keep coming");
        }
        assert_eq!(f.manager.strip_offset(), offset, "{name}");
        assert!(!f.manager.strip_animating(), "{name}");
    }
}

/// Three columns in scroll mode, the middle one focused and still, with
/// width presets a cycle can tell apart (#2002).
fn strip_key_fixture() -> ThreeFixture {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_b)));
    f
}

/// The focused column's width.
fn focused_width(f: &ThreeFixture) -> i32 {
    let id = f.manager.model().focused().unwrap();
    f.manager.geometry(id).unwrap().size.w
}

fn use_layout(f: &mut ThreeFixture, layout: &str, variant: &str) {
    use_keymap(f, layout, variant, "");
}

fn use_keymap(f: &mut ThreeFixture, layout: &str, variant: &str, options: &str) {
    let settings = tuna_shell_control::InputSettings {
        xkb_layout: layout.into(),
        xkb_variant: variant.into(),
        xkb_options: options.into(),
        ..Default::default()
    };
    f.manager
        .apply_keyboard_settings(&mut f.comp.state, &settings);
}

#[test]
fn strip_chords_follow_the_letter_shown_on_dvorak() {
    let mut f = strip_key_fixture();
    use_layout(&mut f, "us", "dvorak");
    // Dvorak types P with the US R key, and R with the US O key.
    let width = focused_width(&f);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, R_KEYCODE]);
    assert_eq!(focused_width(&f), width, "the key labelled P");
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, O_KEYCODE]);
    assert_ne!(focused_width(&f), width, "the key labelled R");
}

/// Set `org.tuna.shell.strip.keybindings` keys, the others at their defaults.
fn bind_strip_keys(f: &mut ThreeFixture, keys: &[(&str, &[&str])]) {
    let read: Vec<(String, Vec<String>)> = keys
        .iter()
        .map(|(key, accels)| {
            let accels = accels.iter().map(|accel| (*accel).to_owned()).collect();
            ((*key).to_owned(), accels)
        })
        .collect();
    assert!(f.manager.set_strip_keybindings(&read));
}

#[test]
fn strip_chords_rebind_and_clear() {
    let mut f = strip_key_fixture();
    let width = focused_width(&f);
    // On Dvorak, <Super>p is the key where the US layout has R.
    use_layout(&mut f, "us", "dvorak");
    bind_strip_keys(&mut f, &[("cycle-column-width", &["<Super>p"])]);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, O_KEYCODE]);
    assert_eq!(focused_width(&f), width, "Super+R no longer cycles");
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, R_KEYCODE]);
    let wider = focused_width(&f);
    assert_ne!(wider, width, "Super+P cycles");

    // Cleared, the action has no key, arrows included.
    use_layout(&mut f, "us", "");
    bind_strip_keys(
        &mut f,
        &[("cycle-column-width", &[]), ("focus-column-left", &[])],
    );
    let selected = f.manager.strip_selected();
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, R_KEYCODE]);
    assert_eq!(focused_width(&f), wider);
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, COMMA_KEYCODE);
    release(&mut f.manager, &mut f.comp, COMMA_KEYCODE);
    assert_eq!(f.manager.strip_selected(), selected);
    press(&mut f.manager, &mut f.comp, ARROW_LEFT_KEYCODE);
    release(&mut f.manager, &mut f.comp, ARROW_LEFT_KEYCODE);
    assert_eq!(f.manager.strip_selected(), selected);
    // Another action keeps its default.
    press(&mut f.manager, &mut f.comp, ARROW_RIGHT_KEYCODE);
    release(&mut f.manager, &mut f.comp, ARROW_RIGHT_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    let focused = f.manager.model().focused();
    let moved = focused != selected;

    // Back at the defaults, both work again.
    assert!(f.manager.set_strip_keybindings(&[]));
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, ARROW_LEFT_KEYCODE]);
    assert_ne!(f.manager.model().focused(), focused);
    assert!(moved, "Super+Right still focused the next column");
}

#[test]
fn a_strip_chord_without_super_focuses_at_once() {
    let mut f = strip_key_fixture();
    bind_strip_keys(&mut f, &[("focus-column-left", &["<Alt>j", "<Super>h"])]);
    const J_KEYCODE: u32 = 36;
    const H_KEYCODE: u32 = 35;
    let before = f.manager.model().focused();
    press(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    press(&mut f.manager, &mut f.comp, J_KEYCODE);
    let left = f.manager.model().focused();
    assert_ne!(left, before, "nothing else would commit the selection");
    release(&mut f.manager, &mut f.comp, J_KEYCODE);
    release(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);

    // A bound Super+H wins over the built-in minimize.
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, ARROW_RIGHT_KEYCODE]);
    assert_eq!(f.manager.model().focused(), before);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, H_KEYCODE]);
    assert_eq!(f.manager.model().focused(), left);
    assert!(!f.manager.is_minimized(before.unwrap()));
}

#[test]
fn strip_chords_work_on_a_layout_without_latin_letters() {
    let mut f = strip_key_fixture();
    use_layout(&mut f, "ru", "");
    let width = focused_width(&f);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, R_KEYCODE]);
    assert_ne!(focused_width(&f), width);
}

#[test]
fn strip_chords_follow_a_keymap_that_swaps_alt_and_super() {
    let mut f = strip_key_fixture();
    use_keymap(&mut f, "us", "", "altwin:swap_alt_win");
    let width = focused_width(&f);
    chord3(&mut f, &[ALT_LEFT_KEYCODE, R_KEYCODE]);
    assert_ne!(focused_width(&f), width, "Alt's key is Super");
}

#[test]
fn strip_chords_match_the_keysym_under_the_held_modifiers() {
    const SLASH_KEYCODE: u32 = 53;
    const RIGHT_ALT_KEYCODE: u32 = 100;
    const DIGIT_8_KEYCODE: u32 = 9;
    let mut f = strip_key_fixture();
    bind_strip_keys(
        &mut f,
        &[
            ("cycle-column-width", &["<Super>question"]),
            ("toggle-full-width", &["<Super>bracketleft"]),
            ("drift-left", &[]),
        ],
    );
    let width = focused_width(&f);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, SLASH_KEYCODE]);
    assert_eq!(focused_width(&f), width, "Super+/ is not Super+?");
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, SLASH_KEYCODE],
    );
    let wider = focused_width(&f);
    assert_ne!(wider, width, "Shift+/ types ?");

    // A German layout types [ with AltGr+8, here the second of two layouts.
    use_layout(&mut f, "us,de", "");
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, RIGHT_ALT_KEYCODE, DIGIT_8_KEYCODE],
    );
    assert_eq!(focused_width(&f), wider, "the US layout is active");
    f.manager.switch_input_source(&mut f.comp.state, false);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, DIGIT_8_KEYCODE]);
    assert_eq!(focused_width(&f), wider, "8 alone is not [");
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, RIGHT_ALT_KEYCODE, DIGIT_8_KEYCODE],
    );
    assert_ne!(focused_width(&f), wider, "AltGr+8 types [");
}

/// Tap `keycode` with Super held and let go of Super.
fn super_tap(f: &mut ThreeFixture, keycode: u32) {
    chord3(f, &[SUPER_LEFT_KEYCODE, keycode]);
}

/// [`strip_key_fixture`] with alpha and beta sharing the first column,
/// alpha focused, and gamma alone in the second.
fn shared_strip_key_fixture() -> ThreeFixture {
    let mut f = strip_key_fixture();
    assert!(f.manager.focus(&mut f.comp.state, Some(f.id_a)));
    super_tap(&mut f, I_KEYCODE);
    let [a, b, c] = rects3(&f);
    assert_eq!(a.loc.x, b.loc.x);
    assert!(a.loc.y < b.loc.y && a.loc.x < c.loc.x);
    f
}

const STRIP_J_KEYCODE: u32 = 36;
const STRIP_K_KEYCODE: u32 = 37;

/// niri's and PaperWM's further actions (#2002) are keys without a chord.
#[test]
fn further_strip_actions_have_no_chord_by_default() {
    let mut f = strip_key_fixture();
    for key in [
        "focus-window-or-workspace-up",
        "focus-window-or-workspace-down",
        "swap-window-left",
        "swap-window-right",
        "focus-column-left-or-last",
        "focus-column-right-or-first",
        "focus-window-up-or-bottom",
        "focus-window-down-or-top",
        "focus-column-second",
        "focus-column-third",
        "focus-column-fourth",
        "focus-column-fifth",
        "focus-column-sixth",
        "focus-column-seventh",
        "focus-column-eighth",
        "focus-column-ninth",
        "focus-column-tenth",
        "focus-column-eleventh",
        "focus-workspace-previous",
        "move-column-to-workspace-previous",
        "move-column-to-workspace-1",
        "move-column-to-workspace-2",
        "move-column-to-workspace-3",
        "move-column-to-workspace-4",
        "move-column-to-workspace-5",
        "move-column-to-workspace-6",
        "move-column-to-workspace-7",
        "move-column-to-workspace-8",
        "move-column-to-workspace-9",
        "move-column-to-new-workspace-below",
        "move-column-to-new-workspace-above",
    ] {
        bind_strip_keys(&mut f, &[(key, &["<Super>j"])]);
        assert!(
            f.manager.changed_strip_keybindings().contains_key(key),
            "{key} is no key"
        );
        bind_strip_keys(&mut f, &[(key, &[])]);
        assert!(
            f.manager.changed_strip_keybindings().is_empty(),
            "{key} has a default"
        );
    }
}

#[test]
fn strip_column_loops_wrap_at_both_ends() {
    let mut f = strip_key_fixture();
    bind_strip_keys(
        &mut f,
        &[
            ("focus-column-left-or-last", &["<Super>j"]),
            ("focus-column-right-or-first", &["<Super>k", "<Alt>k"]),
        ],
    );
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);
    for (key, want) in [
        (STRIP_K_KEYCODE, c),
        (STRIP_K_KEYCODE, a),
        (STRIP_K_KEYCODE, b),
        (STRIP_J_KEYCODE, a),
        (STRIP_J_KEYCODE, c),
        (STRIP_J_KEYCODE, b),
    ] {
        super_tap(&mut f, key);
        assert_eq!(f.manager.model().focused(), Some(want));
    }

    // With Super alone it only selects until the release, which Escape
    // cancels.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    tap3(&mut f, STRIP_K_KEYCODE);
    tap3(&mut f, STRIP_K_KEYCODE);
    assert_eq!(f.manager.strip_selected(), Some(a));
    assert_eq!(f.manager.model().focused(), Some(b));
    tap3(&mut f, ESCAPE_KEYCODE);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(b));

    // Without Super it focuses at once.
    press(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
    tap3(&mut f, STRIP_K_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(c));
    release(&mut f.manager, &mut f.comp, ALT_LEFT_KEYCODE);
}

#[test]
fn strip_window_loops_wrap_inside_the_column() {
    let mut f = shared_strip_key_fixture();
    // Also on an arrow, which a lone window leaves to GNOME only for the
    // plain focus and move actions.
    bind_strip_keys(
        &mut f,
        &[
            ("focus-window-up-or-bottom", &["<Super>Up"]),
            ("focus-window-down-or-top", &["<Super>j"]),
        ],
    );
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);
    for (key, want) in [
        (STRIP_J_KEYCODE, b),
        (STRIP_J_KEYCODE, a),
        (ARROW_UP_KEYCODE, b),
        (ARROW_UP_KEYCODE, a),
    ] {
        super_tap(&mut f, key);
        assert_eq!(f.manager.model().focused(), Some(want));
    }

    // Alone in its column: nothing, and the client does not see the key.
    assert!(f.manager.focus(&mut f.comp.state, Some(c)));
    clear_three(&mut f);
    let before = rects3(&f);
    super_tap(&mut f, STRIP_J_KEYCODE);
    super_tap(&mut f, ARROW_UP_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(c));
    assert_eq!(rects3(&f), before);
    sync_three(&mut f);
    assert!(!f.client_c.keys.contains(&(STRIP_J_KEYCODE, true)));
    assert!(!f.client_c.keys.contains(&(ARROW_UP_KEYCODE, true)));
}

#[test]
fn strip_nth_column_focuses_that_column_and_ignores_a_missing_one() {
    let mut f = strip_key_fixture();
    bind_strip_keys(
        &mut f,
        &[
            ("focus-column-second", &["<Super>j"]),
            ("focus-column-third", &["<Super>k"]),
            ("focus-column-fourth", &["<Super>y"]),
        ],
    );
    const Y_KEYCODE: u32 = 21;
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);
    super_tap(&mut f, STRIP_K_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(c));
    super_tap(&mut f, STRIP_J_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(b));
    clear_three(&mut f);
    super_tap(&mut f, Y_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(b));
    sync_three(&mut f);
    assert!(!f.client_b.keys.contains(&(Y_KEYCODE, true)), "consumed");

    // Gamma joins beta's column: its window focused last is chosen.
    super_tap(&mut f, I_KEYCODE);
    super_tap(&mut f, ARROW_DOWN_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(c));
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    super_tap(&mut f, STRIP_J_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(c));
    super_tap(&mut f, STRIP_K_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(c), "no third column now");
}

#[test]
fn strip_focus_window_or_workspace_leaves_the_column_at_its_end() {
    let mut f = shared_strip_key_fixture();
    // On the arrows, where a lone window must not maximize instead.
    bind_strip_keys(
        &mut f,
        &[
            ("focus-window-or-workspace-up", &["<Super>Up"]),
            ("focus-window-or-workspace-down", &["<Super>Down"]),
        ],
    );
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);
    let home = f.manager.model().active_workspace();
    // In one hold: the selection is committed before the switch.
    press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    tap3(&mut f, ARROW_DOWN_KEYCODE);
    assert_eq!(f.manager.strip_selected(), Some(b));
    assert_eq!(f.manager.model().focused(), Some(a));
    assert_eq!(f.manager.model().active_workspace(), home);
    tap3(&mut f, ARROW_DOWN_KEYCODE);
    assert_eq!(f.manager.model().active_workspace(), home + 1);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);

    // The empty workspace has no strip window: up goes straight back.
    super_tap(&mut f, ARROW_UP_KEYCODE);
    assert_eq!(f.manager.model().active_workspace(), home);
    // Any switch focuses the last column; inside the first, up is alpha.
    assert!(f.manager.focus(&mut f.comp.state, Some(b)));
    super_tap(&mut f, ARROW_UP_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(a));
    assert_eq!(f.manager.model().active_workspace(), home);

    // A window alone in its column goes straight to the workspace.
    assert!(f.manager.focus(&mut f.comp.state, Some(c)));
    let before = f.manager.geometry(c);
    super_tap(&mut f, ARROW_DOWN_KEYCODE);
    assert_eq!(f.manager.model().active_workspace(), home + 1);
    assert_eq!(f.manager.geometry(c), before);
}

/// [`two_strips`] with `focus-workspace-previous` on Super+J.
fn previous_workspace_fixture() -> ThreeFixture {
    let mut f = two_strips();
    bind_strip_keys(&mut f, &[("focus-workspace-previous", &["<Super>j"])]);
    f
}

/// niri's `focus-workspace-previous` (#2003): twice returns to the start.
#[test]
fn previous_workspace_toggles_between_two_workspaces() {
    let mut f = previous_workspace_fixture();
    clear_three(&mut f);
    f.manager.take_workspace_popups();
    // Nothing was left yet: only the popup shows.
    let revision = f.manager.model().revision();
    super_tap(&mut f, STRIP_J_KEYCODE);
    assert_eq!(f.manager.model().revision(), revision);
    assert_eq!(f.manager.take_workspace_popups(), [(0, 3)]);

    super_tap(&mut f, PAGE_DOWN_KEYCODE);
    f.manager.take_workspace_popups();
    for active in [0, 1, 0] {
        super_tap(&mut f, STRIP_J_KEYCODE);
        tick_compaction(&mut f.manager);
        assert_eq!(workspaces3(&f), ([0, 0, 1], active));
        assert_eq!(f.manager.take_workspace_popups(), [(active, 3)]);
        let focused = f.manager.model().focused().unwrap();
        assert_eq!(focused == f.id_c, active == 1);
    }
    sync_three(&mut f);
    for client in [&f.client_a, &f.client_b, &f.client_c] {
        assert!(!client.keys.contains(&(STRIP_J_KEYCODE, true)), "consumed");
    }
}

/// A switch the shell made in the model counts too.
#[test]
fn previous_workspace_follows_a_shell_switch() {
    let mut f = previous_workspace_fixture();
    assert!(f.manager.model_mut().set_active_workspace(1));
    f.manager.keep_departed_workspace_alive(0);
    tick_compaction(&mut f.manager);
    super_tap(&mut f, STRIP_J_KEYCODE);
    assert_eq!(f.manager.model().active_workspace(), 0);
}

/// The previous workspace is a workspace, not an index: it stays the one
/// with C through a swap, a compaction and an insertion.
#[test]
fn previous_workspace_survives_renumbering() {
    // Leave C's workspace, `on`, for the first one.
    let left = |on: u32| {
        let mut f = previous_workspace_fixture();
        let c = f.id_c;
        assert!(f.manager.move_to_workspace(&mut f.comp.state, c, on));
        assert!(f.manager.switch_workspace(&mut f.comp.state, on));
        assert!(f.manager.switch_workspace(&mut f.comp.state, 0));
        f
    };

    let mut f = left(1);
    chord3(&mut f, &WORKSPACE_DOWN_CHORD);
    assert_eq!(workspaces3(&f), ([1, 1, 0], 1));
    super_tap(&mut f, STRIP_J_KEYCODE);
    assert_eq!(workspaces3(&f), ([1, 1, 0], 0), "after a swap");

    // The empty workspace between them goes away.
    let mut f = left(2);
    tick_compaction(&mut f.manager);
    assert_eq!(workspaces3(&f), ([0, 0, 1], 0));
    super_tap(&mut f, STRIP_J_KEYCODE);
    assert_eq!(workspaces3(&f), ([0, 0, 1], 1), "after a compaction");

    let mut f = left(1);
    let b = f.id_b;
    assert!(f.manager.insert_workspace_and_move(&mut f.comp.state, b, 0));
    assert_eq!(workspaces3(&f), ([1, 0, 2], 1));
    super_tap(&mut f, STRIP_J_KEYCODE);
    assert_eq!(workspaces3(&f), ([1, 0, 2], 2), "after an insertion");
}

/// A previous workspace that was compacted away is none: the one that took
/// its index is not it.
#[test]
fn previous_workspace_is_forgotten_with_its_workspace() {
    let mut f = previous_workspace_fixture();
    let c = f.id_c;
    assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
    assert!(f.manager.switch_workspace(&mut f.comp.state, 0));
    assert!(f.manager.move_to_workspace(&mut f.comp.state, c, 2));
    // The workspace just left is kept for a second.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    tick_compaction(&mut f.manager);
    assert_eq!(workspaces3(&f), ([0, 0, 1], 0));
    let revision = f.manager.model().revision();
    super_tap(&mut f, STRIP_J_KEYCODE);
    assert_eq!(f.manager.model().revision(), revision);
}

/// niri's `move-column-to-workspace` with a number or the previous
/// workspace (#2003): the shared column goes whole and focus follows.
#[test]
fn strip_column_moves_whole_to_the_previous_and_a_numbered_workspace() {
    const Y_KEYCODE: u32 = 21;
    let mut f = shared_strip_key_fixture();
    f.manager.model_mut().set_fixed_workspace_count(Some(4));
    bind_strip_keys(
        &mut f,
        &[
            ("move-column-to-workspace-previous", &["<Super>j"]),
            ("move-column-to-workspace-1", &["<Super>k"]),
            ("move-column-to-workspace-3", &["<Super>y"]),
            ("move-column-to-workspace-9", &["<Super>u"]),
        ],
    );
    const U_KEYCODE: u32 = 22;
    let a = f.id_a;
    super_tap(&mut f, R_KEYCODE);
    let shape = rects3(&f);
    let unchanged = |f: &mut ThreeFixture, key: u32, why: &str| {
        let revision = f.manager.model().revision();
        super_tap(f, key);
        assert_eq!(f.manager.model().revision(), revision, "{why}");
        assert_eq!(rects3(f), shape, "{why}");
    };
    clear_three(&mut f);
    unchanged(&mut f, STRIP_J_KEYCODE, "no previous workspace");
    unchanged(&mut f, STRIP_K_KEYCODE, "its own number");

    assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
    assert!(f.manager.switch_workspace(&mut f.comp.state, 0));
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    for (key, on) in [
        (STRIP_J_KEYCODE, 1),
        // The workspace it came from is now the previous one.
        (STRIP_J_KEYCODE, 0),
        (Y_KEYCODE, 2),
        (STRIP_K_KEYCODE, 0),
        // Past the end is the last one, as in niri.
        (U_KEYCODE, 3),
        (U_KEYCODE, 3),
    ] {
        super_tap(&mut f, key);
        assert_eq!(workspaces3(&f), ([on, on, 0], on));
        assert_eq!(f.manager.model().focused(), Some(a));
        let sizes =
            |rects: &[smithay::utils::Rectangle<i32, Logical>; 3]| [rects[0].size, rects[1].size];
        let now = rects3(&f);
        assert_eq!(sizes(&now), sizes(&shape), "the column keeps its shape");
        assert_eq!(now[0].loc.x, now[1].loc.x);
        assert!(now[0].loc.y < now[1].loc.y);
    }
    sync_three(&mut f);
    for key in [STRIP_J_KEYCODE, STRIP_K_KEYCODE, Y_KEYCODE, U_KEYCODE] {
        assert!(!f.client_a.keys.contains(&(key, true)), "consumed");
    }
}

/// `move-column-to-new-workspace-below` on Super+K and `-above` on Super+Y,
/// with `focus-workspace-previous` on Super+J.
fn bind_new_workspace_keys(f: &mut ThreeFixture) {
    bind_strip_keys(
        f,
        &[
            ("move-column-to-new-workspace-below", &["<Super>k"]),
            ("move-column-to-new-workspace-above", &["<Super>y"]),
            ("focus-workspace-previous", &["<Super>j"]),
        ],
    );
}

const NEW_BELOW_KEYCODE: u32 = STRIP_K_KEYCODE;
const NEW_ABOVE_KEYCODE: u32 = 21;

/// The last action of #2003: a shared column goes whole, sizes and dialog
/// included, to a workspace inserted next to the active one. Focus follows,
/// and the workspace it left is the previous one.
#[test]
fn strip_column_moves_whole_to_a_new_workspace_below_and_above() {
    for (key, column_on, c_on) in [(NEW_BELOW_KEYCODE, 1, 0), (NEW_ABOVE_KEYCODE, 0, 1)] {
        let mut f = shared_strip_key_fixture();
        bind_new_workspace_keys(&mut f);
        let a = f.id_a;
        super_tap(&mut f, R_KEYCODE);
        chord3(&mut f, &SHORTER_CHORD);
        let (dialog, _surface, _xdg, _top) = map_strip_dialog(&mut f, "column dialog");
        assert!(f.manager.focus(&mut f.comp.state, Some(a)));
        let shape = rects3(&f);
        assert_ne!(shape[0].size.h, shape[1].size.h, "A has its own height");
        assert_ne!(shape[0].size.w, shape[2].size.w, "and its column a width");
        clear_three(&mut f);

        super_tap(&mut f, key);
        for _ in 0..2 {
            assert_eq!(workspaces3(&f), ([column_on, column_on, c_on], column_on));
            let dialog_on = f.manager.model().window(dialog).unwrap().workspace;
            assert_eq!(dialog_on, column_on);
            assert_eq!(f.manager.model().focused(), Some(a));
            assert_eq!(rects3(&f)[..2], shape[..2], "the column keeps its shape");
            assert_centered_on(&f.manager, dialog, a);
            // Nor does the next tick undo it.
            tick_compaction(&mut f.manager);
            f.manager.reconcile(&mut f.comp.state);
        }
        assert_eq!(f.manager.model().workspaces(), &[0, 1, 2]);

        super_tap(&mut f, STRIP_J_KEYCODE);
        assert_eq!(f.manager.model().active_workspace(), c_on);
        assert_eq!(f.manager.model().focused(), Some(f.id_c));
        super_tap(&mut f, STRIP_J_KEYCODE);
        assert_eq!(workspaces3(&f), ([column_on, column_on, c_on], column_on));

        sync_three(&mut f);
        for client in [&f.client_a, &f.client_b, &f.client_c] {
            assert!(!client.keys.contains(&(key, true)), "consumed");
        }
    }
}

/// The view slides to the new workspace in both directions, though the one
/// above takes the index the view was on.
#[test]
fn the_view_slides_to_a_new_workspace_below_and_above() {
    for key in [NEW_BELOW_KEYCODE, NEW_ABOVE_KEYCODE] {
        let mut f = two_strips();
        bind_new_workspace_keys(&mut f);
        let slide = |f: &mut ThreeFixture, at: u64| {
            f.manager.observe_workspace_slide(
                1280,
                tuna_shell_control::motion::MotionPolicy::default(),
                false,
                std::time::Duration::from_millis(at),
            );
            f.manager.workspace_slide().running()
        };
        assert!(!slide(&mut f, 0));
        super_tap(&mut f, key);
        assert!(slide(&mut f, 16));
    }
}

/// A workspace inserted between two shifts the later one, with its shown
/// desktop and an empty workspace's grace.
#[test]
fn a_new_workspace_for_a_column_shifts_the_later_ones() {
    for (key, on) in [
        (NEW_BELOW_KEYCODE, ([1, 0, 2], 1)),
        (NEW_ABOVE_KEYCODE, ([0, 1, 2], 0)),
    ] {
        let mut f = two_strips();
        bind_new_workspace_keys(&mut f);
        let a = f.id_a;
        assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
        assert!(f.manager.toggle_show_desktop(&mut f.comp.state));
        assert!(f.manager.switch_workspace(&mut f.comp.state, 0));
        assert!(f.manager.focus(&mut f.comp.state, Some(a)));
        super_tap(&mut f, key);
        assert_eq!(workspaces3(&f), on);
        assert_eq!(
            [0, 1, 2].map(|workspace| f.manager.showing_desktop(workspace)),
            [false, false, true]
        );
        tick_compaction(&mut f.manager);
        assert_eq!(workspaces3(&f), on);
    }

    // The empty workspace just left stays between A's and C's.
    let mut f = two_strips();
    bind_new_workspace_keys(&mut f);
    let (a, c) = (f.id_a, f.id_c);
    assert!(f.manager.move_to_workspace(&mut f.comp.state, c, 2));
    assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
    assert!(f.manager.switch_workspace(&mut f.comp.state, 0));
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    super_tap(&mut f, NEW_BELOW_KEYCODE);
    assert_eq!(workspaces3(&f), ([1, 0, 3], 1));
    tick_compaction(&mut f.manager);
    assert_eq!(workspaces3(&f), ([1, 0, 3], 1));
}

/// Each workspace's strip offset follows it through the insertion.
#[test]
fn a_new_workspace_for_a_column_keeps_the_other_views() {
    for (key, column_on, origin) in [(NEW_BELOW_KEYCODE, 2, 1), (NEW_ABOVE_KEYCODE, 1, 2)] {
        let mut f = three_windows();
        let mut later = Vec::new();
        for title in ["delta", "epsilon", "zeta"] {
            let (conn, mut queue, mut client) = connect(&mut f.comp);
            map_toplevel(&mut f.comp, &conn, &mut queue, &mut client, title);
            f.manager.reconcile(&mut f.comp.state);
            sync_client(&mut f.comp, &conn, &mut queue, &mut client);
            let id = f
                .manager
                .model()
                .windows()
                .find(|window| window.title == title)
                .unwrap()
                .id;
            later.push((id, conn, queue, client));
        }
        f.manager.set_motion_allowed(false);
        f.manager.set_strip_preferences(
            &mut f.comp.state,
            24,
            vec![1.0],
            CenterFocusedColumn::Never,
        );
        assert!(f.manager.set_scroll(&mut f.comp.state, true));
        // Delta on 0, A, B and C on 1, epsilon and zeta on 2.
        for (id, on) in [
            (f.id_a, 1),
            (f.id_b, 1),
            (f.id_c, 1),
            (later[1].0, 2),
            (later[2].0, 2),
        ] {
            assert!(f.manager.move_to_workspace(&mut f.comp.state, id, on));
        }
        tick_compaction(&mut f.manager);
        assert!(f.manager.switch_workspace(&mut f.comp.state, 2));
        super_tap(&mut f, R_KEYCODE);
        let to = 200.0 - f.manager.strip_offset();
        assert!(f.manager.scroll_strip_view(&mut f.comp.state, to));
        assert!(f.manager.switch_workspace(&mut f.comp.state, 1));
        // B is wide, so that the strip still overflows without A.
        let (a, b) = (f.id_a, f.id_b);
        assert!(f.manager.focus(&mut f.comp.state, Some(b)));
        super_tap(&mut f, R_KEYCODE);
        assert!(f.manager.focus(&mut f.comp.state, Some(a)));
        let to = 40.0 - f.manager.strip_offset();
        assert!(f.manager.scroll_strip_view(&mut f.comp.state, to));

        bind_new_workspace_keys(&mut f);
        super_tap(&mut f, key);
        assert_eq!(workspaces3(&f), ([column_on, origin, origin], column_on));
        assert_eq!(f.manager.strip_offset(), 0.0, "alone on its workspace");
        for (workspace, offset) in [(3, 200.0), (origin, 40.0)] {
            assert!(f.manager.switch_workspace(&mut f.comp.state, workspace));
            assert_eq!(f.manager.strip_offset(), offset, "workspace {workspace}");
        }
    }
}

/// Nothing changes, and the key is still consumed, when the column has its
/// workspace to itself, nothing in the strip has focus, or the workspace
/// count is fixed.
#[test]
fn a_new_workspace_needs_a_column_with_company_and_a_dynamic_count() {
    let unchanged = |f: &mut ThreeFixture, why: &str| {
        clear_three(f);
        let (revision, before) = (f.manager.model().revision(), rects3(f));
        for key in [NEW_BELOW_KEYCODE, NEW_ABOVE_KEYCODE] {
            super_tap(f, key);
            assert_eq!(f.manager.model().revision(), revision, "{why}");
            assert_eq!(rects3(f), before, "{why}");
        }
        sync_three(f);
        for client in [&f.client_a, &f.client_b, &f.client_c] {
            for key in [NEW_BELOW_KEYCODE, NEW_ABOVE_KEYCODE] {
                assert!(!client.keys.contains(&(key, true)), "{why}: consumed");
            }
        }
    };

    // A and B share the only column, A with a dialog.
    let mut f = shared_strip_key_fixture();
    bind_new_workspace_keys(&mut f);
    let (a, c) = (f.id_a, f.id_c);
    let (_dialog, _surface, _xdg, _top) = map_strip_dialog(&mut f, "column dialog");
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    assert!(f.manager.move_to_workspace(&mut f.comp.state, c, 1));
    unchanged(&mut f, "a lone column");
    // A window on all workspaces is no company.
    assert!(f.manager.move_to_workspace(&mut f.comp.state, c, 0));
    assert!(f.manager.window_action(
        &mut f.comp.state,
        c,
        tuna_shell_control::WindowAction::ToggleSticky
    ));
    assert!(f.manager.focus(&mut f.comp.state, Some(a)));
    unchanged(&mut f, "a lone column and a sticky window");

    let mut f = shared_strip_key_fixture();
    bind_new_workspace_keys(&mut f);
    f.manager.model_mut().set_fixed_workspace_count(Some(4));
    unchanged(&mut f, "a fixed count");

    let mut f = three_columns_on_b();
    bind_new_workspace_keys(&mut f);
    chord3(&mut f, &FLOAT_CHORD);
    unchanged(&mut f, "a floating window");
    assert!(f.manager.focus(&mut f.comp.state, None));
    unchanged(&mut f, "no focus");
}

#[test]
fn strip_swap_window_trades_places_with_the_neighbouring_column() {
    let mut f = strip_key_fixture();
    bind_strip_keys(
        &mut f,
        &[
            ("swap-window-left", &["<Super>j"]),
            ("swap-window-right", &["<Super>k"]),
        ],
    );
    let (a, b, c) = (f.id_a, f.id_b, f.id_c);
    // Two lone windows: the columns trade places, widths with them.
    super_tap(&mut f, R_KEYCODE);
    let widths = |f: &ThreeFixture| rects3(f).map(|rect| rect.size.w);
    let before = widths(&f);
    assert_ne!(before[1], before[2]);
    super_tap(&mut f, STRIP_K_KEYCODE);
    assert_eq!(strip_order(&f), [a, c, b]);
    assert_eq!(widths(&f), before);
    assert_eq!(f.manager.model().focused(), Some(b));
    // At the strip's end: nothing.
    let still = rects3(&f);
    super_tap(&mut f, STRIP_K_KEYCODE);
    assert_eq!(rects3(&f), still);
    super_tap(&mut f, STRIP_J_KEYCODE);
    assert_eq!(strip_order(&f), [a, b, c]);
}

#[test]
fn strip_swap_window_trades_slots_with_a_shared_column() {
    let mut f = shared_strip_key_fixture();
    bind_strip_keys(
        &mut f,
        &[
            ("swap-window-left", &["<Super>j"]),
            ("swap-window-right", &["<Super>k"]),
        ],
    );
    let (b, c) = (f.id_b, f.id_c);
    // The shared column gets a width of its own, and beta a height.
    super_tap(&mut f, R_KEYCODE);
    super_tap(&mut f, ARROW_DOWN_KEYCODE);
    let even = rects3(&f);
    assert_ne!(even[1].size.w, even[2].size.w);
    chord3(
        &mut f,
        &[SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, EQUAL_KEYCODE],
    );
    assert_ne!(rects3(&f)[1].size.h, even[1].size.h);

    // Beta and gamma trade slots; the columns keep their widths and both
    // windows go back to the automatic height.
    super_tap(&mut f, STRIP_K_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(b));
    let sizes = rects3(&f).map(|rect| rect.size);
    assert_eq!(sizes, [even[0].size, even[2].size, even[1].size]);
    let [ra, rb, rc] = rects3(&f);
    assert_eq!(ra.loc.x, rc.loc.x);
    assert!(ra.loc.y < rc.loc.y && ra.loc.x < rb.loc.x);
    // Nothing right of the last column.
    let still = rects3(&f);
    super_tap(&mut f, STRIP_K_KEYCODE);
    assert_eq!(rects3(&f), still);

    // Left, beta trades with that column's window focused last: gamma.
    assert!(f.manager.focus(&mut f.comp.state, Some(c)));
    assert!(f.manager.focus(&mut f.comp.state, Some(b)));
    super_tap(&mut f, STRIP_J_KEYCODE);
    assert_eq!(f.manager.model().focused(), Some(b));
    assert_eq!(rects3(&f).map(|rect| rect.size), even.map(|rect| rect.size));
    let [ra, rb, rc] = rects3(&f);
    assert_eq!(ra.loc.x, rb.loc.x);
    assert!(ra.loc.y < rb.loc.y && ra.loc.x < rc.loc.x);
    // Nor left of the first.
    let still = rects3(&f);
    super_tap(&mut f, STRIP_J_KEYCODE);
    assert_eq!(rects3(&f), still);
}

/// gnome-shell 51 `backgroundMenu.js`: a right click, or a primary press
/// held 500 ms, on the bare wallpaper opens the background menu; presses
/// that land on a window, the overview or the lock screen do not.
mod background_menu {
    use super::*;
    use std::time::Instant;
    use tuna_compositor::background_menu::{CANCEL_THRESHOLD, LONG_PRESS};
    use tuna_shell_control::{Message, WindowAction};

    const BTN_RIGHT: u32 = 0x111;

    fn output(f: &mut Fixture) {
        f.comp.state.set_output_size(1280, 800);
    }

    fn click(f: &mut Fixture, button: u32, at: Point<f64, Logical>) {
        f.manager.pointer_motion(&mut f.comp.state, at, 1);
        f.manager.pointer_button(&mut f.comp.state, button, true, 2);
    }

    fn menus(f: &mut Fixture, now: Instant, locked: bool) -> Vec<Message> {
        f.manager.take_background_menus(&f.comp.state, now, locked)
    }

    #[test]
    fn a_right_click_on_the_bare_wallpaper_opens_the_menu_at_the_pointer() {
        let mut f = two_windows();
        output(&mut f);
        click(&mut f, BTN_RIGHT, desktop());
        assert_eq!(
            menus(&mut f, Instant::now(), false),
            vec![Message::BackgroundMenu {
                connector: Some("tuna-0".into()),
                x: 1000,
                y: 700,
            }]
        );
        assert!(menus(&mut f, Instant::now(), false).is_empty(), "once");
    }

    #[test]
    fn a_right_click_on_a_window_leaves_the_menu_to_the_app() {
        let mut f = two_windows();
        output(&mut f);
        click(&mut f, BTN_RIGHT, alpha_only());
        click(&mut f, BTN_RIGHT, beta_only());
        assert!(menus(&mut f, Instant::now() + LONG_PRESS, false).is_empty());
    }

    #[test]
    fn a_held_primary_press_on_the_wallpaper_opens_it_after_500_ms() {
        let mut f = two_windows();
        output(&mut f);
        let pressed = Instant::now();
        click(&mut f, BTN_LEFT, desktop());
        assert!(f.manager.background_menu_deadline().is_some());
        assert!(menus(&mut f, pressed, false).is_empty(), "not yet");
        // A wobble inside the threshold keeps the long press.
        f.manager.pointer_motion(
            &mut f.comp.state,
            desktop() + Point::from((CANCEL_THRESHOLD - 1.0, 0.0)),
            3,
        );
        let due = f.manager.background_menu_deadline().unwrap();
        assert!(due >= pressed + LONG_PRESS);
        let opened = menus(&mut f, due, false);
        assert_eq!(opened.len(), 1, "{opened:?}");
        assert!(f.manager.background_menu_deadline().is_none());
    }

    #[test]
    fn a_released_or_dragged_press_is_no_long_press() {
        let mut f = two_windows();
        output(&mut f);
        let pressed = Instant::now();
        click(&mut f, BTN_LEFT, desktop());
        f.manager
            .pointer_button(&mut f.comp.state, BTN_LEFT, false, 3);
        assert!(f.manager.background_menu_deadline().is_none());
        assert!(menus(&mut f, pressed + LONG_PRESS * 20, false).is_empty());
        click(&mut f, BTN_LEFT, desktop());
        f.manager.pointer_motion(
            &mut f.comp.state,
            desktop() + Point::from((CANCEL_THRESHOLD + 1.0, 0.0)),
            4,
        );
        assert!(menus(&mut f, pressed + LONG_PRESS * 20, false).is_empty());
    }

    #[test]
    fn a_press_on_a_window_is_no_long_press() {
        let mut f = two_windows();
        output(&mut f);
        click(&mut f, BTN_LEFT, alpha_only());
        assert!(f.manager.background_menu_deadline().is_none());
    }

    #[test]
    fn the_overview_and_the_lock_screen_open_no_menu() {
        let mut f = two_windows();
        output(&mut f);
        f.manager.set_overview_open(true);
        click(&mut f, BTN_RIGHT, desktop());
        assert!(menus(&mut f, Instant::now(), false).is_empty());
        f.manager.set_overview_open(false);
        click(&mut f, BTN_RIGHT, desktop());
        // The session locks before the runtime hands the click on.
        assert!(menus(&mut f, Instant::now(), true).is_empty());
        assert!(
            menus(&mut f, Instant::now(), false).is_empty(),
            "a click made before the lock is dropped, not delivered after"
        );
        // The overview opens (Super) while the press is still held.
        let pressed = Instant::now();
        click(&mut f, BTN_LEFT, desktop());
        f.manager.set_overview_open(true);
        assert!(menus(&mut f, pressed + LONG_PRESS * 20, false).is_empty());
    }

    #[test]
    fn a_finger_held_on_the_wallpaper_opens_it_after_500_ms() {
        let mut f = two_windows();
        output(&mut f);
        f.manager.set_touch_capability(&mut f.comp.state, true);
        let touched = Instant::now();
        f.manager.touch_down(&mut f.comp.state, 0, desktop(), 1000);
        f.manager.touch_motion(
            &mut f.comp.state,
            0,
            desktop() + Point::from((CANCEL_THRESHOLD - 1.0, 0.0)),
            1010,
        );
        assert!(menus(&mut f, touched, false).is_empty(), "not yet");
        let due = f.manager.background_menu_deadline().unwrap();
        assert!(due >= touched + LONG_PRESS);
        assert_eq!(
            menus(&mut f, due, false),
            vec![Message::BackgroundMenu {
                connector: Some("tuna-0".into()),
                x: 1000,
                y: 700,
            }]
        );
    }

    #[test]
    fn a_tap_a_drag_a_second_finger_or_a_claimed_touch_is_no_long_press() {
        type End = fn(&mut Fixture);
        let ends: [(&str, End); 5] = [
            ("tap", |f| f.manager.touch_up(&mut f.comp.state, 0, 1010)),
            ("drag", |f| {
                let to = desktop() + Point::from((0.0, -CANCEL_THRESHOLD - 1.0));
                f.manager.touch_motion(&mut f.comp.state, 0, to, 1010);
            }),
            ("second finger", |f| {
                let at = desktop() + Point::from((20.0, 0.0));
                f.manager.touch_down(&mut f.comp.state, 1, at, 1010);
            }),
            ("shell gesture", |f| {
                f.manager.claim_touches(&mut f.comp.state)
            }),
            ("device cancel", |f| {
                f.manager.cancel_touch(&mut f.comp.state)
            }),
        ];
        for (name, end) in ends {
            let mut f = two_windows();
            output(&mut f);
            f.manager.set_touch_capability(&mut f.comp.state, true);
            f.manager.touch_down(&mut f.comp.state, 0, desktop(), 1000);
            assert!(f.manager.background_menu_deadline().is_some(), "{name}");
            end(&mut f);
            assert!(f.manager.background_menu_deadline().is_none(), "{name}");
        }
        // A finger on a window is the app's.
        let mut f = two_windows();
        output(&mut f);
        f.manager.set_touch_capability(&mut f.comp.state, true);
        f.manager
            .touch_down(&mut f.comp.state, 0, alpha_only(), 1000);
        assert!(f.manager.background_menu_deadline().is_none());
    }

    /// A finger held on a window and the mouse on the wallpaper are two
    /// points: neither one's motion or release ends the other's press.
    #[test]
    fn a_finger_and_the_mouse_do_not_end_each_others_long_press() {
        let far = Point::from((0.0, -CANCEL_THRESHOLD - 1.0));
        let mut f = two_windows();
        output(&mut f);
        f.manager.set_touch_capability(&mut f.comp.state, true);
        f.manager
            .touch_down(&mut f.comp.state, 0, alpha_only(), 1000);
        click(&mut f, BTN_LEFT, desktop());
        assert!(f.manager.background_menu_deadline().is_some());
        f.manager
            .touch_motion(&mut f.comp.state, 0, alpha_only() + far, 1010);
        assert!(
            f.manager.background_menu_deadline().is_some(),
            "finger moved"
        );
        f.manager.touch_up(&mut f.comp.state, 0, 1020);
        assert!(
            f.manager.background_menu_deadline().is_some(),
            "finger lifted"
        );
        f.manager
            .pointer_button(&mut f.comp.state, BTN_LEFT, false, 1030);
        assert!(f.manager.background_menu_deadline().is_none());

        // The finger's own press outlives the mouse moving elsewhere.
        f.manager.touch_down(&mut f.comp.state, 0, desktop(), 1040);
        f.manager
            .pointer_motion(&mut f.comp.state, alpha_only(), 1050);
        assert!(
            f.manager.background_menu_deadline().is_some(),
            "mouse moved"
        );
        f.manager.touch_up(&mut f.comp.state, 0, 1060);
        assert!(f.manager.background_menu_deadline().is_none());
    }

    /// A right press, then a held primary press, at `at`: the menus opened.
    fn menus_of_presses(
        comp: &mut TestCompositor,
        manager: &mut WindowManager,
        at: Point<f64, Logical>,
    ) -> usize {
        manager.pointer_motion(&mut comp.state, at, 10);
        manager.pointer_button(&mut comp.state, BTN_RIGHT, true, 11);
        let now = Instant::now();
        let mut opened = manager.take_background_menus(&comp.state, now, false).len();
        manager.pointer_button(&mut comp.state, BTN_LEFT, true, 12);
        let due = Instant::now() + LONG_PRESS;
        opened += manager.take_background_menus(&comp.state, due, false).len();
        opened
    }

    #[test]
    fn a_window_move_or_resize_keeps_its_presses_and_touches() {
        for action in [WindowAction::Move, WindowAction::Resize] {
            let grabbed = || {
                let mut f = two_windows();
                output(&mut f);
                f.manager.set_touch_capability(&mut f.comp.state, true);
                f.manager.pointer_motion(&mut f.comp.state, desktop(), 1);
                let id = f.id_a;
                assert!(f.manager.window_action(&mut f.comp.state, id, action));
                assert!(f.manager.grab_active());
                f
            };
            let mut f = grabbed();
            f.manager
                .pointer_button(&mut f.comp.state, BTN_RIGHT, true, 2);
            assert!(
                menus(&mut f, Instant::now(), false).is_empty(),
                "{action:?}"
            );

            let mut f = grabbed();
            f.manager
                .pointer_button(&mut f.comp.state, BTN_LEFT, true, 2);
            assert!(f.manager.background_menu_deadline().is_none(), "{action:?}");
            assert!(menus(&mut f, Instant::now() + LONG_PRESS, false).is_empty());

            let mut f = grabbed();
            f.manager.touch_down(&mut f.comp.state, 0, desktop(), 2);
            assert!(f.manager.background_menu_deadline().is_none(), "{action:?}");
            assert!(menus(&mut f, Instant::now() + LONG_PRESS, false).is_empty());
        }
    }

    #[test]
    fn a_move_or_resize_begun_during_the_press_cancels_the_long_press() {
        for action in [WindowAction::Move, WindowAction::Resize] {
            for touch in [false, true] {
                let mut f = two_windows();
                output(&mut f);
                f.manager.set_touch_capability(&mut f.comp.state, true);
                if touch {
                    f.manager.touch_down(&mut f.comp.state, 0, desktop(), 1);
                } else {
                    click(&mut f, BTN_LEFT, desktop());
                }
                assert!(f.manager.background_menu_deadline().is_some());
                let id = f.id_a;
                assert!(f.manager.window_action(&mut f.comp.state, id, action));
                let opened = menus(&mut f, Instant::now() + LONG_PRESS, false);
                assert!(opened.is_empty(), "{action:?}, touch {touch}: {opened:?}");
                assert!(f.manager.background_menu_deadline().is_none());
            }
        }
    }

    #[test]
    fn a_button_held_from_a_window_keeps_the_pointer() {
        let mut f = two_windows();
        output(&mut f);
        f.manager.set_touch_capability(&mut f.comp.state, true);
        click(&mut f, BTN_LEFT, alpha_only());
        click(&mut f, BTN_RIGHT, desktop());
        assert!(menus(&mut f, Instant::now(), false).is_empty());
        f.manager.touch_down(&mut f.comp.state, 0, desktop(), 3);
        assert!(f.manager.background_menu_deadline().is_none(), "finger");
        f.manager.touch_up(&mut f.comp.state, 0, 4);
        // Both buttons up: the wallpaper hears the next press.
        for button in [BTN_LEFT, BTN_RIGHT] {
            f.manager
                .pointer_button(&mut f.comp.state, button, false, 5);
        }
        click(&mut f, BTN_RIGHT, desktop());
        assert_eq!(menus(&mut f, Instant::now(), false).len(), 1);
    }

    /// Super+right on a window is the window menu's press: the client never
    /// hears it, so no seat grab shows that the button is held.
    #[test]
    fn a_button_the_compositor_took_on_a_window_keeps_the_pointer() {
        let mut f = two_windows();
        output(&mut f);
        press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
        click(&mut f, BTN_RIGHT, alpha_only());
        assert_eq!(f.manager.take_menu_requests().len(), 1);
        click(&mut f, BTN_LEFT, desktop());
        assert!(f.manager.background_menu_deadline().is_none());
    }

    #[test]
    fn a_right_press_while_the_primary_is_held_on_the_wallpaper_opens_one_menu() {
        let mut f = two_windows();
        output(&mut f);
        click(&mut f, BTN_LEFT, desktop());
        click(&mut f, BTN_RIGHT, desktop());
        assert_eq!(menus(&mut f, Instant::now(), false).len(), 1);
        assert!(menus(&mut f, Instant::now() + LONG_PRESS, false).is_empty());
    }

    /// GNOME's Alt+Tab popup is modal: the wallpaper hears no press.
    #[test]
    fn an_open_window_switcher_opens_no_menu() {
        const LEFT_ALT_KEYCODE: u32 = 56;
        let mut f = two_windows();
        output(&mut f);
        click(&mut f, BTN_LEFT, desktop());
        press(&mut f.manager, &mut f.comp, LEFT_ALT_KEYCODE);
        press(&mut f.manager, &mut f.comp, TAB_KEYCODE);
        assert!(menus(&mut f, Instant::now() + LONG_PRESS, false).is_empty());
        assert!(f.manager.background_menu_deadline().is_none());
        assert_eq!(menus_of_presses(&mut f.comp, &mut f.manager, desktop()), 0);
    }

    /// Scroll mode's own surfaces lie over the wallpaper, and a finger that
    /// holds a column owns the strip before its move begins.
    #[test]
    fn the_strips_tabs_previews_and_held_column_are_not_the_wallpaper() {
        let bare = Point::from((400.0, 798.0));
        let mut f = edge_preview_strip();
        assert_eq!(menus_of_presses(&mut f.comp, &mut f.manager, bare), 2);

        let mut f = three_tabs();
        let tab = f.manager.tab_indicators()[0].rect;
        let at = Point::from((
            f64::from(tab.loc.x) + f64::from(tab.size.w) / 2.0,
            f64::from(tab.loc.y) + f64::from(tab.size.h) / 2.0,
        ));
        assert_eq!(menus_of_presses(&mut f.comp, &mut f.manager, at), 0, "tab");

        let mut f = edge_preview_strip();
        // The preview's part below the windows and their resize borders.
        assert!(edge_preview_at(&mut f, (1279.0, 798.0)).is_some());
        let at = Point::from((1220.0, 798.0));
        assert_eq!(
            menus_of_presses(&mut f.comp, &mut f.manager, at),
            0,
            "edge preview"
        );

        let mut f = edge_preview_strip();
        f.manager.set_touch_capability(&mut f.comp.state, true);
        press(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
        f.manager
            .touch_down(&mut f.comp.state, 0, (200.0, 400.0).into(), 1);
        assert!(!f.manager.grab_active(), "it has not travelled yet");
        assert_eq!(
            menus_of_presses(&mut f.comp, &mut f.manager, bare),
            0,
            "held column"
        );
    }

    #[test]
    fn the_menu_position_is_local_to_the_output_it_is_on() {
        let mut f = two_windows();
        f.comp.state.add_output("DP-1", None, 1280, 800);
        f.comp.state.add_output("DP-2", None, 1920, 1080);
        // DP-2 tiles to the right of DP-1.
        click(&mut f, BTN_RIGHT, (1280.0 + 400.0, 900.0).into());
        assert_eq!(
            menus(&mut f, Instant::now(), false),
            vec![Message::BackgroundMenu {
                connector: Some("DP-2".into()),
                x: 400,
                y: 900,
            }]
        );
    }
}

/// Super+Ctrl+V, niri's `toggle-window-floating` (#1668).
const FLOAT_CHORD: [u32; 3] = [SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, STRIP_V_KEYCODE];
/// Super+Ctrl+Shift+V, niri's `switch-focus-between-floating-and-tiling`.
const FLOAT_FOCUS_CHORD: [u32; 4] = [
    SUPER_LEFT_KEYCODE,
    CTRL_LEFT_KEYCODE,
    SHIFT_LEFT_KEYCODE,
    STRIP_V_KEYCODE,
];
const STRIP_V_KEYCODE: u32 = 47;

/// Three columns, `id_b` focused, with motion off.
fn three_columns_on_b() -> ThreeFixture {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    f
}

/// Super+Ctrl+V takes the focused window out of the strip, at its own
/// floating place, and back in; scrolling the strip leaves it where it is.
#[test]
fn scroll_float_chord_moves_a_window_out_of_the_strip_and_back() {
    let mut f = three_windows();
    f.manager.set_motion_allowed(false);
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    let floating = rects3(&f)[1];
    // GNOME mode has no strip: the keys are the client's.
    clear_three(&mut f);
    chord3(&mut f, &FLOAT_CHORD);
    sync_three(&mut f);
    assert!(f.client_b.keys.contains(&(STRIP_V_KEYCODE, true)));
    assert_eq!(rects3(&f)[1], floating);

    // Raised last, C is the last column.
    f.manager.focus(&mut f.comp.state, Some(f.id_c));
    assert!(f.manager.set_scroll(&mut f.comp.state, true));
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    let columns = rects3(&f);
    clear_three(&mut f);
    chord3(&mut f, &FLOAT_CHORD);
    f.manager.reconcile(&mut f.comp.state);
    sync_three(&mut f);
    assert!(!f.client_b.keys.contains(&(STRIP_V_KEYCODE, true)));
    assert_eq!(
        f.manager.window_layout(f.id_b),
        Some(WindowLayout::Floating)
    );
    assert_eq!(f.manager.geometry(f.id_b), Some(floating));
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    // C closes up to A.
    let [a, _, c] = rects3(&f);
    assert_eq!(c.loc.x - a.loc.x, columns[1].loc.x - columns[0].loc.x);

    // The strip scrolls under it.
    for id in [f.id_c, f.id_a, f.id_c] {
        f.manager.focus(&mut f.comp.state, Some(id));
        chord3(&mut f, &[SUPER_LEFT_KEYCODE, F_KEYCODE]);
        assert_eq!(f.manager.geometry(f.id_b), Some(floating));
        assert_eq!(f.manager.render_geometry(f.id_b), Some(floating));
        chord3(&mut f, &[SUPER_LEFT_KEYCODE, F_KEYCODE]);
    }

    // Back right of the column focused last, A.
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    chord3(&mut f, &FLOAT_CHORD);
    assert_eq!(f.manager.window_layout(f.id_b), Some(WindowLayout::Strip));
    let back = rects3(&f);
    assert!(back[0].loc.x < back[1].loc.x && back[1].loc.x < back[2].loc.x);
    assert_eq!(back.map(|r| r.size), columns.map(|r| r.size));
}

/// The floating layer is drawn and picked above the strip, a new column
/// opens beside the last one focused, and the focus chord goes between
/// the two layers.
#[test]
fn scroll_floating_layer_stays_above_and_takes_focus_by_chord() {
    let mut f = three_columns_on_b();
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    f.manager.focus(&mut f.comp.state, Some(f.id_b));
    chord3(&mut f, &FLOAT_CHORD);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let top = |f: &ThreeFixture| f.manager.render_entries().last().unwrap().0;
    assert_eq!(top(&f), f.id_b);
    let rect = f.manager.geometry(f.id_b).unwrap();
    let middle = Point::from((
        f64::from(rect.loc.x + rect.size.w / 2),
        f64::from(rect.loc.y + rect.size.h / 2),
    ));
    assert_eq!(f.manager.window_at(middle), Some(f.id_b));

    chord3(&mut f, &FLOAT_FOCUS_CHORD);
    assert_eq!(f.manager.model().focused(), Some(f.id_b));
    chord3(&mut f, &FLOAT_FOCUS_CHORD);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));
    // The column keys lead back too.
    chord3(&mut f, &FLOAT_FOCUS_CHORD);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, ARROW_LEFT_KEYCODE]);
    assert_eq!(f.manager.model().focused(), Some(f.id_a));

    // So do the end keys, also to the column focused last.
    for (key, id) in [(END_KEYCODE, f.id_c), (HOME_KEYCODE, f.id_a)] {
        f.manager.focus(&mut f.comp.state, Some(id));
        chord3(&mut f, &FLOAT_FOCUS_CHORD);
        assert_eq!(f.manager.model().focused(), Some(f.id_b));
        chord3(&mut f, &[SUPER_LEFT_KEYCODE, key]);
        assert_eq!(f.manager.model().focused(), Some(id));
    }

    // A fullscreen column covers the layer, until that has the focus.
    let fullscreen = [SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, F_KEYCODE];
    chord3(&mut f, &fullscreen);
    assert_eq!(top(&f), f.id_a);
    chord3(&mut f, &FLOAT_FOCUS_CHORD);
    assert_eq!(top(&f), f.id_b);
    chord3(&mut f, &FLOAT_FOCUS_CHORD);
    chord3(&mut f, &fullscreen);

    // A window opened over it is a column right of A.
    chord3(&mut f, &FLOAT_FOCUS_CHORD);
    let (conn, mut queue, mut client) = connect(&mut f.comp);
    map_toplevel(&mut f.comp, &conn, &mut queue, &mut client, "delta");
    f.manager.reconcile(&mut f.comp.state);
    let delta = f.manager.model().focused().unwrap();
    assert_eq!(f.manager.window_layout(delta), Some(WindowLayout::Strip));
    let x = |id| f.manager.geometry(id).unwrap().loc.x;
    assert!(x(f.id_a) < x(delta) && x(delta) < x(f.id_c));
}

/// A floating window keeps GNOME's maximize, tiling, move and resize, and
/// stays in the layer through a Super+Shift+T round trip.
#[test]
fn scroll_floating_window_keeps_gnomes_layouts_and_a_mode_round_trip() {
    use tuna_shell_control::WindowAction;
    let mut f = three_columns_on_b();
    chord3(&mut f, &FLOAT_CHORD);
    let floating = f.manager.geometry(f.id_b).unwrap();
    let id = f.id_b;
    let layout = |f: &ThreeFixture| f.manager.window_layout(id).unwrap();

    chord3(&mut f, &[SUPER_LEFT_KEYCODE, ARROW_UP_KEYCODE]);
    assert_eq!(layout(&f), WindowLayout::Maximized);
    chord3(&mut f, &[SUPER_LEFT_KEYCODE, ARROW_DOWN_KEYCODE]);
    assert_eq!(layout(&f), WindowLayout::Floating);
    assert_eq!(f.manager.geometry(id), Some(floating));
    assert!(f.manager.set_tiled(&mut f.comp.state, id, TileSide::Left));
    assert_eq!(layout(&f), WindowLayout::Tiled(TileSide::Left));
    assert!(f.manager.restore_window(id));
    assert!(f.manager.set_fullscreen(&mut f.comp.state, id, true));
    assert_eq!(layout(&f), WindowLayout::Fullscreen);
    assert!(f.manager.set_fullscreen(&mut f.comp.state, id, false));
    assert_eq!(f.manager.geometry(id), Some(floating));

    // Moved and resized by pointer.
    for (action, moved) in [(WindowAction::Move, true), (WindowAction::Resize, false)] {
        let before = f.manager.geometry(id).unwrap();
        let start = Point::from((
            f64::from(before.loc.x + before.size.w / 2),
            f64::from(before.loc.y + before.size.h / 2),
        ));
        f.manager.pointer_motion(&mut f.comp.state, start, 8000);
        assert!(f.manager.window_action(&mut f.comp.state, id, action));
        assert!(f.manager.grab_active());
        f.manager
            .pointer_motion(&mut f.comp.state, start + Point::from((40.0, 30.0)), 8001);
        left_click(&mut f);
        assert!(!f.manager.grab_active());
        let mut wanted = before;
        if moved {
            wanted.loc += (40, 30).into();
        } else {
            wanted.size += (40, 30).into();
        }
        assert_eq!(f.manager.geometry(id), Some(wanted));
    }

    let placed = f.manager.geometry(id).unwrap();
    let mode = [SUPER_LEFT_KEYCODE, SHIFT_LEFT_KEYCODE, T_KEYCODE];
    chord3(&mut f, &mode);
    assert_eq!(f.manager.session_mode(), SessionMode::Gnome);
    assert_eq!(f.manager.geometry(id), Some(placed));
    chord3(&mut f, &mode);
    assert_eq!(f.manager.session_mode(), SessionMode::Scroll);
    assert_eq!(layout(&f), WindowLayout::Floating);
    assert_eq!(f.manager.geometry(id), Some(placed));
    for other in [f.id_a, f.id_c] {
        assert_eq!(f.manager.window_layout(other), Some(WindowLayout::Strip));
    }
}

/// A dialog follows its floating parent, above it, and does not scroll
/// with the strip; it cannot be moved into the strip itself.
#[test]
fn scroll_floating_window_carries_its_dialog() {
    let mut f = three_columns_on_b();
    chord3(&mut f, &FLOAT_CHORD);
    let surface = |f: &ThreeFixture, id| f.manager.surface_of(id).unwrap();
    let (parent, child) = (surface(&f, f.id_b), surface(&f, f.id_c));
    set_toplevel_parent(&child, Some(parent));
    f.manager.reconcile(&mut f.comp.state);
    let centered = |f: &ThreeFixture| {
        let [_, b, c] = rects3(f);
        assert_eq!(c.loc.x, b.loc.x + (b.size.w - c.size.w) / 2);
        assert_eq!(f.manager.render_geometry(f.id_c), Some(c));
    };
    assert_eq!(
        f.manager.window_layout(f.id_c),
        Some(WindowLayout::Floating)
    );
    centered(&f);
    assert_eq!(f.manager.render_entries().last().unwrap().0, f.id_c);
    f.manager.focus(&mut f.comp.state, Some(f.id_c));
    chord3(&mut f, &FLOAT_CHORD);
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(
        f.manager.window_layout(f.id_c),
        Some(WindowLayout::Floating)
    );
    centered(&f);
}

/// A floating window goes alone to a numbered or the previous workspace,
/// and stays floating there.
#[test]
fn scroll_floating_window_moves_alone_to_a_numbered_and_the_previous_workspace() {
    let mut f = three_columns_on_b();
    f.manager.model_mut().set_fixed_workspace_count(Some(4));
    bind_strip_keys(
        &mut f,
        &[
            ("move-column-to-workspace-previous", &["<Super>j"]),
            ("move-column-to-workspace-3", &["<Super>k"]),
        ],
    );
    chord3(&mut f, &FLOAT_CHORD);
    let floating = f.manager.geometry(f.id_b);
    for (key, on) in [(STRIP_K_KEYCODE, 2), (STRIP_J_KEYCODE, 0)] {
        super_tap(&mut f, key);
        assert_eq!(workspaces3(&f), ([0, on, 0], on));
        assert_eq!(f.manager.model().focused(), Some(f.id_b));
        assert_eq!(f.manager.strip_floated(f.id_b), Some(true));
        assert_eq!(f.manager.geometry(f.id_b), floating);
    }
}

/// Hide from Screen Sharing (#1725): nothing without its setting; with it,
/// the window menu's action hides a window and its dialogs from captures,
/// from either one, until it is toggled again or the setting goes off.
#[test]
fn capture_exclusion_marks_a_window_and_its_dialogs_only_with_its_setting() {
    use tuna_shell_control::WindowAction::ToggleCaptureExclusion;
    let mut f = two_windows();
    let (a, b) = (f.id_a, f.id_b);
    let set = |f: &mut Fixture, capture_exclusion| {
        let policy = tuna_shell_control::WorkspacePolicy {
            capture_exclusion,
            ..Default::default()
        };
        f.manager.apply_workspace_policy(&mut f.comp.state, policy);
    };
    let toggle = |f: &mut Fixture, id| {
        f.manager
            .window_action(&mut f.comp.state, id, ToggleCaptureExclusion)
    };
    let excluded = |f: &Fixture| {
        let mut ids: Vec<u64> = f.manager.capture_excluded().into_iter().collect();
        ids.sort_unstable();
        ids
    };
    // Off is GNOME 51: no menu item, and the action does nothing.
    assert_eq!(f.manager.capture_exclusion_of(a), None);
    assert!(!toggle(&mut f, a));
    assert!(excluded(&f).is_empty());

    set(&mut f, true);
    assert_eq!(f.manager.capture_exclusion_of(a), Some(false));
    assert!(toggle(&mut f, a));
    assert_eq!(excluded(&f), [a]);
    // A dialog opened later is hidden with it, still on screen.
    let (dialog, _keep) = map_dialog_of(&mut f, a, false);
    assert_eq!(excluded(&f), [a, dialog]);
    assert_eq!(f.manager.capture_exclusion_of(dialog), Some(true));
    assert_eq!(f.manager.capture_exclusion_of(b), Some(false));
    assert_eq!(f.manager.visible_windows().len(), 3);

    // From the dialog the action is the whole family's.
    f.manager.reconcile(&mut f.comp.state);
    assert!(toggle(&mut f, dialog));
    assert!(excluded(&f).is_empty());
    assert!(toggle(&mut f, dialog));
    assert_eq!(excluded(&f), [a, dialog]);

    // The setting going off shows everything again, for good.
    set(&mut f, false);
    assert!(excluded(&f).is_empty());
    set(&mut f, true);
    assert!(excluded(&f).is_empty());
}

/// Press and release the right button with a move held.
fn held_right_click(f: &mut ThreeFixture) {
    for pressed in [true, false] {
        f.manager
            .pointer_button(&mut f.comp.state, BTN_LEFT + 1, pressed, 12);
        assert!(f.manager.grab_active(), "a right click ends no move");
    }
    f.manager.step_strip_view(0.0);
}

/// Every button event the three clients got.
fn client_buttons(f: &mut ThreeFixture) -> [Vec<(u32, bool)>; 3] {
    sync_three(f);
    [&f.client_a, &f.client_b, &f.client_c].map(|client| client.pointer_buttons.clone())
}

fn hint(f: &ThreeFixture) -> Option<(u64, smithay::utils::Rectangle<i32, Logical>)> {
    f.manager.tile_preview(&f.comp.state)
}

/// A right click while a column is dragged aims it at the floating layer:
/// the strip closes up without a hint, the window stays with the pointer,
/// and the drop leaves it floating there at its floating size.
#[test]
fn strip_move_right_click_drops_a_column_in_the_floating_layer() {
    for leaves_layout in [false, true] {
        let mut f = three_windows();
        f.manager.set_motion_allowed(false);
        let floating = rects3(&f)[0].size;
        f.manager.set_scroll(&mut f.comp.state, true);
        f.manager.set_move_leaves_layout(leaves_layout);
        let id_a = f.id_a;
        let pos = start_strip_drag(&mut f, id_a);
        let start = strip_drawn_geometry(&f.manager, id_a).unwrap();
        strip_drag_to(&mut f, pos + Point::from((100.0, 50.0)));
        assert!(hint(&f).is_some());
        held_right_click(&mut f);
        assert_eq!(hint(&f), None);
        let [_, b, c] = rects3(&f);
        assert_eq!((b.loc.x, c.loc.x), (16, 648), "the strip closed up");
        for by in [(100, 50), (300, 80)] {
            strip_drag_to(&mut f, pos + Point::<i32, Logical>::from(by).to_f64());
            let held = strip_drawn_geometry(&f.manager, id_a).unwrap();
            assert_eq!(held.loc, start.loc + Point::from(by));
            assert_eq!(held.size, start.size);
        }
        strip_drag_drop(&mut f);
        assert_eq!(f.manager.strip_floated(id_a), Some(true));
        assert_eq!(f.manager.window_layout(id_a), Some(WindowLayout::Floating));
        let dropped = f.manager.geometry(id_a).unwrap();
        assert_eq!(dropped.size, floating);
        // The pointer keeps its place across the window's width.
        let across = 60 * floating.w / start.size.w;
        assert!((dropped.loc.x - (pos.x as i32 + 300 - across)).abs() <= 1);
        assert_eq!(dropped.loc.y, start.loc.y + 80);
        let [_, b, c] = rects3(&f);
        assert_eq!((b.loc.x, c.loc.x), (16, 648));
        assert_eq!(f.manager.model().focused(), Some(id_a));
        assert!(f.manager.take_menu_requests().is_empty());
        assert_eq!(client_buttons(&mut f), [vec![], vec![], vec![]]);
        f.manager.reconcile(&mut f.comp.state);
        assert_eq!(f.manager.geometry(id_a), Some(dropped));
    }
}

/// The other way: a floating window dragged over the strip shows the hint
/// after a right click, and lands there.
#[test]
fn strip_move_right_click_drops_a_floating_window_at_the_hint() {
    let mut f = three_columns_on_b();
    let id_b = f.id_b;
    chord3(&mut f, &FLOAT_CHORD);
    let floating = f.manager.geometry(id_b).unwrap();
    let pos = start_strip_drag(&mut f, id_b);
    strip_drag_to(&mut f, pos + Point::from((10.0, 40.0)));
    assert_eq!(hint(&f), None);
    let held = strip_drawn_geometry(&f.manager, id_b).unwrap();
    held_right_click(&mut f);
    assert_eq!(strip_drawn_geometry(&f.manager, id_b), Some(held));
    // The closed-up gap between A and C.
    assert_eq!(insert_hint_at(&mut f, (640, 400)), (490, 48, 300, 736));
    strip_drag_drop(&mut f);
    assert_eq!(f.manager.strip_floated(id_b), Some(false));
    let [a, b, c] = rects3(&f);
    assert!(a.loc.x < b.loc.x && b.loc.x < c.loc.x);
    assert_eq!(b.size, a.size);
    assert_eq!(client_buttons(&mut f), [vec![], vec![], vec![]]);
    // The next float takes the rectangle from before the move.
    chord3(&mut f, &FLOAT_CHORD);
    assert_eq!(f.manager.geometry(id_b), Some(floating));

    // Into a column, at the top of A.
    start_strip_drag(&mut f, id_b);
    held_right_click(&mut f);
    assert_eq!(insert_hint_at(&mut f, (324, 60)), (16, 48, 616, 150));
    strip_drag_drop(&mut f);
    let [a, b, _] = rects3(&f);
    assert_eq!((a.loc.x, a.loc.y, a.size.h), (16, 424, 360));
    assert_eq!((b.loc.x, b.loc.y, b.size.h), (16, 48, 360));
}

/// Two right clicks give the drop the move started with.
#[test]
fn strip_move_two_right_clicks_keep_the_original_drop() {
    for leaves_layout in [false, true] {
        let mut f = three_columns_on_b();
        f.manager.set_move_leaves_layout(leaves_layout);
        let id_a = f.id_a;
        start_strip_drag(&mut f, id_a);
        held_right_click(&mut f);
        held_right_click(&mut f);
        strip_drag_to(&mut f, (1270.0, 400.0).into());
        assert!(hint(&f).is_some());
        strip_drag_drop(&mut f);
        assert_eq!(f.manager.strip_floated(id_a), Some(false));
        let [a, b, _] = rects3(&f);
        assert!(b.loc.x < a.loc.x);
    }

    let mut f = three_columns_on_b();
    let id_b = f.id_b;
    chord3(&mut f, &FLOAT_CHORD);
    let floating = f.manager.geometry(id_b).unwrap();
    let pos = start_strip_drag(&mut f, id_b);
    held_right_click(&mut f);
    held_right_click(&mut f);
    strip_drag_to(&mut f, pos + Point::from((70.0, 90.0)));
    assert_eq!(hint(&f), None);
    strip_drag_drop(&mut f);
    assert_eq!(f.manager.strip_floated(id_b), Some(true));
    let mut moved = floating;
    moved.loc += (70, 90).into();
    assert_eq!(f.manager.geometry(id_b), Some(moved));
}

/// Escape puts back the layer, the columns, the view and the floating
/// rectangle, however often the target was toggled.
#[test]
fn strip_move_escape_after_right_clicks_restores_everything() {
    use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
    for clicks in 1..4 {
        // The last column, whose leaving pulls the view back.
        let mut f = three_columns_on_b();
        let id_c = f.id_c;
        let pos = start_strip_drag(&mut f, id_c);
        let before = (rects3(&f), f.manager.strip_offset());
        assert_eq!(before.1, 632.0);
        for _ in 0..clicks {
            held_right_click(&mut f);
            strip_drag_to(&mut f, pos + Point::from((-200.0, 60.0)));
        }
        strip_drag_escape(&mut f);
        assert_eq!((rects3(&f), f.manager.strip_offset()), before);
        assert_eq!(f.manager.strip_floated(id_c), Some(false));

        // A window with a height of its own in a shared column.
        let mut f = leaving_strip();
        let id_b = f.id_b;
        join_left_column(&mut f, id_b);
        let pos = client_resize(&mut f, id_b, (100, 100), ResizeEdge::Top);
        strip_drag_to(&mut f, (pos.x, pos.y - 60.0).into());
        strip_drag_drop(&mut f);
        let pos = start_strip_drag(&mut f, id_b);
        let before = (rects3(&f), f.manager.strip_offset());
        for _ in 0..clicks {
            held_right_click(&mut f);
            strip_drag_to(&mut f, pos + Point::from((300.0, 60.0)));
        }
        strip_drag_escape(&mut f);
        assert_eq!((rects3(&f), f.manager.strip_offset()), before);

        // A floating window, also one the drag took out of maximized.
        for maximized in [false, true] {
            let mut f = three_columns_on_b();
            let id_b = f.id_b;
            chord3(&mut f, &FLOAT_CHORD);
            let floating = f.manager.geometry(id_b).unwrap();
            if maximized {
                assert!(f.manager.set_maximized(&mut f.comp.state, id_b, true));
            }
            let before = (
                rects3(&f),
                f.manager.strip_offset(),
                f.manager.window_layout(id_b),
            );
            let pos = start_strip_drag(&mut f, id_b);
            for _ in 0..clicks {
                strip_drag_to(&mut f, pos + Point::from((90.0, 60.0)));
                held_right_click(&mut f);
            }
            strip_drag_escape(&mut f);
            let after = (
                rects3(&f),
                f.manager.strip_offset(),
                f.manager.window_layout(id_b),
            );
            assert_eq!(after, before);
            assert_eq!(f.manager.strip_floated(id_b), Some(true));
            assert!(f.manager.restore_window(id_b));
            assert_eq!(f.manager.geometry(id_b), Some(floating));
        }
    }
}

/// A header-bar drag: the client hears its own left button and nothing of
/// the right one, also when that is let go last.
#[test]
fn strip_move_right_click_leaves_client_buttons_balanced() {
    let mut f = three_columns_on_b();
    let id_a = f.id_a;
    f.manager.focus(&mut f.comp.state, Some(id_a));
    f.manager.step_strip_view(0.0);
    let at = strip_drawn_geometry(&f.manager, id_a).unwrap().loc + Point::from((60, 25));
    f.manager.pointer_motion(&mut f.comp.state, at.to_f64(), 20);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, true, 21);
    sync_three(&mut f);
    let serial = f.client_a.pointer_press_serial.unwrap();
    let toplevel = f.client_a.toplevel.as_ref().unwrap();
    toplevel._move(f.client_a.seat.as_ref().unwrap(), serial);
    sync_three(&mut f);
    f.manager.reconcile(&mut f.comp.state);
    assert!(f.manager.grab_active());
    held_right_click(&mut f);
    held_right_click(&mut f);
    let right = BTN_LEFT + 1;
    f.manager.pointer_button(&mut f.comp.state, right, true, 22);
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 23);
    assert!(!f.manager.grab_active());
    assert_eq!(f.manager.strip_floated(id_a), Some(true));
    f.manager
        .pointer_button(&mut f.comp.state, right, false, 24);
    let own = vec![(BTN_LEFT, true), (BTN_LEFT, false)];
    assert_eq!(client_buttons(&mut f), [own.clone(), vec![], vec![]]);
    assert!(f.manager.take_menu_requests().is_empty());

    // With no move held a right click is the client's again.
    let over = f.manager.geometry(id_a).unwrap().loc + Point::from((60, 60));
    f.manager
        .pointer_motion(&mut f.comp.state, over.to_f64(), 25);
    for pressed in [true, false] {
        f.manager
            .pointer_button(&mut f.comp.state, right, pressed, 26);
    }
    let all = [own, vec![(right, true), (right, false)]].concat();
    assert_eq!(client_buttons(&mut f), [all, vec![], vec![]]);
}

/// GNOME mode has no layer to toggle: the client gets the right button,
/// whose release ends the move as before.
#[test]
fn gnome_move_right_click_reaches_the_client_and_ends_the_move() {
    let mut f = three_windows();
    let id_c = f.id_c;
    start_strip_drag(&mut f, id_c);
    release(&mut f.manager, &mut f.comp, SUPER_LEFT_KEYCODE);
    let right = BTN_LEFT + 1;
    f.manager.pointer_button(&mut f.comp.state, right, true, 12);
    assert!(f.manager.grab_active());
    f.manager
        .pointer_button(&mut f.comp.state, right, false, 13);
    assert!(!f.manager.grab_active());
    f.manager
        .pointer_button(&mut f.comp.state, BTN_LEFT, false, 14);
    assert_eq!(f.manager.strip_floated(id_c), None);
    let clicked = vec![(right, true), (right, false)];
    assert_eq!(client_buttons(&mut f), [vec![], vec![], clicked]);
}

/// Dropped at a screen edge the window tiles there, as any floating move
/// does, and the preview says so.
#[test]
fn strip_move_right_click_keeps_edge_tiling() {
    let mut f = three_columns_on_b();
    let id_a = f.id_a;
    start_strip_drag(&mut f, id_a);
    held_right_click(&mut f);
    strip_drag_to(&mut f, (0.0, 400.0).into());
    let (_, half) = hint(&f).expect("a tile preview");
    strip_drag_drop(&mut f);
    assert_eq!(
        f.manager.window_layout(id_a),
        Some(WindowLayout::Tiled(TileSide::Left))
    );
    assert_eq!(f.manager.geometry(id_a), Some(half));
}

/// A window opened in scroll mode has no floating size yet: its client
/// picks one after the drop, which keeps the window where it was dropped.
#[test]
fn strip_move_right_click_drops_a_window_without_a_floating_size_in_place() {
    let mut f = three_columns_on_b();
    let (conn, mut queue, mut client) = connect(&mut f.comp);
    map_toplevel(&mut f.comp, &conn, &mut queue, &mut client, "delta");
    f.manager.reconcile(&mut f.comp.state);
    sync_client(&mut f.comp, &conn, &mut queue, &mut client);
    let delta = f.manager.model().focused().unwrap();
    let mut draw = |f: &mut ThreeFixture, size| {
        let surface = client.surface.as_ref().unwrap();
        attach_buffer(&client, &queue.handle(), surface, size);
        surface.commit();
        // Once more for the client's answer to a configure.
        for _ in 0..2 {
            sync_client(&mut f.comp, &conn, &mut queue, &mut client);
            f.manager.reconcile(&mut f.comp.state);
        }
    };
    let column = f.manager.geometry(delta).unwrap().size;
    draw(&mut f, (column.w, column.h));
    let pos = start_strip_drag(&mut f, delta);
    held_right_click(&mut f);
    let at = pos + Point::from((-200.0, 120.0));
    strip_drag_to(&mut f, at);
    strip_drag_drop(&mut f);
    f.manager.reconcile(&mut f.comp.state);
    draw(&mut f, (300, 200));
    let placed = f.manager.geometry(delta).unwrap();
    assert_eq!((placed.size.w, placed.size.h), (300, 200));
    let across = 60 * 300 / column.w;
    assert!((placed.loc.x - (at.x as i32 - across)).abs() <= 1);
    assert_eq!(placed.loc.y, at.y as i32 - 25);
}

/// The overview and the window list the switcher gets hold a window of the
/// floating layer, and choosing it there focuses it.
#[test]
fn scroll_floating_window_is_in_the_overview_and_the_window_list() {
    let mut f = three_columns_on_b();
    let id_b = f.id_b;
    chord3(&mut f, &FLOAT_CHORD);
    f.manager.focus(&mut f.comp.state, Some(f.id_a));
    let overview = f.manager.overview_windows();
    let shown = overview.iter().find(|window| window.id == id_b).unwrap();
    assert_eq!(Some(shown.geometry), f.manager.geometry(id_b));
    let listed = f.manager.model().windows().find(|w| w.id == id_b).unwrap();
    assert!(!listed.skip_taskbar);
    assert!(f.manager.focus(&mut f.comp.state, Some(id_b)));
    assert_eq!(f.manager.model().focused(), Some(id_b));
}
