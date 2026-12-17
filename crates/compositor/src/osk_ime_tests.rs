//! Actual Wayland consumers for private admission, fallback order, epochs and
//! the lock boundary for keys the bridge hands back.
use crate::{ClientState, TestCompositor};
use std::{os::unix::net::UnixStream, sync::Arc};
use wayland_client::{
    protocol::{
        wl_compositor::WlCompositor,
        wl_keyboard::{self, WlKeyboard},
        wl_registry::{self, WlRegistry},
        wl_seat::WlSeat,
        wl_surface::WlSurface,
    },
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_protocols::{
    wp::text_input::zv3::client::{
        zwp_text_input_manager_v3::ZwpTextInputManagerV3,
        zwp_text_input_v3::{self, ZwpTextInputV3},
    },
    xdg::shell::client::{
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::XdgToplevel,
        xdg_wm_base::{self, XdgWmBase},
    },
};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_keyboard_grab_v2::{self, ZwpInputMethodKeyboardGrabV2},
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
    zwp_input_method_v2::{self, ZwpInputMethodV2},
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};

#[allow(dead_code, unused_imports, non_camel_case_types, clippy::all)]
mod protocol {
    use wayland_client;
    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("protocols/tuna-osk-input-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("protocols/tuna-osk-input-v1.xml");
}
use protocol::tuna_osk_input_v1::TunaOskInputV1;
#[derive(Debug, PartialEq)]
enum Input {
    Key(u32, bool),
    Commit(String),
}
#[derive(Default)]
struct Client {
    global: Option<u32>,
    compositor: Option<WlCompositor>,
    seat: Option<WlSeat>,
    wm: Option<XdgWmBase>,
    text_manager: Option<ZwpTextInputManagerV3>,
    im_manager: Option<ZwpInputMethodManagerV2>,
    serial: u32,
    input: Vec<Input>,
    grab_keys: usize,
    vk_manager: Option<ZwpVirtualKeyboardManagerV1>,
    /// Grabbed keys not yet handed back: (evdev key, time, pressed).
    grabbed: Vec<(u32, u32, bool)>,
    /// text-input-v3 `delete_surrounding_text` byte lengths.
    deletes: Vec<(u32, u32)>,
    /// text-input-v3 `done` serials.
    dones: Vec<u32>,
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
                "tuna_osk_input_v1" => state.global = Some(name),
                "wl_compositor" => state.compositor = Some(registry.bind(name, 4, qh, ())),
                "wl_seat" => {
                    let seat: WlSeat = registry.bind(name, 7, qh, ());
                    seat.get_keyboard(qh, ());
                    state.seat = Some(seat);
                }
                "xdg_wm_base" => state.wm = Some(registry.bind(name, 1, qh, ())),
                "zwp_text_input_manager_v3" => {
                    state.text_manager = Some(registry.bind(name, 1, qh, ()))
                }
                "zwp_input_method_manager_v2" => {
                    state.im_manager = Some(registry.bind(name, 1, qh, ()))
                }
                "zwp_virtual_keyboard_manager_v1" => {
                    state.vk_manager = Some(registry.bind(name, 1, qh, ()))
                }
                _ => {}
            }
        }
    }
}
impl Dispatch<WlKeyboard, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Key {
            key,
            state: pressed,
            ..
        } = event
        {
            state.input.push(Input::Key(
                key,
                matches!(
                    pressed,
                    wayland_client::WEnum::Value(wl_keyboard::KeyState::Pressed)
                ),
            ));
        }
    }
}
impl Dispatch<ZwpTextInputV3, ()> for Client {
    fn event(
        state: &mut Self,
        text: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { .. } => {
                text.enable();
                text.commit();
            }
            zwp_text_input_v3::Event::CommitString { text: Some(text) } => {
                state.input.push(Input::Commit(text))
            }
            zwp_text_input_v3::Event::DeleteSurroundingText {
                before_length,
                after_length,
            } => state.deletes.push((before_length, after_length)),
            zwp_text_input_v3::Event::Done { serial } => state.dones.push(serial),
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
        if let zwp_input_method_v2::Event::Done = event {
            state.serial = state.serial.wrapping_add(1);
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
        if let zwp_input_method_keyboard_grab_v2::Event::Key {
            time,
            key,
            state: pressed,
            ..
        } = event
        {
            state.grab_keys += 1;
            state.grabbed.push((
                key,
                time,
                matches!(
                    pressed,
                    wayland_client::WEnum::Value(wl_keyboard::KeyState::Pressed)
                ),
            ));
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
wayland_client::delegate_noop!(Client: ignore TunaOskInputV1);
wayland_client::delegate_noop!(Client: ignore WlCompositor);
wayland_client::delegate_noop!(Client: ignore WlSeat);
wayland_client::delegate_noop!(Client: ignore WlSurface);
wayland_client::delegate_noop!(Client: ignore XdgToplevel);
wayland_client::delegate_noop!(Client: ignore ZwpTextInputManagerV3);
wayland_client::delegate_noop!(Client: ignore ZwpInputMethodManagerV2);
wayland_client::delegate_noop!(Client: ignore ZwpVirtualKeyboardManagerV1);
wayland_client::delegate_noop!(Client: ignore ZwpVirtualKeyboardV1);
struct Peer {
    queue: EventQueue<Client>,
    state: Client,
    registry: WlRegistry,
    client: smithay::reexports::wayland_server::Client,
}
fn connect(comp: &mut TestCompositor, trusted: bool) -> Peer {
    connect_as(
        comp,
        if trusted {
            ClientState::ime_bridge()
        } else {
            ClientState::default()
        },
    )
}
/// A peer whose connection carries exactly `data`.
fn connect_as(comp: &mut TestCompositor, data: ClientState) -> Peer {
    let (server, stream) = UnixStream::pair().unwrap();
    let client = comp
        .display
        .handle()
        .insert_client(server, Arc::new(data))
        .unwrap();
    let conn = Connection::from_socket(stream).unwrap();
    let queue = conn.new_event_queue();
    let registry = conn.display().get_registry(&queue.handle(), ());
    Peer {
        queue,
        state: Client::default(),
        registry,
        client,
    }
}
fn pump(comp: &mut TestCompositor, peer: &mut Peer) -> Result<(), String> {
    peer.queue.flush().map_err(|e| e.to_string())?;
    comp.pump();
    if let Some(read) = peer.queue.prepare_read() {
        read.read().map_err(|e| e.to_string())?;
    }
    peer.queue
        .dispatch_pending(&mut peer.state)
        .map(|_| ())
        .map_err(|e| e.to_string())
}
fn settle(
    comp: &mut TestCompositor,
    manager: &mut crate::windows::WindowManager,
    app: &mut Peer,
    bridge: &mut Peer,
) {
    for _ in 0..20 {
        pump(comp, app).unwrap();
        manager.reconcile(&mut comp.state);
        pump(comp, bridge).unwrap();
    }
}
#[test]
fn virtual_text_is_private_even_when_an_ordinary_client_guesses_the_global() {
    let mut comp = TestCompositor::new();
    let mut bridge = connect(&mut comp, true);
    let mut app = connect(&mut comp, false);
    pump(&mut comp, &mut bridge).unwrap();
    pump(&mut comp, &mut app).unwrap();
    let global = bridge
        .state
        .global
        .expect("supervised bridge sees virtual input");
    assert!(
        app.state.global.is_none(),
        "ordinary apps must not discover virtual input"
    );
    let _forged: TunaOskInputV1 = app.registry.bind(global, 1, &app.queue.handle(), ());
    assert!(
        pump(&mut comp, &mut app).is_err(),
        "guessing the name must not grant admission"
    );
}
#[test]
fn virtual_text_is_refused_inside_a_security_context_whatever_the_bridge_flag() {
    let mut comp = TestCompositor::new();
    let mut bridge = connect(&mut comp, true);
    pump(&mut comp, &mut bridge).unwrap();
    let global = bridge
        .state
        .global
        .expect("supervised bridge sees virtual input");
    // No listener admission sets the bridge flag
    // (`ClientState::security_context`); the filter must refuse a client
    // inside a context even if one did (#1046).
    let (creator, _creator_end) = UnixStream::pair().unwrap();
    let creator = comp
        .display
        .handle()
        .insert_client(creator, Arc::new(ClientState::default()))
        .unwrap();
    let mut sandboxed = connect_as(
        &mut comp,
        ClientState {
            ime_bridge: true,
            security_context: Some(smithay::wayland::security_context::SecurityContext {
                sandbox_engine: Some("org.flatpak".into()),
                app_id: Some("org.example.Sandboxed".into()),
                instance_id: None,
                creator_client_id: creator.id(),
            }),
            ..ClientState::default()
        },
    );
    pump(&mut comp, &mut sandboxed).unwrap();
    assert!(
        sandboxed.state.global.is_none(),
        "a client inside a security context must not discover virtual input"
    );
    let _forged: TunaOskInputV1 = sandboxed
        .registry
        .bind(global, 1, &sandboxed.queue.handle(), ());
    assert!(
        pump(&mut comp, &mut sandboxed).is_err(),
        "the bridge flag must not admit a client inside a security context"
    );
}
#[test]
fn virtual_fallback_requests_stay_ordered_once_and_cannot_cross_focus_or_lock() {
    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let mut manager = comp.window_manager();
    let mut bridge = connect(&mut comp, true);
    let mut app = connect(&mut comp, false);
    settle(&mut comp, &mut manager, &mut app, &mut bridge);
    let qh = bridge.queue.handle();
    let osk: TunaOskInputV1 = bridge
        .registry
        .bind(bridge.state.global.unwrap(), 1, &qh, ());
    let im = bridge.state.im_manager.as_ref().unwrap().get_input_method(
        bridge.state.seat.as_ref().unwrap(),
        &qh,
        (),
    );
    let qh = app.queue.handle();
    let _text = app.state.text_manager.as_ref().unwrap().get_text_input(
        app.state.seat.as_ref().unwrap(),
        &qh,
        (),
    );
    let surface = app
        .state
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let xdg = app
        .state
        .wm
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, ());
    let _top = xdg.get_toplevel(&qh, ());
    surface.commit();
    settle(&mut comp, &mut manager, &mut app, &mut bridge);
    let _grab = im.grab_keyboard(&bridge.queue.handle(), ());
    settle(&mut comp, &mut manager, &mut app, &mut bridge);
    let epoch = bridge.state.serial;
    assert!(epoch > 0);
    app.state.input.clear();
    // These are the production boundary requests for a declined/error key,
    // a consumed key's commit, then another fallback. No echo/test engine.
    osk.unhandled(epoch, u32::from('x'));
    im.commit_string("你".into());
    im.commit(epoch);
    osk.unhandled(epoch, u32::from('y'));
    settle(&mut comp, &mut manager, &mut app, &mut bridge);
    assert_eq!(
        app.state.input,
        vec![
            Input::Key(45, true),
            Input::Key(45, false),
            Input::Commit("你".into()),
            Input::Key(21, true),
            Input::Key(21, false)
        ]
    );
    assert_eq!(
        bridge.state.grab_keys, 0,
        "fallback must not recurse into IBus"
    );
    app.state.input.clear();
    // The original grab must still receive subsequent physical keys.
    manager.keyboard_key(&mut comp.state, 30, true, 1);
    manager.keyboard_key(&mut comp.state, 30, false, 2);
    settle(&mut comp, &mut manager, &mut app, &mut bridge);
    assert_eq!(
        bridge.state.grab_keys, 2,
        "fallback must restore the IM grab"
    );
    assert!(
        app.state.input.is_empty(),
        "physical keys still belong to the IM grab"
    );
    comp.state.set_shortcut_inhibition_locked(true);
    osk.unhandled(epoch, u32::from('z'));
    settle(&mut comp, &mut manager, &mut app, &mut bridge);
    assert!(
        app.state.input.is_empty(),
        "locked fallback must not type into the session"
    );
    comp.state.set_shortcut_inhibition_locked(false);
    let keyboard = comp.state.seat.get_keyboard().unwrap();
    keyboard.set_focus(
        &mut comp.state,
        None,
        smithay::utils::SERIAL_COUNTER.next_serial(),
    );
    osk.unhandled(epoch, u32::from('z'));
    im.commit_string("stale".into());
    im.commit(epoch);
    settle(&mut comp, &mut manager, &mut app, &mut bridge);
    assert!(
        app.state.input.is_empty(),
        "retired focus must reject raw and committed text"
    );
}

/// The supervised bridge holding the seat's input-method keyboard grab and
/// its virtual keyboard, as `tuna-ibus-bridge` does for the whole session.
struct Bridged {
    comp: TestCompositor,
    manager: crate::windows::WindowManager,
    bridge: Peer,
    vk: ZwpVirtualKeyboardV1,
    _im: ZwpInputMethodV2,
    _grab: ZwpInputMethodKeyboardGrabV2,
}
type ServerSurface = smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
fn settle_all(b: &mut Bridged, peers: &mut [&mut Peer]) {
    for _ in 0..20 {
        for peer in peers.iter_mut() {
            pump(&mut b.comp, peer).unwrap();
        }
        b.manager.reconcile(&mut b.comp.state);
        pump(&mut b.comp, &mut b.bridge).unwrap();
    }
}
fn bridged() -> Bridged {
    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let manager = comp.window_manager();
    let mut bridge = connect(&mut comp, true);
    pump(&mut comp, &mut bridge).unwrap();
    pump(&mut comp, &mut bridge).unwrap();
    let qh = bridge.queue.handle();
    let seat = bridge.state.seat.clone().unwrap();
    let im = bridge
        .state
        .im_manager
        .as_ref()
        .unwrap()
        .get_input_method(&seat, &qh, ());
    let grab = im.grab_keyboard(&qh, ());
    let vk = bridge
        .state
        .vk_manager
        .as_ref()
        .expect("supervised bridge sees the virtual keyboard")
        .create_virtual_keyboard(&seat, &qh, ());
    let mut b = Bridged {
        comp,
        manager,
        bridge,
        vk,
        _im: im,
        _grab: grab,
    };
    settle_all(&mut b, &mut []);
    b
}
/// An ordinary mapped toplevel; returns its server-side surface.
fn toplevel(b: &mut Bridged, peer: &mut Peer) -> ServerSurface {
    settle_all(b, &mut [&mut *peer]);
    let qh = peer.queue.handle();
    let surface = peer
        .state
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let xdg = peer
        .state
        .wm
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, ());
    xdg.get_toplevel(&qh, ());
    surface.commit();
    settle_all(b, &mut [&mut *peer]);
    peer.client
        .object_from_protocol_id(&b.comp.display.handle(), surface.id().protocol_id())
        .unwrap()
}
fn focus(b: &mut Bridged, surface: &ServerSurface) {
    let keyboard = b.comp.state.seat.get_keyboard().unwrap();
    keyboard.set_focus(
        &mut b.comp.state,
        Some(surface.clone()),
        smithay::utils::SERIAL_COUNTER.next_serial(),
    );
}
/// The bridge declines every grabbed key it has read, in order, with the
/// time it received, as `tuna-ibus-bridge` does when IBus passes a key.
fn hand_back(b: &mut Bridged) {
    for (key, time, pressed) in std::mem::take(&mut b.bridge.state.grabbed) {
        b.vk.key(time, key, u32::from(pressed));
    }
}
fn lock(b: &mut Bridged, surface: &ServerSurface) {
    b.comp.state.set_shortcut_inhibition_locked(true);
    b.manager.hold_lock_focus(&mut b.comp.state, Some(surface));
}
fn locked_key(b: &mut Bridged, surface: &ServerSurface, keycode: u32, pressed: bool, time: u32) {
    b.manager.lock_input(
        &mut b.comp.state,
        surface,
        crate::windows::ManagerInput::Key {
            keycode,
            pressed,
            time,
        },
    );
}
/// `release_lock`'s order: the hub flag, then the session handoff.
fn unlock(b: &mut Bridged) {
    b.comp.state.set_shortcut_inhibition_locked(false);
    b.manager.unlock_input(&mut b.comp.state);
}
const ENTER: u32 = 28;
const F9: u32 = 67;
/// t, u, n, a.
const PASSWORD: [u32; 4] = [20, 22, 49, 30];

#[test]
fn lock_screen_keys_handed_back_after_unlock_never_reach_the_session() {
    // marlin-vm V-ORCA-ACTIVATION, run 46261125907 attempt 1: PAM granted
    // 82 ms after the Return press, just after QMP's 80 ms Enter release
    // was routed to the lock screen. The bridge handed that release back
    // once the session client had the keyboard again.
    let mut b = bridged();
    let mut shield = connect(&mut b.comp, false);
    let mut app = connect(&mut b.comp, false);
    let shield_surface = toplevel(&mut b, &mut shield);
    toplevel(&mut b, &mut app);
    lock(&mut b, &shield_surface);
    settle_all(&mut b, &mut [&mut shield, &mut app]);
    app.state.input.clear();
    let mut time = 10;
    for key in [ENTER].into_iter().chain(PASSWORD) {
        for pressed in [true, false] {
            locked_key(&mut b, &shield_surface, key, pressed, time);
            time += 1;
        }
    }
    locked_key(&mut b, &shield_surface, ENTER, true, time);
    settle_all(&mut b, &mut [&mut shield, &mut app]);
    hand_back(&mut b);
    settle_all(&mut b, &mut [&mut shield, &mut app]);
    let expected: Vec<_> = [ENTER]
        .into_iter()
        .chain(PASSWORD)
        .flat_map(|key| [Input::Key(key, true), Input::Key(key, false)])
        .chain([Input::Key(ENTER, true)])
        .collect();
    assert_eq!(
        shield.state.input, expected,
        "the lock screen hears its keys"
    );
    // The release reaches the bridge while locked; PAM grants before the
    // bridge hands it back.
    locked_key(&mut b, &shield_surface, ENTER, false, time + 1);
    settle_all(&mut b, &mut [&mut shield, &mut app]);
    unlock(&mut b);
    hand_back(&mut b);
    settle_all(&mut b, &mut [&mut shield, &mut app]);
    assert!(
        app.state.input.is_empty(),
        "a lock-screen key reached the session client: {:?}",
        app.state.input
    );
    assert_eq!(shield.state.input, expected);
    // A fresh session key still round-trips to the session client.
    b.manager
        .keyboard_key(&mut b.comp.state, F9, true, time + 10);
    b.manager
        .keyboard_key(&mut b.comp.state, F9, false, time + 11);
    settle_all(&mut b, &mut [&mut shield, &mut app]);
    hand_back(&mut b);
    settle_all(&mut b, &mut [&mut shield, &mut app]);
    assert_eq!(
        app.state.input,
        [Input::Key(F9, true), Input::Key(F9, false)]
    );
}

#[test]
fn password_in_flight_at_an_unlock_without_enter_never_reaches_the_session() {
    // Fingerprint or `loginctl unlock-session` ends the lock while the
    // bridge (IBus round trip) still holds typed password characters.
    let mut b = bridged();
    let mut shield = connect(&mut b.comp, false);
    let mut app = connect(&mut b.comp, false);
    let shield_surface = toplevel(&mut b, &mut shield);
    toplevel(&mut b, &mut app);
    lock(&mut b, &shield_surface);
    settle_all(&mut b, &mut [&mut shield, &mut app]);
    app.state.input.clear();
    let mut time = 10;
    for key in PASSWORD {
        for pressed in [true, false] {
            locked_key(&mut b, &shield_surface, key, pressed, time);
            time += 1;
        }
    }
    settle_all(&mut b, &mut [&mut shield, &mut app]);
    assert_eq!(
        b.bridge.state.grabbed.len(),
        8,
        "the bridge holds the password"
    );
    unlock(&mut b);
    hand_back(&mut b);
    // IBus's own ForwardKeyEvent: stamped with the last lock key's time by
    // the bridge, or untimed from an older bridge.
    b.vk.key(time - 1, 45, 1);
    b.vk.key(time - 1, 45, 0);
    b.vk.key(0, 45, 1);
    b.vk.key(0, 45, 0);
    settle_all(&mut b, &mut [&mut shield, &mut app]);
    assert!(
        app.state.input.is_empty(),
        "password keys reached the session client: {:?}",
        app.state.input
    );
    assert!(shield.state.input.is_empty());
    // Once a session key has come back, nothing from the lock is in flight:
    // IBus's untimed forwards reach the focus again, as in Mutter.
    b.manager
        .keyboard_key(&mut b.comp.state, F9, true, time + 10);
    settle_all(&mut b, &mut [&mut shield, &mut app]);
    hand_back(&mut b);
    b.vk.key(0, 45, 1);
    settle_all(&mut b, &mut [&mut shield, &mut app]);
    assert_eq!(
        app.state.input,
        [Input::Key(F9, true), Input::Key(45, true)]
    );
}

#[test]
fn session_keys_handed_back_after_lock_never_reach_the_lock_screen() {
    let mut b = bridged();
    let mut shield = connect(&mut b.comp, false);
    let mut app = connect(&mut b.comp, false);
    let shield_surface = toplevel(&mut b, &mut shield);
    let app_surface = toplevel(&mut b, &mut app);
    focus(&mut b, &app_surface);
    settle_all(&mut b, &mut [&mut shield, &mut app]);
    b.manager.keyboard_key(&mut b.comp.state, 30, true, 10);
    b.manager.keyboard_key(&mut b.comp.state, 30, false, 11);
    settle_all(&mut b, &mut [&mut shield, &mut app]);
    lock(&mut b, &shield_surface);
    hand_back(&mut b);
    settle_all(&mut b, &mut [&mut shield, &mut app]);
    assert!(
        shield.state.input.is_empty(),
        "a session key typed into the lock screen: {:?}",
        shield.state.input
    );
    assert!(app.state.input.is_empty());
    locked_key(&mut b, &shield_surface, 22, true, 12);
    settle_all(&mut b, &mut [&mut shield, &mut app]);
    hand_back(&mut b);
    settle_all(&mut b, &mut [&mut shield, &mut app]);
    assert_eq!(shield.state.input, [Input::Key(22, true)]);
}

#[test]
fn an_ordinary_focus_change_hands_the_key_to_the_current_focus_as_mutter() {
    // Mutter 51 re-injects a key IBus declined (clutter-input-method.c
    // `clutter_input_method_notify_key_event` -> `clutter_event_put`), and
    // `meta_wayland_keyboard_broadcast_key` sends it to the focus current
    // when it is processed again.
    let mut b = bridged();
    let mut first = connect(&mut b.comp, false);
    let mut second = connect(&mut b.comp, false);
    let first_surface = toplevel(&mut b, &mut first);
    let second_surface = toplevel(&mut b, &mut second);
    focus(&mut b, &first_surface);
    settle_all(&mut b, &mut [&mut first, &mut second]);
    b.manager.keyboard_key(&mut b.comp.state, 30, true, 10);
    settle_all(&mut b, &mut [&mut first, &mut second]);
    focus(&mut b, &second_surface);
    hand_back(&mut b);
    settle_all(&mut b, &mut [&mut first, &mut second]);
    assert!(first.state.input.is_empty());
    assert_eq!(second.state.input, [Input::Key(30, true)]);
}

/// GNOME 51's surrounding-text features (#1201) against a real
/// text-input-v3 client and the supervised input method: the Shift
/// decision follows the committed text and cursor, the held delete reads
/// the same text and reaches the client as `delete_surrounding_text`, and
/// preedit from the input method sends it back to a held BackSpace.
#[test]
fn surrounding_text_drives_auto_shift_and_delete_inside_the_compositor() {
    use crate::osk_text::{DeleteLoop, DeleteOp};
    use zwp_text_input_v3::{ContentHint, ContentPurpose};
    let mut b = bridged();
    let mut app = connect(&mut b.comp, false);
    let surface = toplevel(&mut b, &mut app);
    let qh = app.queue.handle();
    let text = app.state.text_manager.as_ref().unwrap().get_text_input(
        app.state.seat.as_ref().unwrap(),
        &qh,
        (),
    );
    focus(&mut b, &surface);
    settle_all(&mut b, &mut [&mut app]);
    let commit = |b: &mut Bridged, app: &mut Peer, value: &str, cursor: i32, hint, purpose| {
        text.set_content_type(hint, purpose);
        text.set_surrounding_text(value.into(), cursor, cursor);
        text.commit();
        settle_all(b, &mut [app]);
    };
    let shift = |b: &Bridged| {
        b.comp
            .state
            .protocols
            .text_inputs
            .auto_shift(Some(&surface))
    };
    let auto = ContentHint::AutoCapitalization;
    commit(&mut b, &mut app, "", 0, auto, ContentPurpose::Normal);
    assert_eq!(shift(&b), Some(true), "an empty field starts a sentence");
    let revision = b.comp.state.protocols.text_inputs.revision();
    commit(&mut b, &mut app, "Hi. To", 6, auto, ContentPurpose::Normal);
    assert_eq!(shift(&b), Some(false));
    // Moving the cursor back after the full stop shifts again.
    commit(&mut b, &mut app, "Hi. To", 4, auto, ContentPurpose::Normal);
    assert_eq!(shift(&b), Some(true));
    assert!(b.comp.state.protocols.text_inputs.revision() > revision);
    // Without the hint, or in a password field, nothing is decided.
    commit(
        &mut b,
        &mut app,
        "",
        0,
        ContentHint::None,
        ContentPurpose::Normal,
    );
    assert_eq!(shift(&b), None);
    commit(&mut b, &mut app, "", 0, auto, ContentPurpose::Password);
    assert_eq!(shift(&b), None);

    // The delete key: one character, as `delete_surrounding_text` and
    // `done` with the client's commit count.
    commit(&mut b, &mut app, "Hi. To", 6, auto, ContentPurpose::Normal);
    let inputs = &b.comp.state.protocols.text_inputs;
    let mut held = DeleteLoop::default();
    let op = held.toggle(
        true,
        std::time::Instant::now(),
        None,
        inputs.delete_field(Some(&surface)),
    );
    assert_eq!(
        op,
        Some(DeleteOp::DeleteSurrounding {
            before: 1,
            after: 0
        })
    );
    assert!(inputs.delete_surrounding(Some(&surface), 1, 0));
    assert_eq!(
        held.toggle(
            false,
            std::time::Instant::now(),
            None,
            inputs.delete_field(Some(&surface))
        ),
        None
    );
    app.state.dones.clear();
    settle_all(&mut b, &mut [&mut app]);
    assert_eq!(app.state.deletes, [(1, 0)]);
    assert_eq!(app.state.dones.len(), 1);

    // Preedit from the input method: GNOME holds BackSpace instead.
    let serial = b.bridge.state.serial;
    b._im.set_preedit_string("ni".into(), 2, 2);
    b._im.commit(serial);
    settle_all(&mut b, &mut [&mut app]);
    let inputs = &b.comp.state.protocols.text_inputs;
    assert!(inputs.preedit());
    assert_eq!(
        held.toggle(
            true,
            std::time::Instant::now(),
            None,
            inputs.delete_field(Some(&surface))
        ),
        Some(DeleteOp::PressBackspace)
    );
    assert_eq!(
        held.toggle(
            false,
            std::time::Instant::now(),
            None,
            inputs.delete_field(Some(&surface))
        ),
        Some(DeleteOp::ReleaseBackspace)
    );
    // A commit without preedit clears it.
    let serial = b.bridge.state.serial;
    b._im.commit(serial);
    settle_all(&mut b, &mut [&mut app]);
    assert!(!b.comp.state.protocols.text_inputs.preedit());
    // An ordinary client is no input method: its requests change nothing.
    let unfocused = b.comp.state.protocols.text_inputs.delete_field(None);
    assert!(unfocused.is_none());
}
