//! #1288: a click on the already-focused text field after a wl-clipboard
//! focus round trip must not take text-input focus away.
//!
//! wl-clipboard reads the selection without data-control by mapping a
//! small toplevel that takes keyboard focus, then unmapping it. Focus
//! returns to the editor. A click on the editor's still-focused entry
//! must then leave keyboard and text-input focus where they are: a
//! spurious `leave`/`enter` pair clears the text input's enabled state
//! (text-input-v3), and WebKit does not re-enable it for a click on a
//! field it considers focused, so typed keys were lost.

use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;

use tuna_compositor::windows::{ManagerInput, WindowManager};
use tuna_compositor::TestCompositor;
use wayland_client::{
    protocol::{
        wl_buffer::WlBuffer,
        wl_compositor::WlCompositor,
        wl_keyboard::{self, WlKeyboard},
        wl_pointer::WlPointer,
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
    },
    Connection, Dispatch, EventQueue, QueueHandle,
};
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::ZwpTextInputManagerV3,
    zwp_text_input_v3::{self, ZwpTextInputV3},
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::XdgToplevel,
    xdg_wm_base::{self, XdgWmBase},
};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
    zwp_input_method_v2::{self, ZwpInputMethodV2},
};

const ROUNDS: usize = 20;
const BTN_LEFT: u32 = 0x110;

