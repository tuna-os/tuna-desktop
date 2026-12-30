//! Launcher placement rule tests (#1686, `docs/design/compass-integration.md` T1).
//!
//! Verifies:
//! - only `wp_security_context_v1` clients whose context `app_id` is in
//!   `org.tuna.shell.launcher app-ids` qualify (never `xdg_toplevel.set_app_id`);
//! - qualifying windows float centred on the pointer's output, never tile or
//!   enter the scroll strip / Mosaic, stack above normal windows and below
//!   shell layers/popups, and stay out of Alt+Tab, overview, dock and
//!   `ext-foreign-toplevel-list`;
//! - activation tokens minted by the supervised shell focus the launcher on
//!   `present`, and closing or losing focus returns focus to the previous
//!   window (never treating the launcher itself as a focus-return target);
//! - `zwlr_layer_shell_v1` stays refused to launcher clients.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

use smithay::utils::Point;
use tuna_compositor::control::{ControlConn, Session};
use tuna_compositor::focus_policy::{FocusNewWindows, FocusPolicy};
use tuna_compositor::windows::{
    ManagerInput, SessionMode, TileSide, WindowLayout, WindowManager, CTRL_LEFT_KEYCODE,
    END_KEYCODE, SUPER_LEFT_KEYCODE,
};
use tuna_compositor::TestCompositor;
use tuna_shell_control::{decode_frame, encode_frame, Message, WindowAction, CURRENT_VERSION};

const BTN_LEFT: u32 = 0x110;
const PANEL_HEIGHT: i32 = tuna_shell_control::PANEL_HEIGHT as i32;
use wayland_client::{
    protocol::{
        wl_buffer::WlBuffer,
        wl_compositor::WlCompositor,
        wl_registry::{self, WlRegistry},
        wl_shm::{Format, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
    },
    Connection, Dispatch, EventQueue, QueueHandle,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
};
use wayland_protocols::wp::security_context::v1::client::{
    wp_security_context_manager_v1::WpSecurityContextManagerV1,
    wp_security_context_v1::WpSecurityContextV1,
};
use wayland_protocols::xdg::{
    activation::v1::client::{
        xdg_activation_token_v1::{self, XdgActivationTokenV1},
        xdg_activation_v1::XdgActivationV1,
    },
    shell::client::{
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::XdgToplevel,
        xdg_wm_base::{self, XdgWmBase},
    },
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::ZwlrLayerShellV1;

const ROUNDS: usize = 200;
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Default, Clone)]
struct Listed {
    title: String,
    app_id: String,
    closed: bool,
}

#[derive(Default)]
struct Client {
    globals: BTreeMap<String, (u32, u32)>,
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    wm: Option<XdgWmBase>,
    activation: Option<XdgActivationV1>,
    contexts: Option<WpSecurityContextManagerV1>,
    token: Option<String>,
    listed: Vec<(ExtForeignToplevelHandleV1, Listed)>,
    buffers: Vec<(WlShmPool, WlBuffer)>,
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
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind(name, version.min(6), qh, ()));
                }
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => state.wm = Some(registry.bind(name, 1, qh, ())),
                "xdg_activation_v1" => state.activation = Some(registry.bind(name, 1, qh, ())),
                "wp_security_context_manager_v1" => {
                    state.contexts = Some(registry.bind(name, 1, qh, ()));
                }
                _ => {}
            }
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

