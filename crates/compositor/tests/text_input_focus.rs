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
//!
//! The first tests drive `WindowManager` directly. The last one runs the
//! actual nested runtime, with real host input (XTEST through Xvfb) and
//! this test binary as the IBus bridge the runtime supervises, to cover
//! the focus paths only `Runtime` has. It needs an X display and `xdotool`
//! (`TUNA_REQUIRE_TEXT_INPUT_RUNTIME=1` makes a missing one a failure).

use std::os::fd::AsFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use tuna_compositor::windows::{ManagerInput, WindowManager};
use tuna_compositor::TestCompositor;
use wayland_client::{
    protocol::{
        wl_buffer::WlBuffer,
        wl_compositor::WlCompositor,
        wl_keyboard::{self, WlKeyboard},
        wl_pointer::{self, WlPointer},
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
    },
    Connection, Dispatch, EventQueue, QueueHandle, WEnum,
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

include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/support/write_executable.rs"
));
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
    /// Presses delivered to this client.
    keys: usize,
    buttons: usize,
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
            wl_keyboard::Event::Key {
                state: WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            } => state.keys += 1,
            _ => {}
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
        if let wl_pointer::Event::Button {
            state: WEnum::Value(wl_pointer::ButtonState::Pressed),
            ..
        } = event
        {
            state.buttons += 1;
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

const RUNTIME_TEST: &str =
    "a_real_click_on_the_focused_field_after_clipboard_reads_keeps_focus_in_the_actual_runtime";
/// Set for the processes the compositor supervises: `shell` or `bridge`.
const ROLE: &str = "TUNA_TEXT_INPUT_FOCUS_ROLE";
const ROOT: &str = "TUNA_TEXT_INPUT_FOCUS_ROOT";
const SOCKET: &str = "tuna-text-input-focus";
const LIMIT: Duration = Duration::from_secs(10);
/// How long to listen for focus events that must not arrive.
const QUIET: Duration = Duration::from_millis(500);

/// A client of the runtime's own socket.
impl Peer {
    fn live(conn: Connection) -> Self {
        let queue = conn.new_event_queue();
        let registry = conn.display().get_registry(&queue.handle(), ());
        let mut peer = Self {
            _conn: conn,
            _registry: registry,
            queue,
            client: Client::default(),
        };
        // Globals, then the seat's capabilities.
        peer.roundtrip();
        peer.roundtrip();
        peer
    }

    fn roundtrip(&mut self) {
        self.queue
            .roundtrip(&mut self.client)
            .expect("compositor connection");
    }

    fn until(&mut self, what: &str, done: impl Fn(&Client) -> bool) {
        let end = Instant::now() + LIMIT;
        while !done(&self.client) {
            assert!(
                Instant::now() < end,
                "timed out waiting for {what}: {:?}",
                self.client.log
            );
            std::thread::sleep(Duration::from_millis(5));
            self.roundtrip();
        }
        // Send what the last events were answered with (`enable`).
        self.roundtrip();
    }

    fn listen(&mut self, span: Duration) {
        let end = Instant::now() + span;
        while Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
            self.roundtrip();
        }
    }

    /// Map a `w`x`h` toplevel.
    fn map(&mut self, title: &str, (w, h): (i32, i32)) -> (WlSurface, XdgSurface, XdgToplevel) {
        let qh = self.queue.handle();
        let surface = self
            .client
            .compositor
            .as_ref()
            .unwrap()
            .create_surface(&qh, ());
        let xdg = self
            .client
            .wm
            .as_ref()
            .unwrap()
            .get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg.get_toplevel(&qh, ());
        toplevel.set_title(title.into());
        surface.commit();
        // The initial configure, acknowledged by the dispatcher.
        self.roundtrip();
        self.roundtrip();
        let file = tempfile::tempfile().unwrap();
        file.set_len((w * h * 4) as u64).unwrap();
        let pool = self
            .client
            .shm
            .as_ref()
            .unwrap()
            .create_pool(file.as_fd(), w * h * 4, &qh, ());
        let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Xrgb8888, &qh, ());
        pool.destroy();
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, w, h);
        surface.commit();
        self.roundtrip();
        (surface, xdg, toplevel)
    }
}