#[derive(Default)]
struct Client {
    compositor: Option<WlCompositor>,
    seat: Option<WlSeat>,
    wm: Option<XdgWmBase>,
    shm: Option<WlShm>,
    text_input_manager: Option<ZwpTextInputManagerV3>,
    input_method_manager: Option<ZwpInputMethodManagerV2>,
    /// input-method: activations, deactivations, `done` count.
    ime_activates: usize,
    ime_deactivates: usize,
    ime_active: bool,
    ime_done: u32,
    keyboard_enters: usize,
    log: Vec<String>,
    keyboard_leaves: usize,
    text_enters: usize,
    text_leaves: usize,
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
                "wl_seat" => state.seat = Some(registry.bind(name, 7, qh, ())),
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => state.wm = Some(registry.bind(name, 1, qh, ())),
                "zwp_input_method_manager_v2" => {
                    state.input_method_manager = Some(registry.bind(name, 1, qh, ()))
                }
                "zwp_text_input_manager_v3" => {
                    state.text_input_manager = Some(registry.bind(name, 1, qh, ()))
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<WlSeat, ()> for Client {
    fn event(
        _: &mut Self,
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
            if caps.contains(wl_seat::Capability::Pointer) {
                seat.get_pointer(qh, ());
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
        match event {
            wl_keyboard::Event::Enter { .. } => {
                state.keyboard_enters += 1;
                state.log.push("kbd-enter".into());
            }
            wl_keyboard::Event::Leave { .. } => {
                state.keyboard_leaves += 1;
                state.log.push("kbd-leave".into());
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
                state.text_enters += 1;
                state.log.push("ti-enter".into());
                text_input.enable();
                text_input.commit();
            }
            zwp_text_input_v3::Event::Leave { .. } => {
                state.text_leaves += 1;
                state.log.push("ti-leave".into());
            }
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
            zwp_input_method_v2::Event::Activate => {
                state.ime_activates += 1;
                state.ime_active = true;
            }
            zwp_input_method_v2::Event::Deactivate => {
                state.ime_deactivates += 1;
                state.ime_active = false;
            }
            zwp_input_method_v2::Event::Done => state.ime_done += 1,
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(Client: ignore ZwpInputMethodManagerV2);
wayland_client::delegate_noop!(Client: ignore WlCompositor);
wayland_client::delegate_noop!(Client: ignore WlSurface);
wayland_client::delegate_noop!(Client: ignore WlPointer);
wayland_client::delegate_noop!(Client: ignore WlShm);
wayland_client::delegate_noop!(Client: ignore WlShmPool);
wayland_client::delegate_noop!(Client: ignore WlBuffer);
wayland_client::delegate_noop!(Client: ignore XdgToplevel);
wayland_client::delegate_noop!(Client: ignore ZwpTextInputManagerV3);

struct Peer {
    _conn: Connection,
    _registry: WlRegistry,
    queue: EventQueue<Client>,
    client: Client,
}

fn connect(comp: &mut TestCompositor) -> Peer {
    connect_with(comp, TestCompositor::add_client)
}

/// The server-owned IBus bridge's connection: the input method.
fn connect_ime_bridge(comp: &mut TestCompositor) -> Peer {
    connect_with(comp, TestCompositor::add_ime_bridge_client)
}

fn connect_with(
    comp: &mut TestCompositor,
    admit: fn(&mut TestCompositor, UnixStream) -> wayland_server::Client,
) -> Peer {
    let (server, stream) = UnixStream::pair().unwrap();
    admit(comp, server);
    let conn = Connection::from_socket(stream).unwrap();
    let queue = conn.new_event_queue();
    let registry = conn.display().get_registry(&queue.handle(), ());
    Peer {
        _conn: conn,
        _registry: registry,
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

/// A toplevel titled `title`, shown with a `w`×`h` buffer.
fn shown_window(
    comp: &mut TestCompositor,
    manager: &mut WindowManager,
    peer: &mut Peer,
    title: &str,
    (w, h): (i32, i32),
) -> (WlSurface, XdgSurface, XdgToplevel) {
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
    toplevel.set_title(title.into());
    surface.commit();
    pump(comp, manager, &mut [peer]);
    let stride = w * 4;
    let file = tempfile::tempfile().unwrap();
    file.set_len((stride * h) as u64).unwrap();
    let pool = peer
        .client
        .shm
        .as_ref()
        .unwrap()
        .create_pool(file.as_fd(), stride * h, &qh, ());
    let buffer = pool.create_buffer(0, w, h, stride, wl_shm::Format::Argb8888, &qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.damage_buffer(0, 0, w, h);
    surface.commit();
    pool.destroy();
    pump(comp, manager, &mut [peer]);
    (surface, xdg, toplevel)
}

fn id_of(manager: &WindowManager, title: &str) -> u64 {
    manager
        .model()
        .windows()
        .find(|w| w.title == title)
        .map(|w| w.id)
        .expect("window mapped")
}

/// One wl-clipboard read: a 1×1 toplevel maps (and takes focus), then
/// its client destroys it.
fn clipboard_round_trip(
    comp: &mut TestCompositor,
    manager: &mut WindowManager,
    editor: &mut Peer,
    ime: &mut Peer,
) {
    let mut paste = connect(comp);
    pump(comp, manager, &mut [editor, ime, &mut paste]);
    let leaves = editor.client.text_leaves;
    let (surface, xdg, toplevel) = shown_window(comp, manager, &mut paste, "wl-clipboard", (1, 1));
    pump(comp, manager, &mut [editor, ime, &mut paste]);
    assert_eq!(
        manager.model().focused(),
        Some(id_of(manager, "wl-clipboard")),
        "the clipboard toplevel takes focus"
    );
    assert_eq!(
        editor.client.text_leaves,
        leaves + 1,
        "the editor's text input was left"
    );
    toplevel.destroy();
    xdg.destroy();
    surface.destroy();
    pump(comp, manager, &mut [editor, ime, &mut paste]);
}

#[test]
fn a_click_on_the_focused_field_after_a_clipboard_round_trip_keeps_text_input_focus() {
    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let mut manager = comp.window_manager();
    let mut editor = connect(&mut comp);
    let mut ime = connect_ime_bridge(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut editor, &mut ime]);

    // The IBus bridge's input method binds first, as in the session.
    let _input_method = ime
        .client
        .input_method_manager
        .as_ref()
        .expect("input-method-v2 offered to the bridge")
        .get_input_method(ime.client.seat.as_ref().unwrap(), &ime.queue.handle(), ());
    pump(&mut comp, &mut manager, &mut [&mut editor, &mut ime]);
    let qh = editor.queue.handle();
    let text_input = editor
        .client
        .text_input_manager
        .as_ref()
        .expect("text-input-v3 advertised")
        .get_text_input(editor.client.seat.as_ref().unwrap(), &qh, ());
    let (_surface, _xdg, _toplevel) =
        shown_window(&mut comp, &mut manager, &mut editor, "editor", (400, 300));
    pump(&mut comp, &mut manager, &mut [&mut editor, &mut ime]);
    let id = id_of(&manager, "editor");
    assert_eq!(
        manager.model().focused(),
        Some(id),
        "the editor is focused on map"
    );
    assert!(
        editor.client.text_enters >= 1,
        "text input entered the editor"
    );
    assert!(ime.client.ime_active, "the bridge's input method is active");

    // `wl-paste --list-types` then `wl-paste`, twice each as in #1288.
    for _ in 0..4 {
        clipboard_round_trip(&mut comp, &mut manager, &mut editor, &mut ime);
    }
    assert_eq!(
        manager.model().focused(),
        Some(id),
        "focus returned to the editor after the clipboard reads"
    );
    assert_eq!(
        editor.client.text_enters,
        editor.client.text_leaves + 1,
        "the editor's text input ends entered after the round trips: {:?}",
        editor.client.log
    );
    assert!(ime.client.ime_active, "the input method is active again");

    let keyboard = (editor.client.keyboard_enters, editor.client.keyboard_leaves);
    let text = (editor.client.text_enters, editor.client.text_leaves);
    let ime_events = (ime.client.ime_activates, ime.client.ime_deactivates);
    let geometry = manager.geometry(id).expect("editor managed");
    let pos = (
        f64::from(geometry.loc.x + geometry.size.w / 2),
        f64::from(geometry.loc.y + geometry.size.h / 2),
    );
    manager.on_input(
        &mut comp.state,
        ManagerInput::Motion {
            pos: pos.into(),
            time: 100,
        },
    );
    pump(&mut comp, &mut manager, &mut [&mut editor, &mut ime]);
    for pressed in [true, false] {
        manager.on_input(
            &mut comp.state,
            ManagerInput::Button {
                button: BTN_LEFT,
                pressed,
                time: 101,
            },
        );
        pump(&mut comp, &mut manager, &mut [&mut editor, &mut ime]);
    }
    // The click moves the caret: the toolkit commits its new state.
    text_input.set_cursor_rectangle(10, 10, 1, 16);
    text_input.commit();
    pump(&mut comp, &mut manager, &mut [&mut editor, &mut ime]);

    assert_eq!(manager.model().focused(), Some(id));
    assert_eq!(
        (editor.client.keyboard_enters, editor.client.keyboard_leaves),
        keyboard,
        "a click on the focused editor sent wl_keyboard leave/enter"
    );
    assert_eq!(
        (editor.client.text_enters, editor.client.text_leaves),
        text,
        "a click on the focused editor sent text-input leave/enter"
    );
    assert_eq!(
        (ime.client.ime_activates, ime.client.ime_deactivates),
        ime_events,
        "a click on the focused editor deactivated the input method"
    );
    assert!(ime.client.ime_active, "the input method stays active");
}

/// The IBus bridge binds (or rebinds after a restart) while a text field
/// already holds focus. Text-input `enter` was announced on focus
/// (#349), and the field's `enable` was discarded with no input method
/// running, so the field must be told to enable anew: a balanced
/// `leave` and `enter`, never a second `enter` without a `leave`
/// (text-input-v3). The new input method then activates.
#[test]
fn an_input_method_binding_late_reenters_the_focused_field_without_a_duplicate_enter() {
    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let mut manager = comp.window_manager();
    let mut editor = connect(&mut comp);
    let mut ime = connect_ime_bridge(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut editor, &mut ime]);
    let qh = editor.queue.handle();
    let _text_input = editor
        .client
        .text_input_manager
        .as_ref()
        .expect("text-input-v3 advertised")
        .get_text_input(editor.client.seat.as_ref().unwrap(), &qh, ());
    let (_surface, _xdg, _toplevel) =
        shown_window(&mut comp, &mut manager, &mut editor, "editor", (400, 300));
    pump(&mut comp, &mut manager, &mut [&mut editor, &mut ime]);
    assert_eq!(editor.client.log, ["kbd-enter", "ti-enter"]);

    let _input_method = ime
        .client
        .input_method_manager
        .as_ref()
        .expect("input-method-v2 offered to the bridge")
        .get_input_method(ime.client.seat.as_ref().unwrap(), &ime.queue.handle(), ());
    pump(&mut comp, &mut manager, &mut [&mut editor, &mut ime]);
    assert_eq!(
        editor.client.log,
        ["kbd-enter", "ti-enter", "ti-leave", "ti-enter"],
        "the late input method re-entered the field with a balanced leave"
    );
    assert!(ime.client.ime_active, "the late input method activated");
}