impl Dispatch<XdgActivationTokenV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            state.token = Some(token);
        }
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } = event {
            state.listed.push((toplevel, Listed::default()));
        }
    }

    wayland_client::event_created_child!(Client, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for Client {
    fn event(
        state: &mut Self,
        handle: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some((_, entry)) = state.listed.iter_mut().find(|(h, _)| h == handle) else {
            return;
        };
        match event {
            ext_foreign_toplevel_handle_v1::Event::Title { title } => entry.title = title,
            ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => entry.app_id = app_id,
            ext_foreign_toplevel_handle_v1::Event::Closed => entry.closed = true,
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(Client: ignore WlCompositor);
wayland_client::delegate_noop!(Client: ignore WlShm);
wayland_client::delegate_noop!(Client: ignore WlShmPool);
wayland_client::delegate_noop!(Client: ignore WlBuffer);
wayland_client::delegate_noop!(Client: ignore WlSurface);
wayland_client::delegate_noop!(Client: ignore XdgToplevel);
wayland_client::delegate_noop!(Client: ignore XdgActivationV1);
wayland_client::delegate_noop!(Client: ignore WpSecurityContextManagerV1);
wayland_client::delegate_noop!(Client: ignore WpSecurityContextV1);
wayland_client::delegate_noop!(Client: ignore ZwlrLayerShellV1);

struct Peer {
    conn: Connection,
    queue: EventQueue<Client>,
    registry: WlRegistry,
    client: Client,
}

struct WindowHandle {
    wl: WlSurface,
    xdg: XdgSurface,
    toplevel: XdgToplevel,
}

fn peer_from_stream(stream: UnixStream) -> Peer {
    let conn = Connection::from_socket(stream).unwrap();
    let queue = conn.new_event_queue();
    let registry = conn.display().get_registry(&queue.handle(), ());
    Peer {
        conn,
        queue,
        registry,
        client: Client::default(),
    }
}

fn connect_host(comp: &mut TestCompositor) -> Peer {
    let (server, client) = UnixStream::pair().unwrap();
    comp.add_client(server);
    peer_from_stream(client)
}

fn connect_shell(comp: &mut TestCompositor) -> Peer {
    let (server, client) = UnixStream::pair().unwrap();
    comp.add_shell_client(server);
    peer_from_stream(client)
}

fn connect_sandboxed(
    comp: &mut TestCompositor,
    manager: &mut WindowManager,
    engine: &mut Peer,
    dir: &Path,
    app_id: Option<&str>,
) -> Peer {
    static SOCKETS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = SOCKETS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = dir.join(format!("wayland-launcher-{n}"));
    let listener = UnixListener::bind(&path).unwrap();
    let (close_fd, engine_end) = UnixStream::pair().unwrap();
    let qh = engine.queue.handle();
    let context = engine
        .client
        .contexts
        .as_ref()
        .expect("wp_security_context_manager_v1 advertised")
        .create_listener(listener.as_fd(), close_fd.as_fd(), &qh, ());
    context.set_sandbox_engine("org.flatpak".into());
    if let Some(app_id) = app_id {
        context.set_app_id(app_id.into());
    }
    context.set_instance_id("1".into());
    context.commit();
    std::mem::forget((listener, engine_end));
    pump(comp, manager, &mut [engine]);

    let mut sandboxed = peer_from_stream(UnixStream::connect(&path).unwrap());
    pump(comp, manager, &mut [engine, &mut sandboxed]);
    sandboxed
}

fn pump(comp: &mut TestCompositor, manager: &mut WindowManager, peers: &mut [&mut Peer]) {
    for _ in 0..ROUNDS {
        for peer in peers.iter_mut() {
            let _ = peer.conn.flush();
            if let Some(guard) = peer.conn.prepare_read() {
                let _ = guard.read();
            }
            let _ = peer.queue.dispatch_pending(&mut peer.client);
        }
        comp.pump();
        manager.reconcile(&mut comp.state);
        comp.pump();
    }
}

fn create_window(
    peer: &mut Peer,
    title: &str,
    app_id: Option<&str>,
    size: Option<(i32, i32)>,
) -> WindowHandle {
    let qh = peer.queue.handle();
    let wl = peer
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
        .get_xdg_surface(&wl, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_title(title.into());
    if let Some(app_id) = app_id {
        toplevel.set_app_id(app_id.into());
    }
    if let Some((w, h)) = size {
        let stride = w * 4;
        let file = tempfile::tempfile().unwrap();
        file.set_len((stride * h) as u64).unwrap();
        let pool = peer
            .client
            .shm
            .as_ref()
            .unwrap()
            .create_pool(file.as_fd(), stride * h, &qh, ());
        let buffer = pool.create_buffer(0, w, h, stride, Format::Argb8888, &qh, ());
        wl.attach(Some(&buffer), 0, 0);
        peer.client.buffers.push((pool, buffer));
    }
    wl.commit();
    WindowHandle { wl, xdg, toplevel }
}

fn window_id_by_title(manager: &WindowManager, title: &str) -> u64 {
    manager
        .model()
        .windows()
        .find(|w| w.title == title)
        .map(|w| w.id)
        .expect("window mapped")
}

fn read_control_message(client: &mut UnixStream) -> Message {
    let mut prefix = [0u8; 4];
    client.read_exact(&mut prefix).unwrap();
    let len = u32::from_le_bytes(prefix) as usize;
    let mut body = vec![0u8; len];
    client.read_exact(&mut body).unwrap();
    let mut frame = prefix.to_vec();
    frame.extend_from_slice(&body);
    match decode_frame(&frame).unwrap() {
        // Every greeted peer gets it; tests/control_features.rs covers it.
        Message::Features { .. } => read_control_message(client),
        message => message,
    }
}

#[test]
fn verified_launcher_floats_centred_on_pointer_output_and_never_tiles() {
    let mut comp = TestCompositor::new();
    comp.state.add_output("DP-1", None, 1280, 800);
    comp.state.add_output("DP-2", None, 1024, 768);
    let mut manager = comp.window_manager();
    manager.set_launcher_app_ids(&mut comp.state, ["org.tunaos.compass"]);
    assert!(manager.set_scroll(&mut comp.state, true));
    manager.set_mosaic(true);

    // Move the pointer onto the secondary output before Compass maps.
    manager.pointer_motion(&mut comp.state, (1600.0, 300.0).into(), 1);

    let dir = tempfile::tempdir().unwrap();
    let mut engine = connect_host(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut engine]);
    let mut compass = connect_sandboxed(
        &mut comp,
        &mut manager,
        &mut engine,
        dir.path(),
        Some("org.tunaos.compass"),
    );

    let win = create_window(
        &mut compass,
        "Compass",
        Some("org.tunaos.compass"),
        Some((960, 700)),
    );
    pump(&mut comp, &mut manager, &mut [&mut engine, &mut compass]);

    let id = window_id_by_title(&manager, "Compass");
    assert!(manager.is_launcher(id));
    assert_eq!(manager.window_layout(id), Some(WindowLayout::Floating));

    // Centered on DP-2 (loc=(1280,0), size=1024x768, work area y=32..768 => height 736).
    let geo = manager.geometry(id).unwrap();
    assert_eq!(
        (geo.loc.x, geo.loc.y, geo.size.w, geo.size.h),
        (
            1280 + (1024 - 960) / 2,
            PANEL_HEIGHT + (768 - PANEL_HEIGHT - 700) / 2,
            960,
            700,
        ),
        "launcher must centre on the pointer's output without auto-maximizing"
    );

    // Refuses maximize, tile, fullscreen, and stays out of scroll/mosaic.
    assert!(!manager.set_maximized(&mut comp.state, id, true));
    assert!(!manager.set_tiled(&mut comp.state, id, TileSide::Left));
    assert!(!manager.set_fullscreen(&mut comp.state, id, true));
    assert_eq!(manager.window_layout(id), Some(WindowLayout::Floating));
    assert_eq!(manager.session_mode(), SessionMode::Scroll);
    let mosaic = manager.mosaic_summary();
    assert_eq!(mosaic["tiled"], serde_json::json!([]));
    assert_eq!(mosaic["overflow"], serde_json::json!([]));

    // When re-presented with an activation token after moving the pointer back
    // to DP-1, it re-centres on DP-1.
    manager.pointer_motion(&mut comp.state, (200.0, 200.0).into(), 2);
    let mut shell = connect_shell(&mut comp);
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut engine, &mut compass, &mut shell],
    );
    let qh = shell.queue.handle();
    let tok = shell
        .client
        .activation
        .as_ref()
        .unwrap()
        .get_activation_token(&qh, ());
    tok.commit();
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut engine, &mut compass, &mut shell],
    );
    let token = shell.client.token.take().expect("shell token");
    compass
        .client
        .activation
        .as_ref()
        .unwrap()
        .activate(token, &win.wl);
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut engine, &mut compass, &mut shell],
    );
    let moved = manager.geometry(id).unwrap();
    assert_eq!(
        (moved.loc.x, moved.loc.y, moved.size.w, moved.size.h),
        (
            (1280 - 960) / 2,
            PANEL_HEIGHT + (800 - PANEL_HEIGHT - 700) / 2,
            960,
            700,
        ),
        "re-present centres on the pointer's new output"
    );
}