/// A process the compositor supervises: the shell (which only stays
/// connected), or the IBus bridge, which binds the input method on its
/// private socket and writes down each activation. Both end when the
/// compositor closes their connection.
fn supervised(role: &str) {
    let mut peer = Peer::live(Connection::connect_to_env().expect("supervised connection"));
    let root = PathBuf::from(std::env::var_os(ROOT).expect("fixture root"));
    let input_method = (role == "bridge").then(|| {
        peer.client
            .input_method_manager
            .as_ref()
            .expect("input-method-v2 offered to the bridge")
            .get_input_method(peer.client.seat.as_ref().unwrap(), &peer.queue.handle(), ())
    });
    peer.roundtrip();
    let mut written = None;
    while peer.queue.roundtrip(&mut peer.client).is_ok() {
        let now = Ime {
            active: peer.client.ime_active,
            activates: peer.client.ime_activates,
            deactivates: peer.client.ime_deactivates,
        };
        if input_method.is_some() && written != Some(now) {
            let tmp = root.join("ime.tmp");
            std::fs::write(
                &tmp,
                format!("{} {} {}", now.active, now.activates, now.deactivates),
            )
            .unwrap();
            std::fs::rename(tmp, root.join("ime")).unwrap();
            written = Some(now);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// What the bridge's input method has heard. Smithay deactivates it on
/// each keyboard enter too, before the client enables its field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ime {
    active: bool,
    activates: usize,
    deactivates: usize,
}

struct Runtime {
    child: Child,
    root: PathBuf,
}

impl Runtime {
    fn log(&self) -> String {
        std::fs::read_to_string(self.root.join("compositor.log")).unwrap_or_default()
    }

    /// The focus trace so far, one line per event.
    fn trace(&self) -> Vec<String> {
        self.log()
            .lines()
            .filter_map(|line| line.split_once("focus trace: "))
            .map(|(_, event)| event.to_owned())
            .collect()
    }

    fn ime(&self) -> Option<Ime> {
        let text = std::fs::read_to_string(self.root.join("ime")).ok()?;
        let mut fields = text.split(' ');
        Some(Ime {
            active: fields.next()?.parse().ok()?,
            activates: fields.next()?.parse().ok()?,
            deactivates: fields.next()?.parse().ok()?,
        })
    }

    /// Wait for the input method's `activates`th activation to stand.
    fn until_active(&self, activates: usize) {
        self.until("the input method to activate", |r| {
            r.ime()
                .is_some_and(|ime| ime.active && ime.activates == activates)
        });
    }

    fn until(&self, what: &str, done: impl Fn(&Self) -> bool) {
        let end = Instant::now() + LIMIT;
        while !done(self) {
            assert!(
                Instant::now() < end,
                "timed out waiting for {what}: input method {:?}",
                self.ime()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if std::thread::panicking() {
            eprintln!("compositor log:\n{}", self.log());
        }
    }
}

fn script(path: &Path, body: &str) {
    write_executable(path, &format!("#!/bin/sh\n{body}\n"));
}

fn xdotool(args: &[&str]) -> Option<String> {
    let out = Command::new("xdotool").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// #1288 end to end but for the toolkit: four clipboard reads take focus
/// from the editor and give it back, then a real click lands on it. The
/// runtime must send no focus change, and the `TUNA_POINTER_TRACE` focus
/// trace must tell the two suspects apart: a compositor focus change, or
/// the client (WebKit) disabling its own text input.
#[test]
fn a_real_click_on_the_focused_field_after_clipboard_reads_keeps_focus_in_the_actual_runtime() {
    if let Ok(role) = std::env::var(ROLE) {
        return supervised(&role);
    }
    if std::env::var_os("DISPLAY").is_none() || xdotool(&["version"]).is_none() {
        assert!(
            std::env::var_os("TUNA_REQUIRE_TEXT_INPUT_RUNTIME").is_none(),
            "Xvfb and xdotool are required for this proof"
        );
        eprintln!("text-input runtime proof skipped: needs DISPLAY and xdotool (CI runs it)");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let (home, bin) = (root.join("home"), root.join("bin"));
    std::fs::create_dir(&home).unwrap();
    std::fs::create_dir(&bin).unwrap();
    // The runtime starts a bridge only where IBus is installed.
    script(&bin.join("ibus-daemon"), "exit 0");
    let exe = std::env::current_exe().unwrap();
    for role in ["shell", "bridge"] {
        script(
            &root.join(role),
            &format!(
                "{ROLE}={role} exec '{}' --exact {RUNTIME_TEST} --nocapture",
                exe.display()
            ),
        );
    }
    let mut path = bin.clone().into_os_string();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_default());
    let child = Command::new(env!("CARGO_BIN_EXE_tuna-compositor"))
        .args(["--socket", SOCKET, "--width", "800", "--height", "600"])
        .arg("--shell-bin")
        .arg(root.join("shell"))
        .env(ROOT, &root)
        .env("TUNA_IBUS_BRIDGE_BIN", root.join("bridge"))
        .env("TUNA_POINTER_TRACE", "1")
        .env("PATH", path)
        .env("HOME", &home)
        .env("XDG_RUNTIME_DIR", &root)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("XDG_STATE_HOME", home.join(".local/state"))
        .env("TUNA_XWAYLAND", "0")
        .env("TUNA_FPRINTD_OFF", "1")
        .env_remove("TUNA_IBUS")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(root.join("compositor.log")).unwrap())
        .spawn()
        .expect("spawn tuna-compositor");
    let runtime = Runtime { child, root };
    runtime.until("the runtime's input method", |r| r.ime().is_some());
    let connect = || {
        let stream = UnixStream::connect(runtime.root.join(SOCKET)).unwrap();
        Peer::live(Connection::from_socket(stream).unwrap())
    };

    let mut editor = connect();
    let text_input = editor
        .client
        .text_input_manager
        .as_ref()
        .expect("text-input-v3 advertised")
        .get_text_input(
            editor.client.seat.as_ref().unwrap(),
            &editor.queue.handle(),
            (),
        );
    let _window = editor.map("editor", (800, 600));
    editor.until("text-input focus", |c| c.text_enters == 1);
    runtime.until_active(1);

    // `wl-paste --list-types` then `wl-paste`, twice, as in #1288.
    for round in 1..=4 {
        let mut paste = connect();
        let (surface, xdg, toplevel) = paste.map("wl-clipboard", (1, 1));
        paste.until("the clipboard window's focus", |c| c.keyboard_enters == 1);
        editor.until("the editor's leave", |c| c.text_leaves == round);
        toplevel.destroy();
        xdg.destroy();
        surface.destroy();
        paste.roundtrip();
        editor.until("the editor's return", |c| c.text_enters == round + 1);
        runtime.until_active(round + 1);
    }

    let host = {
        let end = Instant::now() + LIMIT;
        loop {
            let found = xdotool(&["search", "--name", "^Smithay$"]).unwrap_or_default();
            if let Some(id) = found.lines().next() {
                break id.to_owned();
            }
            assert!(Instant::now() < end, "no compositor host window");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let inject = |args: &[&str]| assert!(xdotool(args).is_some(), "xdotool {args:?}");
    inject(&["windowfocus", "--sync", &host]);
    inject(&["mousemove", "--window", &host, "400", "300"]);
    editor.listen(QUIET);
    let events = editor.client.log.clone();
    let (ime, trace) = (runtime.ime(), runtime.trace());
    assert!(
        trace.iter().any(|e| e.starts_with("keyboard focus "))
            && trace.iter().any(|e| e.ends_with(" enabled by its client")),
        "the round trips are traced: {trace:?}"
    );

    inject(&["click", "1"]);
    editor.until("the click", |c| c.buttons == 1);
    // The click moves the caret: the toolkit commits its new state.
    text_input.set_cursor_rectangle(10, 10, 1, 16);
    text_input.commit();
    editor.listen(QUIET);
    assert_eq!(
        editor.client.log, events,
        "a click on the focused editor moved its focus"
    );
    assert_eq!(runtime.ime(), ime, "the click touched the input method");
    assert_eq!(runtime.trace(), trace, "the click was no focus change");
    inject(&["key", "a"]);
    editor.until("the typed key", |c| c.keys == 1);

    // What a field dropped by its own client looks like: the input method
    // leaves with no focus change, and the trace names the client.
    text_input.disable();
    text_input.commit();
    editor.roundtrip();
    runtime.until("the input method to leave", |r| {
        r.ime().is_some_and(|ime| !ime.active)
    });
    assert_eq!(editor.client.log, events, "the client keeps its focus");
    let after = runtime.trace();
    assert_eq!(after.len(), trace.len() + 1, "{after:?}");
    assert!(
        after.last().unwrap().ends_with(" disabled by its client"),
        "{after:?}"
    );
}