#[test]
fn verified_launcher_excluded_from_strip_alt_tab_overview_dock_and_foreign_list() {
    let mut comp = TestCompositor::new();
    comp.state.add_output("DP-1", None, 1280, 800);
    let mut manager = comp.window_manager();
    manager.set_launcher_app_ids(&mut comp.state, ["org.tunaos.compass"]);

    let dir = tempfile::tempdir().unwrap();
    let mut shell = connect_shell(&mut comp);
    let mut host = connect_host(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut shell, &mut host]);
    let mut compass = connect_sandboxed(
        &mut comp,
        &mut manager,
        &mut host,
        dir.path(),
        Some("org.tunaos.compass"),
    );

    let _app = create_window(
        &mut host,
        "Editor",
        Some("org.example.Editor"),
        Some((400, 300)),
    );
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut shell, &mut host, &mut compass],
    );
    let app_id = window_id_by_title(&manager, "Editor");

    // Control session (feeds Alt+Tab, overview, and dock in shell-host).
    let (server_sock, mut client_sock) = UnixStream::pair().unwrap();
    client_sock.set_read_timeout(Some(TIMEOUT)).unwrap();
    client_sock.set_write_timeout(Some(TIMEOUT)).unwrap();
    let conn = ControlConn::new(server_sock).unwrap();
    client_sock
        .write_all(&encode_frame(&Message::Hello {
            version: CURRENT_VERSION,
        }))
        .unwrap();
    let mut session = Session::handshake(conn, manager.model()).unwrap();
    assert!(matches!(
        read_control_message(&mut client_sock),
        Message::Hello { .. }
    ));
    let Message::Snapshot { windows, .. } = read_control_message(&mut client_sock) else {
        panic!("expected snapshot");
    };
    assert_eq!(
        windows.iter().map(|w| w.id).collect::<Vec<_>>(),
        vec![app_id]
    );

    // Map the launcher big enough to overlap a bottom dock.
    let _launcher = create_window(
        &mut compass,
        "Compass",
        Some("org.tunaos.compass"),
        Some((600, 740)),
    );
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut shell, &mut host, &mut compass],
    );
    let launcher_id = window_id_by_title(&manager, "Compass");
    assert!(manager.is_launcher(launcher_id));
    assert_eq!(manager.model().focused(), Some(launcher_id));

    // Overview excludes the launcher.
    let overview_ids: Vec<u64> = manager.overview_windows().iter().map(|w| w.id).collect();
    assert_eq!(overview_ids, vec![app_id]);

    // Control deltas (Alt+Tab / overview / dock) never receive the launcher.
    let _ = session.emit_deltas(manager.model()).unwrap();
    client_sock.set_nonblocking(true).unwrap();
    let mut probe = [0u8; 1];
    assert!(
        matches!(
            client_sock.read(&mut probe),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock
        ),
        "launcher insert and focus must not be sent to the shell window list"
    );

    // ext-foreign-toplevel-list excludes the launcher.
    let qh = shell.queue.handle();
    let (fl_name, _) = shell.client.globals["ext_foreign_toplevel_list_v1"];
    let _fl: ExtForeignToplevelListV1 = shell.registry.bind(fl_name, 1, &qh, ());
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut shell, &mut host, &mut compass],
    );
    let listed_entries: Vec<(&str, &str)> = shell
        .client
        .listed
        .iter()
        .filter(|(_, e)| !e.closed)
        .map(|(_, e)| (e.title.as_str(), e.app_id.as_str()))
        .collect();
    assert_eq!(listed_entries, vec![("Editor", "org.example.Editor")]);

    // Dock overlap ignores the launcher even while focused and intersecting.
    let screen = smithay::utils::Rectangle::new((0, 0).into(), (1280, 800).into());
    let dock = smithay::utils::Rectangle::new((0, 740).into(), (1280, 60).into());
    let overlap = manager.dock_overlap(dock, screen);
    assert!(!overlap.any && !overlap.focused_app && !overlap.maximized && !overlap.fullscreen);

    // Layer-shell stays refused to the launcher client.
    assert!(
        !compass.client.globals.contains_key("zwlr_layer_shell_v1"),
        "layer-shell must stay hidden from launcher clients"
    );
    let (ls_name, _) = shell.client.globals["zwlr_layer_shell_v1"];
    let _: ZwlrLayerShellV1 = compass
        .registry
        .bind(ls_name, 1, &compass.queue.handle(), ());
    let mut refused = false;
    for _ in 0..ROUNDS {
        let _ = compass.queue.flush();
        comp.pump();
        if let Some(guard) = compass.queue.prepare_read() {
            let _ = guard.read();
        }
        let _ = compass.queue.dispatch_pending(&mut compass.client);
        if compass.conn.backend().last_error().is_some() {
            refused = true;
            break;
        }
    }
    assert!(refused, "blind bind of layer-shell must be refused");
}

#[test]
fn verified_launcher_stacks_above_normal_and_always_on_top_windows() {
    let mut comp = TestCompositor::new();
    comp.state.add_output("DP-1", None, 1280, 800);
    let mut manager = comp.window_manager();
    manager.set_launcher_app_ids(&mut comp.state, ["org.tunaos.compass"]);

    let dir = tempfile::tempdir().unwrap();
    let mut host = connect_host(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut host]);
    let mut compass = connect_sandboxed(
        &mut comp,
        &mut manager,
        &mut host,
        dir.path(),
        Some("org.tunaos.compass"),
    );

    let _normal = create_window(
        &mut host,
        "Normal",
        Some("org.example.Normal"),
        Some((800, 600)),
    );
    let _launcher = create_window(
        &mut compass,
        "Compass",
        Some("org.tunaos.compass"),
        Some((400, 300)),
    );
    pump(&mut comp, &mut manager, &mut [&mut host, &mut compass]);

    let normal_id = window_id_by_title(&manager, "Normal");
    let launcher_id = window_id_by_title(&manager, "Compass");

    // Mark normal Always on Top and raise it: launcher must still stack above it.
    assert!(manager.window_action(&mut comp.state, normal_id, WindowAction::ToggleAbove));
    assert!(manager.window_action(&mut comp.state, normal_id, WindowAction::Raise));

    let order: Vec<u64> = manager
        .render_entries()
        .into_iter()
        .map(|(id, _, _)| id)
        .collect();
    assert_eq!(order, vec![normal_id, launcher_id]);
    assert_eq!(manager.window_at((640.0, 400.0).into()), Some(launcher_id));
}

/// Mosaic (experiment, #2033): a launcher is never tiled, so dropping one
/// on a slot leaves the order alone, even when the window became a launcher
/// while it was dragged out of a slot of its own.
#[test]
fn verified_launcher_dropped_on_a_mosaic_slot_keeps_the_order() {
    let mut comp = TestCompositor::new();
    comp.state.add_output("DP-1", None, 1280, 800);
    let mut manager = comp.window_manager();
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("mosaic-order.json");
    manager.set_mosaic_order_store(store.clone());
    manager.set_mosaic(true);

    let mut host = connect_host(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut host]);
    let mut compass = connect_sandboxed(
        &mut comp,
        &mut manager,
        &mut host,
        dir.path(),
        Some("org.tunaos.compass"),
    );
    let _launcher = create_window(
        &mut compass,
        "Compass",
        Some("org.tunaos.compass"),
        Some((400, 300)),
    );
    pump(&mut comp, &mut manager, &mut [&mut host, &mut compass]);
    let _normal = create_window(
        &mut host,
        "Normal",
        Some("org.example.Normal"),
        Some((500, 400)),
    );
    pump(&mut comp, &mut manager, &mut [&mut host, &mut compass]);
    let normal = window_id_by_title(&manager, "Normal");
    let launcher = window_id_by_title(&manager, "Compass");
    assert_eq!(
        manager.mosaic_summary()["tiled"],
        serde_json::json!([launcher, normal])
    );

    // At their places, where the press aims.
    while manager.step_mosaic(1.0 / 60.0) {}
    let centre = |manager: &WindowManager, id: u64| {
        let g = manager.geometry(id).unwrap();
        (g.loc + Point::from((g.size.w / 2, g.size.h / 2))).to_f64()
    };
    let (from, to) = (centre(&manager, launcher), centre(&manager, normal));
    manager.pointer_motion(&mut comp.state, from, 1);
    let super_key = |pressed| ManagerInput::Key {
        keycode: SUPER_LEFT_KEYCODE,
        pressed,
        time: 1,
    };
    manager.on_input(&mut comp.state, super_key(true));
    manager.pointer_button(&mut comp.state, BTN_LEFT, true, 1);
    assert!(manager.grab_active());
    manager.pointer_motion(&mut comp.state, to, 2);
    assert!(manager.tile_preview(&comp.state).is_some());
    manager.set_launcher_app_ids(&mut comp.state, ["org.tunaos.compass"]);
    assert!(manager.is_launcher(launcher));
    assert_eq!(manager.tile_preview(&comp.state), None);
    manager.pointer_button(&mut comp.state, BTN_LEFT, false, 3);
    manager.on_input(&mut comp.state, super_key(false));
    assert!(!manager.grab_active());
    pump(&mut comp, &mut manager, &mut [&mut host, &mut compass]);
    assert_eq!(
        manager.mosaic_summary()["tiled"],
        serde_json::json!([normal])
    );
    drop(manager);
    assert!(!store.exists(), "an order was saved");
}

/// An open launcher takes no column, and must not block column moves.
#[test]
fn strip_columns_move_while_a_launcher_is_open() {
    let mut comp = TestCompositor::new();
    comp.state.add_output("DP-1", None, 1280, 800);
    let mut manager = comp.window_manager();
    manager.set_launcher_app_ids(&mut comp.state, ["org.tunaos.compass"]);
    assert!(manager.set_scroll(&mut comp.state, true));
    let dir = tempfile::tempdir().unwrap();
    let mut host = connect_host(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut host]);
    let mut compass = connect_sandboxed(
        &mut comp,
        &mut manager,
        &mut host,
        dir.path(),
        Some("org.tunaos.compass"),
    );
    let size = Some((400, 300));
    let _first = create_window(&mut host, "First", Some("org.example.First"), size);
    pump(&mut comp, &mut manager, &mut [&mut host, &mut compass]);
    let _second = create_window(&mut host, "Second", Some("org.example.Second"), size);
    pump(&mut comp, &mut manager, &mut [&mut host, &mut compass]);
    let _launcher = create_window(&mut compass, "Compass", Some("org.tunaos.compass"), size);
    pump(&mut comp, &mut manager, &mut [&mut host, &mut compass]);
    let [first, second, launcher] =
        ["First", "Second", "Compass"].map(|title| window_id_by_title(&manager, title));
    assert!(manager.is_launcher(launcher));
    assert!(manager.focus(&mut comp.state, Some(first)));
    let x = |manager: &WindowManager, id| manager.geometry(id).unwrap().loc.x;
    assert!(x(&manager, first) < x(&manager, second));

    let keys = [SUPER_LEFT_KEYCODE, CTRL_LEFT_KEYCODE, END_KEYCODE];
    let presses = keys.iter().map(|key| (*key, true));
    let releases = keys.iter().rev().map(|key| (*key, false));
    for (keycode, pressed) in presses.chain(releases) {
        let input = ManagerInput::Key {
            keycode,
            pressed,
            time: 1,
        };
        manager.on_input(&mut comp.state, input);
    }
    assert!(x(&manager, first) > x(&manager, second));
}

#[test]
fn verified_launcher_takes_focus_with_token_and_returns_focus_on_close_or_unfocus() {
    let mut comp = TestCompositor::new();
    comp.state.add_output("DP-1", None, 1280, 800);
    let mut manager = comp.window_manager();
    manager.set_launcher_app_ids(&mut comp.state, ["org.tunaos.compass"]);

    let dir = tempfile::tempdir().unwrap();
    let mut shell = connect_shell(&mut comp);
    let mut app_a = connect_host(&mut comp);
    let mut app_b = connect_host(&mut comp);
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut shell, &mut app_a, &mut app_b],
    );
    let mut compass = connect_sandboxed(
        &mut comp,
        &mut manager,
        &mut app_a,
        dir.path(),
        Some("org.tunaos.compass"),
    );

    let _win_a = create_window(
        &mut app_a,
        "First",
        Some("org.example.First"),
        Some((400, 300)),
    );
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut shell, &mut app_a, &mut app_b, &mut compass],
    );
    let first_id = window_id_by_title(&manager, "First");
    let win_b = create_window(
        &mut app_b,
        "Target",
        Some("org.example.Target"),
        Some((400, 300)),
    );
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut shell, &mut app_a, &mut app_b, &mut compass],
    );
    let target_id = window_id_by_title(&manager, "Target");
    assert_eq!(manager.model().focused(), Some(target_id));

    // Launcher maps and is present; focus returns to Target when it loses focus.
    let win_c = create_window(
        &mut compass,
        "Compass",
        Some("org.tunaos.compass"),
        Some((400, 300)),
    );
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut shell, &mut app_a, &mut app_b, &mut compass],
    );
    let compass_id = window_id_by_title(&manager, "Compass");
    assert_eq!(manager.model().focused(), Some(compass_id));

    // Unfocus (loses focus): focus returns to Target (the previous window).
    manager.focus(&mut comp.state, None);
    assert_eq!(manager.model().focused(), Some(target_id));

    // Closing Target while Compass is still open returns focus to First, never
    // treating Compass as a previous-window focus target.
    win_b.toplevel.destroy();
    win_b.xdg.destroy();
    win_b.wl.destroy();
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut shell, &mut app_a, &mut app_b, &mut compass],
    );
    assert_eq!(manager.model().focused(), Some(first_id));

    // Supervised shell mints an activation token (GlobalShortcuts Activated
    // path, while First holds keyboard focus and shell has no input serial).
    let qh = shell.queue.handle();
    let tok = shell
        .client
        .activation
        .as_ref()
        .unwrap()
        .get_activation_token(&qh, ());
    tok.commit();
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut shell, &mut app_a, &mut app_b, &mut compass],
    );
    let token = shell.client.token.take().expect("shell minted token");

    compass
        .client
        .activation
        .as_ref()
        .unwrap()
        .activate(token, &win_c.wl);
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut shell, &mut app_a, &mut app_b, &mut compass],
    );
    assert_eq!(
        manager.model().focused(),
        Some(compass_id),
        "launcher takes focus on present with GlobalShortcuts activation token"
    );

    // Minimizing the launcher also returns focus to First.
    assert!(manager.minimize(&mut comp.state, compass_id));
    assert_eq!(manager.model().focused(), Some(first_id));

    // Re-present once more, then close the launcher: focus returns to First.
    let tok = shell
        .client
        .activation
        .as_ref()
        .unwrap()
        .get_activation_token(&qh, ());
    tok.commit();
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut shell, &mut app_a, &mut app_b, &mut compass],
    );
    let token = shell.client.token.take().expect("shell minted token 2");
    compass
        .client
        .activation
        .as_ref()
        .unwrap()
        .activate(token, &win_c.wl);
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut shell, &mut app_a, &mut app_b, &mut compass],
    );
    assert_eq!(manager.model().focused(), Some(compass_id));

    win_c.toplevel.destroy();
    win_c.xdg.destroy();
    win_c.wl.destroy();
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut shell, &mut app_a, &mut app_b, &mut compass],
    );
    assert_eq!(manager.model().focused(), Some(first_id));
}

/// GTK's `gtk_window_present` mints a token for each of the shell's own
/// surfaces (the workspace switcher popup on Super+Page_Down, OSDs,
/// menus) and activates the surface with it. The supervised shell's
/// token still activates (the launcher above), but it starts no startup
/// sequence: a busy cursor there redraws the output under the pointer, a
/// secondary GNOME's MonitorGroup leaves untouched (drm-dual
/// `D-WORKSPACE-SLIDE-MULTI`).
#[test]
fn shell_minted_tokens_never_show_the_busy_cursor() {
    let mut comp = TestCompositor::new();
    comp.state.add_output("DP-1", None, 1280, 800);
    let mut manager = comp.window_manager();
    let mut shell = connect_shell(&mut comp);
    let mut app = connect_host(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut shell, &mut app]);
    let _win = create_window(&mut app, "App", Some("org.example.App"), Some((400, 300)));
    pump(&mut comp, &mut manager, &mut [&mut shell, &mut app]);
    let app_id = window_id_by_title(&manager, "App");
    assert_eq!(manager.model().focused(), Some(app_id));

    // The popup's surface: the shell holds neither keyboard focus nor an
    // input serial, as when its key grab fires.
    let qh = shell.queue.handle();
    let popup = shell
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    popup.commit();
    let tok = shell
        .client
        .activation
        .as_ref()
        .unwrap()
        .get_activation_token(&qh, ());
    tok.set_surface(&popup);
    tok.commit();
    pump(&mut comp, &mut manager, &mut [&mut shell, &mut app]);
    let token = shell.client.token.take().expect("shell minted token");
    assert!(
        !comp.state.startup.pending(std::time::Instant::now()),
        "a shell-minted token starts no startup sequence"
    );
    shell
        .client
        .activation
        .as_ref()
        .unwrap()
        .activate(token, &popup);
    pump(&mut comp, &mut manager, &mut [&mut shell, &mut app]);
    assert!(!comp.state.startup.pending(std::time::Instant::now()));
    assert_eq!(manager.model().focused(), Some(app_id));
    assert!(!manager.demands_attention(app_id));
}

#[test]
fn host_client_and_mismatched_sandbox_claiming_launcher_id_are_refused() {
    let mut comp = TestCompositor::new();
    comp.state.add_output("DP-1", None, 1280, 800);
    let mut manager = comp.window_manager();
    manager.set_launcher_app_ids(&mut comp.state, ["org.tunaos.compass"]);
    assert!(manager.set_scroll(&mut comp.state, true));

    let dir = tempfile::tempdir().unwrap();
    let mut host = connect_host(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut host]);
    let mut impostor_sandbox = connect_sandboxed(
        &mut comp,
        &mut manager,
        &mut host,
        dir.path(),
        Some("org.example.Impostor"),
    );

    let _host_win = create_window(
        &mut host,
        "HostCompass",
        Some("org.tunaos.compass"),
        Some((400, 300)),
    );
    let _sandbox_win = create_window(
        &mut impostor_sandbox,
        "SandboxImpostor",
        Some("org.tunaos.compass"),
        Some((400, 300)),
    );
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut host, &mut impostor_sandbox],
    );

    let host_id = window_id_by_title(&manager, "HostCompass");
    let impostor_id = window_id_by_title(&manager, "SandboxImpostor");
    for id in [host_id, impostor_id] {
        assert!(!manager.is_launcher(id));
        assert_eq!(manager.window_layout(id), Some(WindowLayout::Strip));
        assert!(manager.overview_windows().iter().any(|w| w.id == id));
    }

    // Back in floating mode, maximize/tiling work normally on the host claimer.
    assert!(manager.set_scroll(&mut comp.state, false));
    assert!(manager.set_maximized(&mut comp.state, host_id, true));
    assert_eq!(
        manager.window_layout(host_id),
        Some(WindowLayout::Maximized)
    );

    // And when launcher_app_ids is empty (Tuna's default), even a verified
    // org.tunaos.compass security context gets ordinary window treatment.
    manager.set_launcher_app_ids(&mut comp.state, std::iter::empty::<&str>());
    let mut compass = connect_sandboxed(
        &mut comp,
        &mut manager,
        &mut host,
        dir.path(),
        Some("org.tunaos.compass"),
    );
    let _default_win = create_window(
        &mut compass,
        "DefaultCompass",
        Some("org.tunaos.compass"),
        Some((400, 300)),
    );
    pump(&mut comp, &mut manager, &mut [&mut host, &mut compass]);
    let default_id = window_id_by_title(&manager, "DefaultCompass");
    assert!(!manager.is_launcher(default_id));
    assert!(manager
        .overview_windows()
        .iter()
        .any(|w| w.id == default_id));
}

/// ADR 0019 slice 5: closing, unfocusing or minimizing a launcher hands
/// focus back to the window on the other output, but new windows still open
/// on the output pressed before.
#[test]
fn a_launcher_hands_focus_back_without_moving_the_focused_output() {
    for way in ["close", "unfocus", "minimize"] {
        let mut comp = TestCompositor::new();
        comp.state.add_output("DP-1", None, 1280, 800);
        comp.state.add_output("DP-2", None, 1280, 800);
        comp.state.set_output_location("DP-2", (1280, 0));
        let mut manager = comp.window_manager();
        manager.set_motion_allowed(false);
        manager.set_launcher_app_ids(&mut comp.state, ["org.tunaos.compass"]);
        assert!(manager.set_scroll(&mut comp.state, true));

        let dir = tempfile::tempdir().unwrap();
        let mut app = connect_host(&mut comp);
        let mut engine = connect_host(&mut comp);
        pump(&mut comp, &mut manager, &mut [&mut app, &mut engine]);
        let mut compass = connect_sandboxed(
            &mut comp,
            &mut manager,
            &mut engine,
            dir.path(),
            Some("org.tunaos.compass"),
        );
        let _first = create_window(&mut app, "First", None, Some((400, 300)));
        pump(&mut comp, &mut manager, &mut [&mut app, &mut compass]);
        let first = window_id_by_title(&manager, "First");

        let click = |comp: &mut TestCompositor, manager: &mut WindowManager| {
            manager.pointer_motion(&mut comp.state, (1900.0, 400.0).into(), 1);
            for pressed in [true, false] {
                manager.pointer_button(&mut comp.state, 0x110, pressed, 2);
            }
            manager.reconcile(&mut comp.state);
        };
        click(&mut comp, &mut manager);
        let launcher = create_window(
            &mut compass,
            "Compass",
            Some("org.tunaos.compass"),
            Some((400, 300)),
        );
        pump(&mut comp, &mut manager, &mut [&mut app, &mut compass]);
        let id = window_id_by_title(&manager, "Compass");
        assert_eq!(manager.model().focused(), Some(id), "{way}");
        match way {
            "close" => {
                launcher.toplevel.destroy();
                launcher.xdg.destroy();
                launcher.wl.destroy();
            }
            "unfocus" => {
                manager.focus(&mut comp.state, None);
            }
            _ => {
                assert!(manager.minimize(&mut comp.state, id));
            }
        }
        pump(&mut comp, &mut manager, &mut [&mut app, &mut compass]);
        assert_eq!(manager.model().focused(), Some(first), "{way}");

        manager.pointer_motion(&mut comp.state, (600.0, 400.0).into(), 3);
        let _next = create_window(&mut app, "Next", None, Some((400, 300)));
        pump(&mut comp, &mut manager, &mut [&mut app, &mut compass]);
        let next = window_id_by_title(&manager, "Next");
        assert!(manager.geometry(next).unwrap().loc.x >= 1280, "{way}");
    }
}

/// `focus-new-windows` strict on a real output, where a client chooses its
/// first size: the window is placed clear of the focus window where it fits
/// (place.c's first fit), else on its roomiest side inside the work area,
/// overlapping it and demanding attention.
#[test]
fn strict_focus_new_windows_places_a_window_clear_of_the_focus_window_at_its_first_size() {
    let mut comp = TestCompositor::new();
    comp.state.add_output("DP-1", None, 1280, 800);
    let mut manager = comp.window_manager();
    let mut host = connect_host(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut host]);
    let _editor = create_window(&mut host, "Editor", None, Some((400, 300)));
    pump(&mut comp, &mut manager, &mut [&mut host]);
    let editor = window_id_by_title(&manager, "Editor");
    let rect = |manager: &WindowManager, id| {
        let geometry = manager.geometry(id).unwrap();
        (
            geometry.loc.x,
            geometry.loc.y,
            geometry.size.w,
            geometry.size.h,
        )
    };
    assert_eq!(rect(&manager, editor), (440, 266, 400, 300), "centred");
    manager.set_focus_policy(FocusPolicy {
        focus_new_windows: FocusNewWindows::Strict,
        ..FocusPolicy::default()
    });

    let _fits = create_window(&mut host, "Fits", None, Some((400, 300)));
    pump(&mut comp, &mut manager, &mut [&mut host]);
    let fits = window_id_by_title(&manager, "Fits");
    assert_eq!(
        rect(&manager, fits),
        (38, 87, 400, 300),
        "beside the editor"
    );
    assert!(!manager.demands_attention(fits));
    assert_eq!(manager.stacking_order(), &[fits, editor]);

    let _large = create_window(&mut host, "Large", None, Some((1000, 700)));
    pump(&mut comp, &mut manager, &mut [&mut host]);
    let large = window_id_by_title(&manager, "Large");
    assert_eq!(rect(&manager, large), (0, 100, 1000, 700), "on screen");
    assert!(manager.demands_attention(large));
    assert_eq!(manager.stacking_order(), &[fits, large, editor]);
    assert_eq!(manager.model().focused(), Some(editor));
}

/// A launcher stands where GNOME has its overview: with `focus-new-windows`
/// strict it still takes the keyboard, and the window focused before it is
/// the one a window opened from it is denied focus for.
#[test]
fn strict_focus_new_windows_lets_a_launcher_focus_and_looks_past_it() {
    let mut comp = TestCompositor::new();
    comp.state.add_output("DP-1", None, 1280, 800);
    let mut manager = comp.window_manager();
    manager.set_launcher_app_ids(&mut comp.state, ["org.tunaos.compass"]);
    let dir = tempfile::tempdir().unwrap();
    let mut host = connect_host(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut host]);
    let mut compass = connect_sandboxed(
        &mut comp,
        &mut manager,
        &mut host,
        dir.path(),
        Some("org.tunaos.compass"),
    );
    let _editor = create_window(&mut host, "Editor", None, Some((400, 300)));
    pump(&mut comp, &mut manager, &mut [&mut host, &mut compass]);
    let editor = window_id_by_title(&manager, "Editor");
    manager.set_focus_policy(FocusPolicy {
        focus_new_windows: FocusNewWindows::Strict,
        ..FocusPolicy::default()
    });

    let _launcher = create_window(
        &mut compass,
        "Compass",
        Some("org.tunaos.compass"),
        Some((600, 400)),
    );
    pump(&mut comp, &mut manager, &mut [&mut host, &mut compass]);
    let launcher = window_id_by_title(&manager, "Compass");
    assert!(manager.is_launcher(launcher));
    assert_eq!(manager.model().focused(), Some(launcher));

    let _opened = create_window(&mut host, "Opened", None, Some((400, 300)));
    pump(&mut comp, &mut manager, &mut [&mut host, &mut compass]);
    let opened = window_id_by_title(&manager, "Opened");
    assert_eq!(manager.model().focused(), Some(launcher));
    assert_eq!(manager.stacking_order(), &[opened, editor, launcher]);
}
