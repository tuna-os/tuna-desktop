//! xdg-session-management v1 (P-SY-08, #338) against real Wayland
//! clients: a session's windows come back where they were after the
//! compositor restarts, only for the clients that ask, with Mutter 51's
//! protocol errors. The compositor restart is a second `TestCompositor`
//! reading the store the first one wrote at exit; the nested proof
//! (`scripts/tuna-session-restore-proof`) restarts the real binary.

use std::os::fd::AsFd as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use serde_json::Value;
use tuna_compositor::window_rules::WindowRules;
use tuna_compositor::windows::{TileSide, WindowLayout, WindowManager};
use tuna_compositor::TestCompositor;
use wayland_client::{
    protocol::{
        wl_compositor::WlCompositor,
        wl_registry::{self, WlRegistry},
        wl_surface::WlSurface,
    },
    Connection, Dispatch, EventQueue, QueueHandle,
};
use wayland_protocols::wp::security_context::v1::client::{
    wp_security_context_manager_v1::WpSecurityContextManagerV1,
    wp_security_context_v1::WpSecurityContextV1,
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};

#[allow(
    dead_code,
    unused_imports,
    non_camel_case_types,
    non_upper_case_globals,
    missing_docs,
    clippy::all
)]
mod protocol {
    use wayland_client;
    use wayland_client::protocol::*;
    use wayland_protocols::xdg::shell::client::*;
    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        use wayland_client::protocol::__interfaces::*;
        use wayland_protocols::xdg::shell::client::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/xdg-session-management-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("protocols/xdg-session-management-v1.xml");
}
use protocol::{
    xdg_session_manager_v1::{self, XdgSessionManagerV1},
    xdg_session_v1::{self, XdgSessionV1},
    xdg_toplevel_session_v1::{self, XdgToplevelSessionV1},
};

const ROUNDS: usize = 10;
const WIDTH: i32 = 1280;
const HEIGHT: i32 = 800;
const PANEL: i32 = tuna_shell_control::PANEL_HEIGHT as i32;

#[derive(Default)]
struct App {
    globals: Vec<(String, u32)>,
    compositor: Option<WlCompositor>,
    wm: Option<XdgWmBase>,
    sessions: Option<XdgSessionManagerV1>,
    contexts: Option<WpSecurityContextManagerV1>,
    created: Option<String>,
    /// Every event that matters, in arrival order.
    events: Vec<String>,
}

impl Dispatch<WlRegistry, ()> for App {
    fn event(
        app: &mut Self,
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
                "wl_compositor" => app.compositor = Some(registry.bind(name, 4, qh, ())),
                "xdg_wm_base" => app.wm = Some(registry.bind(name, 1, qh, ())),
                "xdg_session_manager_v1" => app.sessions = Some(registry.bind(name, 1, qh, ())),
                "wp_security_context_manager_v1" => {
                    app.contexts = Some(registry.bind(name, 1, qh, ()))
                }
                _ => {}
            }
            app.globals.push((interface, version));
        }
    }
}

impl Dispatch<XdgWmBase, ()> for App {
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

impl Dispatch<XdgSurface, ()> for App {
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

impl Dispatch<XdgToplevel, String> for App {
    fn event(
        app: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        name: &String,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event {
            app.events
                .push(format!("configure {name} {width}x{height}"));
        }
    }
}

impl Dispatch<XdgSessionV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &XdgSessionV1,
        event: xdg_session_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_session_v1::Event::Created { session_id } => {
                app.events.push("session created".into());
                app.created = Some(session_id);
            }
            xdg_session_v1::Event::Restored => app.events.push("session restored".into()),
            xdg_session_v1::Event::Replaced => app.events.push("session replaced".into()),
        }
    }
}

impl Dispatch<XdgToplevelSessionV1, String> for App {
    fn event(
        app: &mut Self,
        _: &XdgToplevelSessionV1,
        event: xdg_toplevel_session_v1::Event,
        name: &String,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let xdg_toplevel_session_v1::Event::Restored = event;
        app.events.push(format!("restored {name}"));
    }
}

wayland_client::delegate_noop!(App: ignore WlCompositor);
wayland_client::delegate_noop!(App: ignore WlSurface);
wayland_client::delegate_noop!(App: ignore XdgSessionManagerV1);
wayland_client::delegate_noop!(App: ignore WpSecurityContextManagerV1);
wayland_client::delegate_noop!(App: ignore WpSecurityContextV1);

struct Peer {
    conn: Connection,
    queue: EventQueue<App>,
    app: App,
}

impl Peer {
    fn qh(&self) -> QueueHandle<App> {
        self.queue.handle()
    }

    fn get_session(
        &self,
        reason: xdg_session_manager_v1::Reason,
        id: Option<&str>,
    ) -> XdgSessionV1 {
        self.app
            .sessions
            .as_ref()
            .expect("xdg_session_manager_v1 advertised")
            .get_session(reason, id.map(str::to_owned), &self.qh(), ())
    }

    /// A toplevel named (and titled) `name`, not yet committed.
    fn toplevel(&self, name: &str) -> (WlSurface, XdgToplevel) {
        let (surface, xdg, toplevel) = self.window(name);
        std::mem::forget(xdg);
        (surface, toplevel)
    }

    /// The same, keeping its xdg_surface so it can be closed in order.
    fn window(&self, name: &str) -> (WlSurface, XdgSurface, XdgToplevel) {
        let qh = self.qh();
        let surface = self
            .app
            .compositor
            .as_ref()
            .unwrap()
            .create_surface(&qh, ());
        let xdg = self
            .app
            .wm
            .as_ref()
            .unwrap()
            .get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg.get_toplevel(&qh, name.to_owned());
        toplevel.set_title(name.to_owned());
        (surface, xdg, toplevel)
    }

    fn position(&self, event: &str) -> Option<usize> {
        self.app.events.iter().position(|seen| seen == event)
    }

    fn first_configure(&self, name: &str) -> Option<(usize, String)> {
        let prefix = format!("configure {name} ");
        self.app
            .events
            .iter()
            .enumerate()
            .find(|(_, seen)| seen.starts_with(&prefix))
            .map(|(at, seen)| (at, seen[prefix.len()..].to_owned()))
    }

    /// The protocol error the compositor posted, as `(interface, code)`.
    fn error(&self) -> Option<(String, u32)> {
        self.conn
            .protocol_error()
            .map(|e| (e.object_interface, e.code))
    }
}

struct Session {
    comp: TestCompositor,
    manager: WindowManager,
}

impl Session {
    /// A compositor with one 1280x800 output whose window sessions are
    /// stored at `store`.
    fn start(store: &Path) -> Self {
        let mut comp = TestCompositor::new();
        comp.state.set_output_size(WIDTH, HEIGHT);
        comp.state
            .window_sessions_mut()
            .attach_store(store.to_path_buf());
        let manager = comp.window_manager();
        Self { comp, manager }
    }

    fn connect(&mut self) -> Peer {
        let (server, stream) = UnixStream::pair().unwrap();
        self.comp.add_client(server);
        self.peer(stream)
    }

    /// A client of a sandbox: `engine` (an unsandboxed client) commits a
    /// `wp_security_context_v1` with this sandbox engine and app id on a
    /// private listening socket in `dir`, as Flatpak does, and the client
    /// connects to that socket.
    fn connect_sandboxed(
        &mut self,
        engine: &mut Peer,
        dir: &Path,
        sandbox_engine: &str,
        app_id: Option<&str>,
    ) -> Peer {
        // Unique across the compositors of one test sharing `dir`.
        static SOCKETS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = SOCKETS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = dir.join(format!("wayland-{n}"));
        let listener = UnixListener::bind(&path).unwrap();
        let (close_fd, engine_end) = UnixStream::pair().unwrap();
        let qh = engine.qh();
        let context = engine
            .app
            .contexts
            .as_ref()
            .expect("wp_security_context_manager_v1 advertised")
            .create_listener(listener.as_fd(), close_fd.as_fd(), &qh, ());
        context.set_sandbox_engine(sandbox_engine.into());
        if let Some(app_id) = app_id {
            context.set_app_id(app_id.into());
        }
        context.set_instance_id("1".into());
        context.commit();
        // The context lives until the engine closes its end.
        std::mem::forget((listener, engine_end));
        let before = self.comp.security_context_clients().len();
        self.pump(&mut [engine]);
        let conn = Connection::from_socket(UnixStream::connect(&path).unwrap()).unwrap();
        let queue = conn.new_event_queue();
        conn.display().get_registry(&queue.handle(), ());
        let mut peer = Peer {
            conn,
            queue,
            app: App::default(),
        };
        self.pump(&mut [engine, &mut peer]);
        assert_eq!(
            self.comp.security_context_clients().len(),
            before + 1,
            "the listener admits the sandboxed client"
        );
        self.pump(&mut [engine, &mut peer]);
        peer
    }

    fn peer(&mut self, stream: UnixStream) -> Peer {
        let conn = Connection::from_socket(stream).unwrap();
        let queue = conn.new_event_queue();
        conn.display().get_registry(&queue.handle(), ());
        let mut peer = Peer {
            conn,
            queue,
            app: App::default(),
        };
        self.pump(&mut [&mut peer]);
        peer
    }

    fn pump(&mut self, peers: &mut [&mut Peer]) {
        for _ in 0..ROUNDS {
            for peer in peers.iter_mut() {
                let _ = peer.queue.flush();
            }
            self.comp.pump();
            self.manager.reconcile(&mut self.comp.state);
            self.comp.pump();
            for peer in peers.iter_mut() {
                if let Some(guard) = peer.queue.prepare_read() {
                    let _ = guard.read();
                }
                let _ = peer.queue.dispatch_pending(&mut peer.app);
            }
        }
    }

    fn id(&self, title: &str) -> u64 {
        self.manager
            .model()
            .windows()
            .find(|w| w.title == title)
            .unwrap_or_else(|| panic!("window {title} mapped"))
            .id
    }

    fn workspace(&self, id: u64) -> u32 {
        self.manager.model().window(id).unwrap().workspace
    }

    fn rect(&self, id: u64) -> [i32; 4] {
        let g = self.manager.geometry(id).unwrap();
        [g.loc.x, g.loc.y, g.size.w, g.size.h]
    }

    /// Exit: record every session window and write the store. Returns how
    /// many windows were still open in a session.
    fn exit(mut self) -> usize {
        self.manager.save_window_sessions(&mut self.comp.state)
    }
}

fn store_in(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("tuna/window-sessions.json")
}

fn stored(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Place `main` at (200, 150) 640x480 on the second workspace, maximize
/// `aux`, tile `side` left and minimize it; exit. Returns the session id.
fn first_run(store: &Path) -> String {
    let mut run = Session::start(store);
    let mut peer = run.connect();
    let session = peer.get_session(xdg_session_manager_v1::Reason::Launch, None);
    let qh = peer.qh();
    let mut keep = Vec::new();
    for name in ["main", "aux", "side"] {
        let (surface, toplevel) = peer.toplevel(name);
        keep.push(session.add_toplevel(&toplevel, name.to_owned(), &qh, name.to_owned()));
        surface.commit();
        keep_alive(surface, toplevel);
    }
    run.pump(&mut [&mut peer]);
    assert_eq!(peer.position("session created"), Some(0));
    let id = peer.app.created.clone().expect("created carries the id");
    assert!(
        peer.position("restored main").is_none(),
        "added toplevels are never restored"
    );

    let main = run.id("main");
    let [x, y, _, _] = run.rect(main);
    assert!(run.manager.move_window(main, 200 - x, 150 - y));
    assert!(run.manager.resize_window(main, 640, 480));
    assert!(run.manager.move_to_workspace(&mut run.comp.state, main, 1));
    let aux = run.id("aux");
    assert!(run.manager.set_maximized(&mut run.comp.state, aux, true));
    let side = run.id("side");
    assert!(run
        .manager
        .set_tiled(&mut run.comp.state, side, TileSide::Left));
    assert!(run.manager.minimize(&mut run.comp.state, side));
    run.pump(&mut [&mut peer]);
    assert_eq!(run.rect(main), [200, 150, 640, 480]);
    assert_eq!(run.exit(), 3, "every open window is recorded at exit");
    drop(keep);
    id
}

fn keep_alive(surface: WlSurface, toplevel: XdgToplevel) {
    std::mem::forget((surface, toplevel));
}

#[test]
fn a_restarted_compositor_puts_session_windows_back() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(&dir);
    let id = first_run(&store);

    // The file Mutter's keys and numbers describe.
    let saved = stored(&store);
    assert_eq!(saved["version"], 1);
    let toplevels = &saved["sessions"][&id]["toplevels"];
    assert_eq!(toplevels["main"]["state"], 1);
    assert_eq!(
        toplevels["main"]["floating-rect"],
        serde_json::json!([200, 150, 640, 480])
    );
    assert_eq!(toplevels["main"]["workspace"], 1);
    assert_eq!(toplevels["main"]["output"], "tuna-0");
    assert_eq!(toplevels["aux"]["state"], 2);
    assert_eq!(
        toplevels["aux"]["tiled-rect"],
        serde_json::json!([0, PANEL, WIDTH, HEIGHT - PANEL])
    );
    assert_eq!(toplevels["side"]["state"], 3);
    assert_eq!(toplevels["side"]["is-minimized"], true);

    // Restart: the client comes back with its id and asks for each
    // window before its first commit.
    let mut run = Session::start(&store);
    let mut peer = run.connect();
    let session = peer.get_session(xdg_session_manager_v1::Reason::SessionRestore, Some(&id));
    let qh = peer.qh();
    let mut keep = Vec::new();
    for name in ["main", "aux", "side"] {
        let (surface, toplevel) = peer.toplevel(name);
        keep.push(session.restore_toplevel(&toplevel, name.to_owned(), &qh, name.to_owned()));
        surface.commit();
        keep_alive(surface, toplevel);
    }
    // A window outside any session is placed as usual.
    let (plain, plain_top) = peer.toplevel("plain");
    plain.commit();
    keep_alive(plain, plain_top);
    run.pump(&mut [&mut peer]);

    assert_eq!(peer.position("session restored"), Some(0));
    assert!(peer.position("session created").is_none());
    assert!(peer.app.created.is_none());
    for name in ["main", "aux", "side"] {
        let restored = peer
            .position(&format!("restored {name}"))
            .expect("restored");
        let (configure, _) = peer.first_configure(name).expect("configured");
        assert!(
            restored < configure,
            "{name}: restored precedes its first configure"
        );
    }
    let (_, size) = peer.first_configure("main").unwrap();
    assert_eq!(
        size, "640x480",
        "the first configure carries the saved size"
    );

    let main = run.id("main");
    assert_eq!(run.rect(main), [200, 150, 640, 480]);
    assert_eq!(run.workspace(main), 1);
    assert_eq!(
        run.manager.window_layout(main),
        Some(WindowLayout::Floating)
    );
    assert_ne!(
        run.manager.model().focused(),
        Some(main),
        "not focused on a hidden workspace"
    );
    let aux = run.id("aux");
    assert_eq!(
        run.manager.window_layout(aux),
        Some(WindowLayout::Maximized)
    );
    assert_eq!(run.rect(aux), [0, PANEL, WIDTH, HEIGHT - PANEL]);
    assert_eq!(run.workspace(aux), 0);
    let side = run.id("side");
    assert_eq!(
        run.manager.window_layout(side),
        Some(WindowLayout::Tiled(TileSide::Left))
    );
    // Written, but as in Mutter 51 (whose parser never reads it back) a
    // restored window is not minimized.
    assert!(!run.manager.is_minimized(side));
    let plain = run.id("plain");
    assert!(peer.position("restored plain").is_none());
    assert_eq!(run.workspace(plain), 0);
    assert_eq!(run.manager.model().focused(), Some(plain));
    drop(keep);
}

/// #1644: each quarter comes back as that quarter, not as its half or
/// floating.
#[test]
fn a_restarted_compositor_puts_each_quarter_back() {
    const QUARTERS: [(&str, TileSide); 4] = [
        ("top-left", TileSide::TopLeft),
        ("top-right", TileSide::TopRight),
        ("bottom-left", TileSide::BottomLeft),
        ("bottom-right", TileSide::BottomRight),
    ];
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(&dir);

    let mut run = Session::start(&store);
    let mut peer = run.connect();
    let session = peer.get_session(xdg_session_manager_v1::Reason::Launch, None);
    let qh = peer.qh();
    let mut keep = Vec::new();
    for (name, _) in QUARTERS {
        let (surface, toplevel) = peer.toplevel(name);
        keep.push(session.add_toplevel(&toplevel, name.to_owned(), &qh, name.to_owned()));
        surface.commit();
        keep_alive(surface, toplevel);
    }
    run.pump(&mut [&mut peer]);
    let id = peer.app.created.clone().expect("created carries the id");
    let rects = QUARTERS.map(|(name, side)| {
        let window = run.id(name);
        assert!(run.manager.set_tiled(&mut run.comp.state, window, side));
        run.rect(window)
    });
    run.pump(&mut [&mut peer]);
    run.exit();
    drop(keep);

    let saved = stored(&store);
    let states = QUARTERS.map(|(name, _)| {
        saved["sessions"][&id]["toplevels"][name]["state"]
            .as_u64()
            .expect("a stored state")
    });
    assert_eq!(states[0], 6, "the first number after Mutter's own");
    let distinct: std::collections::BTreeSet<u64> = states.into_iter().collect();
    assert_eq!(distinct.len(), QUARTERS.len(), "{states:?}");

    let mut run = Session::start(&store);
    let mut peer = run.connect();
    let session = peer.get_session(xdg_session_manager_v1::Reason::SessionRestore, Some(&id));
    let qh = peer.qh();
    let mut keep = Vec::new();
    for (name, _) in QUARTERS {
        let (surface, toplevel) = peer.toplevel(name);
        keep.push(session.restore_toplevel(&toplevel, name.to_owned(), &qh, name.to_owned()));
        surface.commit();
        keep_alive(surface, toplevel);
    }
    run.pump(&mut [&mut peer]);
    for ((name, side), rect) in QUARTERS.into_iter().zip(rects) {
        assert!(peer.position(&format!("restored {name}")).is_some());
        let window = run.id(name);
        assert_eq!(
            run.manager.window_layout(window),
            Some(WindowLayout::Tiled(side)),
            "{name}"
        );
        assert_eq!(run.rect(window), rect, "{name}");
    }
    drop(keep);
}

#[test]
fn restoring_a_toplevel_already_mapped_but_not_committed_still_applies() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(&dir);
    let id = first_run(&store);
    let mut run = Session::start(&store);
    let mut peer = run.connect();
    let session = peer.get_session(xdg_session_manager_v1::Reason::Recover, Some(&id));
    let (surface, toplevel) = peer.toplevel("main");
    // The window manager maps the toplevel before the client asks.
    run.pump(&mut [&mut peer]);
    let main = run.id("main");
    assert_ne!(run.rect(main)[..2], [200, 150]);
    let handle = session.restore_toplevel(&toplevel, "main".into(), &peer.qh(), "main".into());
    surface.commit();
    run.pump(&mut [&mut peer]);
    assert!(peer.error().is_none());
    assert!(peer.position("restored main").is_some());
    assert_eq!(run.rect(main), [200, 150, 640, 480]);
    assert_eq!(run.workspace(main), 1);
    drop(handle);
    keep_alive(surface, toplevel);
}

/// A session's workspace wins over scroll mode's `open-on-workspace`
/// (#2006), asked for before the window maps, or after it did and with or
/// without the app id by then.
#[test]
fn a_restored_workspace_wins_over_open_on_workspace() {
    restored_workspace_wins(false);
}

/// It wins over a window rule's workspace (#2007) as well.
#[test]
fn a_restored_workspace_wins_over_a_window_rule() {
    restored_workspace_wins(true);
}

fn restored_workspace_wins(rule: bool) {
    for (mapped_first, late_app_id) in [(false, false), (false, true), (true, false), (true, true)]
    {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir);
        let id = first_run(&store);
        let mut run = Session::start(&store);
        let mut peer = run.connect();
        let (_other, _other_top) = peer.toplevel("other");
        run.pump(&mut [&mut peer]);
        run.manager.set_scroll(&mut run.comp.state, true);
        for workspace in [1, 2, 0] {
            let other = run.id("other");
            assert!(run
                .manager
                .move_to_workspace(&mut run.comp.state, other, workspace));
        }
        let mut key = std::collections::HashMap::new();
        if rule {
            let text = "[{'title': <'/./'>, 'open-on-workspace': <'Code'>}]";
            let rules = gio::glib::Variant::parse(None, text).unwrap();
            let (rules, skipped) = WindowRules::from_raw(&rules.get::<Vec<_>>().unwrap());
            assert!(skipped.is_empty(), "{skipped:?}");
            run.manager.set_window_rules(rules);
        } else {
            key.insert("app.main".to_owned(), "Code".to_owned());
        }
        run.manager
            .set_open_on_workspace(key, ["", "", "Code"].map(String::from).to_vec());
        let session = peer.get_session(xdg_session_manager_v1::Reason::Recover, Some(&id));
        let (surface, toplevel) = peer.toplevel("main");
        if !late_app_id {
            toplevel.set_app_id("app.main".into());
        }
        if mapped_first {
            run.pump(&mut [&mut peer]);
            // A rule waits for the first commit.
            let mapped_on = if late_app_id || rule { 0 } else { 2 };
            assert_eq!(run.workspace(run.id("main")), mapped_on);
        }
        let mut events = tuna_compositor::layout_events::LayoutEvents::default();
        events.observe(run.manager.layout_snapshot());
        let handle = session.restore_toplevel(&toplevel, "main".into(), &peer.qh(), "main".into());
        surface.commit();
        run.pump(&mut [&mut peer]);
        let mut seen = events.observe(run.manager.layout_snapshot());
        toplevel.set_app_id("app.main".into());
        run.pump(&mut [&mut peer]);
        seen.extend(events.observe(run.manager.layout_snapshot()));
        // The session moved it there, not the user.
        assert!(
            !seen.contains(
                &tuna_shell_control::features::layout_event::LayoutEvent::WindowMovedToWorkspace
            ),
            "mapped first {mapped_first}, late app id {late_app_id}: {seen:?}"
        );
        assert!(peer.position("restored main").is_some());
        assert_eq!(
            run.workspace(run.id("main")),
            1,
            "mapped first {mapped_first}, late app id {late_app_id}"
        );
        drop(handle);
        keep_alive(surface, toplevel);
    }
}

/// A session's window stays on the output it opened on, whatever output
/// a window rule names (#2007), asked for before the window maps or after.
#[test]
fn a_restored_session_wins_over_a_window_rules_output() {
    for (mapped_first, late_app_id) in [(false, false), (true, false), (true, true)] {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(&dir);
        let id = first_run(&store);
        let mut run = Session::start(&store);
        run.manager.set_scroll(&mut run.comp.state, true);
        let before = run.comp.state.output_slices();
        run.comp.state.add_output("secondary", None, 1024, 768);
        run.comp.state.set_output_location("secondary", (1280, 0));
        run.manager
            .relocate_for_monitors_changed(&run.comp.state, &before);
        run.manager.reapply_derived_layouts(&mut run.comp.state);
        let by = if late_app_id {
            "app-id': <'app.main"
        } else {
            "title': <'main"
        };
        let text = format!("[{{'{by}'>, 'open-on-output': <'secondary'>}}]");
        let rules = gio::glib::Variant::parse(None, &text).unwrap();
        let (rules, skipped) = WindowRules::from_raw(&rules.get::<Vec<_>>().unwrap());
        assert!(skipped.is_empty(), "{skipped:?}");
        run.manager.set_window_rules(rules);
        let mut peer = run.connect();
        let session = peer.get_session(xdg_session_manager_v1::Reason::Recover, Some(&id));
        let (surface, toplevel) = peer.toplevel("main");
        if mapped_first {
            run.pump(&mut [&mut peer]);
        }
        let handle = session.restore_toplevel(&toplevel, "main".into(), &peer.qh(), "main".into());
        if late_app_id {
            toplevel.set_app_id("app.main".into());
        }
        surface.commit();
        run.pump(&mut [&mut peer]);
        let main = run.id("main");
        let on = |output: &str| {
            run.manager
                .strips_summary()
                .as_array()
                .unwrap()
                .iter()
                .filter(|strip| strip["output"] == output)
                .any(|strip| strip["columns"].to_string().contains(&main.to_string()))
        };
        assert!(
            !on("secondary"),
            "mapped first {mapped_first}, late app id {late_app_id}"
        );
        assert!(
            on("tuna-0"),
            "mapped first {mapped_first}, late app id {late_app_id}"
        );
        drop(handle);
        keep_alive(surface, toplevel);
    }
}

/// Windows of a second output go back to it wherever it stands at the next
/// login, and stay reachable without it (#4017).
#[test]
fn windows_follow_their_output_when_monitors_are_rearranged_or_gone() {
    type Outputs<'a> = &'a [(&'a str, (i32, i32), (i32, i32))];
    fn start(store: &Path, outputs: Outputs<'_>, primary: &str) -> Session {
        let mut run = Session::start(store);
        for (name, loc, (w, h)) in outputs {
            if *name != "tuna-0" {
                run.comp.state.add_output(name, None, *w, *h);
            }
            run.comp.state.set_output_location(name, *loc);
        }
        assert!(run.comp.state.set_primary(primary) || primary == "tuna-0");
        run
    }
    let names = ["left", "float", "max"];
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(&dir);
    let beside: Outputs = &[
        ("tuna-0", (0, 0), (WIDTH, HEIGHT)),
        ("second", (WIDTH, 0), (1024, 768)),
    ];
    let mut run = start(&store, beside, "tuna-0");
    let mut peer = run.connect();
    let session = peer.get_session(xdg_session_manager_v1::Reason::Launch, None);
    let qh = peer.qh();
    let mut keep = Vec::new();
    for name in names {
        let (surface, toplevel) = peer.toplevel(name);
        keep.push(session.add_toplevel(&toplevel, name.to_owned(), &qh, name.to_owned()));
        surface.commit();
        keep_alive(surface, toplevel);
    }
    run.pump(&mut [&mut peer]);
    let id = peer.app.created.clone().unwrap();
    for (name, x, y) in [("left", 100, 100), ("float", 1400, 150), ("max", 1500, 200)] {
        let window = run.id(name);
        let [from_x, from_y, _, _] = run.rect(window);
        assert!(run.manager.move_window(window, x - from_x, y - from_y));
        assert!(run.manager.resize_window(window, 500, 400));
    }
    let max = run.id("max");
    assert!(run.manager.set_maximized(&mut run.comp.state, max, true));
    run.pump(&mut [&mut peer]);
    assert_eq!(run.rect(run.id("float")), [1400, 150, 500, 400]);
    let [x, _, w, _] = run.rect(max);
    assert_eq!((x, w), (WIDTH, 1024), "maximized on the second output");
    assert_eq!(run.exit(), 3);
    let saved = std::fs::read(&store).unwrap();

    // Where the outputs stand at the next login, the primary one, and then
    // where `left` and `float` are and the output `max` covers.
    type Case<'a> = (&'a str, Outputs<'a>, &'a str, [[i32; 2]; 2], [i32; 2]);
    let cases: [Case; 5] = [
        (
            "unchanged",
            beside,
            "tuna-0",
            [[100, 100], [1400, 150]],
            [WIDTH, 1024],
        ),
        (
            "the second one is on the left now",
            &[
                ("tuna-0", (1024, 0), (WIDTH, HEIGHT)),
                ("second", (0, 0), (1024, 768)),
            ],
            "tuna-0",
            [[1124, 100], [120, 150]],
            [0, 1024],
        ),
        (
            "the second one is primary now",
            beside,
            "second",
            [[100, 100], [1400, 150]],
            [WIDTH, 1024],
        ),
        (
            "the second one has another scale",
            &[
                ("tuna-0", (0, 0), (WIDTH, HEIGHT)),
                ("second", (WIDTH, 0), (683, 512)),
            ],
            "tuna-0",
            [[100, 100], [1400, 150]],
            [WIDTH, 683],
        ),
        (
            "the second one is gone",
            &[("tuna-0", (0, 0), (WIDTH, HEIGHT))],
            "tuna-0",
            [[100, 100], [WIDTH - 500, 150]],
            [0, WIDTH],
        ),
    ];
    for (what, outputs, primary, [left, float], covered) in cases {
        std::fs::write(&store, &saved).unwrap();
        let mut run = start(&store, outputs, primary);
        let mut peer = run.connect();
        let session = peer.get_session(xdg_session_manager_v1::Reason::SessionRestore, Some(&id));
        let qh = peer.qh();
        let mut keep = Vec::new();
        for name in names {
            let (surface, toplevel) = peer.toplevel(name);
            keep.push(session.restore_toplevel(&toplevel, name.into(), &qh, name.into()));
            surface.commit();
            keep_alive(surface, toplevel);
        }
        run.pump(&mut [&mut peer]);
        let at = |name: &str| run.rect(run.id(name));
        assert_eq!(at("left"), [left[0], left[1], 500, 400], "{what}");
        assert_eq!(at("float"), [float[0], float[1], 500, 400], "{what}");
        let [x, _, w, _] = at("max");
        assert_eq!([x, w], covered, "{what}");
    }
}

#[test]
fn windows_record_their_state_when_they_close_not_when_their_session_goes() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(&dir);
    let mut run = Session::start(&store);
    let mut peer = run.connect();
    let session = peer.get_session(xdg_session_manager_v1::Reason::Launch, None);
    let qh = peer.qh();
    let (one, one_xdg, one_top) = peer.window("one");
    let one_handle = session.add_toplevel(&one_top, "one".into(), &qh, "one".into());
    one.commit();
    let (two, two_top) = peer.toplevel("two");
    let two_handle = session.add_toplevel(&two_top, "two".into(), &qh, "two".into());
    two.commit();
    run.pump(&mut [&mut peer]);
    let id = peer.app.created.clone().unwrap();
    let first = run.id("one");
    let [x, y, _, _] = run.rect(first);
    assert!(run.manager.move_window(first, 300 - x, 200 - y));
    assert!(run.manager.resize_window(first, 500, 400));
    assert!(run.comp.state.window_sessions().save_deadline().is_none());

    // Closing a window records it (Mutter's unmanage) and schedules the
    // write three seconds out.
    let before = std::time::Instant::now();
    one_handle.destroy();
    one_top.destroy();
    one_xdg.destroy();
    one.destroy();
    run.pump(&mut [&mut peer]);
    let one = run
        .comp
        .state
        .window_sessions()
        .store()
        .toplevel(&id, "one")
        .cloned();
    assert_eq!(
        one.and_then(|t| t.floating_rect)
            .map(|r| (r.loc.x, r.loc.y, r.size.w, r.size.h)),
        Some((300, 200, 500, 400))
    );
    let due = run
        .comp
        .state
        .window_sessions()
        .save_deadline()
        .expect("a save is due");
    assert!(due >= before + tuna_compositor::xdg_session::SAVE_DELAY);
    run.comp
        .state
        .window_sessions_mut()
        .save_if_due(std::time::Instant::now());
    assert!(!store.exists(), "not before the delay");

    // The client goes away with its window still open: as in Mutter 51,
    // the session object detaches its toplevels before they go, so the
    // window's last state is not recorded.
    let second = run.id("two");
    assert!(run.manager.set_maximized(&mut run.comp.state, second, true));
    drop(two_handle);
    drop(peer);
    run.pump(&mut []);
    assert!(run.manager.model().windows().next().is_none());
    assert!(run
        .comp
        .state
        .window_sessions()
        .store()
        .toplevel(&id, "two")
        .is_none());
    run.comp
        .state
        .window_sessions_mut()
        .save_if_due(due + std::time::Duration::from_millis(1));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !store.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let saved = stored(&store);
    assert_eq!(
        saved["sessions"][&id]["toplevels"]["one"]["floating-rect"],
        serde_json::json!([300, 200, 500, 400])
    );
    assert!(saved["sessions"][&id]["toplevels"].get("two").is_none());
    assert_eq!(
        run.exit(),
        0,
        "a client that left first has nothing recorded"
    );
}

#[test]
fn unknown_ids_start_new_sessions_and_removal_forgets() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(&dir);
    let id = first_run(&store);
    let mut run = Session::start(&store);
    let mut peer = run.connect();
    let unknown = peer.get_session(
        xdg_session_manager_v1::Reason::SessionRestore,
        Some("not-a-session"),
    );
    run.pump(&mut [&mut peer]);
    let fresh = peer
        .app
        .created
        .clone()
        .expect("an unknown id is a new session");
    assert_ne!(fresh, "not-a-session");
    assert_ne!(fresh, id);
    unknown.destroy();

    // remove_toplevel forgets one name, rename carries another's state.
    let session = peer.get_session(xdg_session_manager_v1::Reason::SessionRestore, Some(&id));
    let qh = peer.qh();
    let (aux, aux_top) = peer.toplevel("aux");
    let aux_handle = session.restore_toplevel(&aux_top, "aux".into(), &qh, "aux".into());
    aux.commit();
    run.pump(&mut [&mut peer]);
    aux_handle.rename("aux-renamed".into());
    session.remove_toplevel("side".into());
    run.pump(&mut [&mut peer]);
    let sessions = run.comp.state.window_sessions().store();
    assert!(sessions.toplevel(&id, "side").is_none());
    assert!(sessions.toplevel(&id, "aux").is_none());
    assert_eq!(
        sessions.toplevel(&id, "aux-renamed").map(|t| t.state),
        Some(tuna_compositor::xdg_session::WindowState::Maximized)
    );

    // remove deletes the session: its id starts afresh next time.
    session.remove();
    run.pump(&mut [&mut peer]);
    assert!(!run.comp.state.window_sessions().store().contains(&id));
    peer.app.created = None;
    let _again = peer.get_session(xdg_session_manager_v1::Reason::SessionRestore, Some(&id));
    run.pump(&mut [&mut peer]);
    assert!(peer.app.created.as_deref().is_some_and(|new| new != id));
    assert!(peer.error().is_none());
    keep_alive(aux, aux_top);
}

#[test]
fn another_client_takes_a_session_over_and_the_same_client_cannot_twice() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(&dir);
    let id = first_run(&store);
    let mut run = Session::start(&store);
    let mut old = run.connect();
    let _held = old.get_session(xdg_session_manager_v1::Reason::SessionRestore, Some(&id));
    let mut new = run.connect();
    let _taken = new.get_session(xdg_session_manager_v1::Reason::SessionRestore, Some(&id));
    run.pump(&mut [&mut old, &mut new]);
    assert!(old.position("session replaced").is_some());
    assert!(new.position("session restored").is_some());
    assert!(old.error().is_none() && new.error().is_none());

    let _twice = new.get_session(xdg_session_manager_v1::Reason::SessionRestore, Some(&id));
    run.pump(&mut [&mut new]);
    assert_eq!(
        new.error(),
        Some((
            "xdg_session_manager_v1".into(),
            xdg_session_manager_v1::Error::InUse as u32
        ))
    );
}

/// One client's protocol error: `act` gets a fresh client holding the
/// restored session.
fn session_error(
    act: impl FnOnce(&mut Session, &mut Peer, &XdgSessionV1),
) -> Option<(String, u32)> {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(&dir);
    let id = first_run(&store);
    let mut run = Session::start(&store);
    let mut peer = run.connect();
    let session = peer.get_session(xdg_session_manager_v1::Reason::SessionRestore, Some(&id));
    run.pump(&mut [&mut peer]);
    act(&mut run, &mut peer, &session);
    run.pump(&mut [&mut peer]);
    peer.error()
}

#[test]
fn session_requests_raise_mutters_protocol_errors() {
    let name_in_use = Some((
        "xdg_session_v1".to_owned(),
        xdg_session_v1::Error::NameInUse as u32,
    ));
    // add_toplevel may not take a name the session already knows.
    let known = session_error(|_, peer, session| {
        let (surface, toplevel) = peer.toplevel("main");
        session.add_toplevel(&toplevel, "main".into(), &peer.qh(), "main".into());
        keep_alive(surface, toplevel);
    });
    assert_eq!(known, name_in_use);
    // Nor may two toplevels hold one name.
    let twice = session_error(|_, peer, session| {
        let qh = peer.qh();
        let (a, a_top) = peer.toplevel("a");
        let (b, b_top) = peer.toplevel("b");
        session.add_toplevel(&a_top, "fresh".into(), &qh, "a".into());
        session.restore_toplevel(&b_top, "fresh".into(), &qh, "b".into());
        keep_alive(a, a_top);
        keep_alive(b, b_top);
    });
    assert_eq!(twice, name_in_use);
    // A toplevel joins a session once.
    let added = session_error(|_, peer, session| {
        let qh = peer.qh();
        let (a, a_top) = peer.toplevel("a");
        session.add_toplevel(&a_top, "first".into(), &qh, "a".into());
        session.add_toplevel(&a_top, "second".into(), &qh, "a".into());
        keep_alive(a, a_top);
    });
    assert_eq!(
        added,
        Some((
            "xdg_session_v1".into(),
            xdg_session_v1::Error::AlreadyAdded as u32
        ))
    );
    // Restoring comes before the first commit.
    let mapped = session_error(|run, peer, session| {
        let (surface, toplevel) = peer.toplevel("main");
        surface.commit();
        run.pump(&mut [&mut *peer]);
        session.restore_toplevel(&toplevel, "main".into(), &peer.qh(), "main".into());
        keep_alive(surface, toplevel);
    });
    assert_eq!(
        mapped,
        Some((
            "xdg_session_v1".into(),
            xdg_session_v1::Error::AlreadyMapped as u32
        ))
    );
}

#[test]
fn the_global_is_advertised_at_mutters_version() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = Session::start(&store_in(&dir));
    let peer = run.connect();
    assert!(peer
        .app
        .globals
        .contains(&("xdg_session_manager_v1".to_owned(), 1)));
    // Nothing happened: nothing is written.
    run.exit();
    assert!(!store_in(&dir).exists());
}

/// GTK's quit (#1631): the app closes its last window and exits at once,
/// so the compositor reads the toplevel's destruction and the client's
/// disconnect in one dispatch, before the window manager unmanages the
/// window. The window was closed while its session was live, so its
/// state is recorded, as Mutter records it when the destroyed toplevel's
/// window is unmanaged ahead of the session object.
#[test]
fn a_window_closed_just_before_its_client_exits_is_still_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(&dir);
    let id = first_run(&store);
    let mut run = Session::start(&store);
    let mut peer = run.connect();
    let session = peer.get_session(xdg_session_manager_v1::Reason::Launch, Some(&id));
    let qh = peer.qh();
    let (main, main_xdg, main_top) = peer.window("main");
    let _handle = session.restore_toplevel(&main_top, "main".into(), &qh, "main".into());
    main.commit();
    run.pump(&mut [&mut peer]);
    let window = run.id("main");
    assert_eq!(run.rect(window), [200, 150, 640, 480]);
    assert!(run.manager.set_maximized(&mut run.comp.state, window, true));
    run.pump(&mut [&mut peer]);

    // Close and exit with no dispatch in between.
    main_top.destroy();
    main_xdg.destroy();
    main.destroy();
    peer.conn.flush().unwrap();
    drop(session);
    drop(peer);
    run.pump(&mut []);
    assert!(run.manager.model().windows().next().is_none());
    let main = run
        .comp
        .state
        .window_sessions()
        .store()
        .toplevel(&id, "main")
        .cloned()
        .expect("main stays stored");
    assert_eq!(
        main.state,
        tuna_compositor::xdg_session::WindowState::Maximized,
        "the close is recorded: {main:?}"
    );
    assert_eq!(
        main.floating_rect
            .map(|r| (r.loc.x, r.loc.y, r.size.w, r.size.h)),
        Some((200, 150, 640, 480))
    );
}

/// A new session's id as `peer` hears it, after asking for `requested`.
fn open_session(
    run: &mut Session,
    peer: &mut Peer,
    requested: Option<&str>,
) -> (XdgSessionV1, String) {
    peer.app.created = None;
    let before = peer.app.events.len();
    let session = peer.get_session(xdg_session_manager_v1::Reason::SessionRestore, requested);
    run.pump(&mut [peer]);
    assert!(peer.error().is_none(), "{:?}", peer.error());
    let id = match peer.app.created.clone() {
        Some(id) => id,
        None => {
            assert_eq!(
                peer.app.events[before..].first().map(String::as_str),
                Some("session restored")
            );
            requested.unwrap().to_owned()
        }
    };
    (session, id)
}

/// Flatpak isolation of window sessions (#1633, a deliberate difference
/// from Mutter 51, which lets any client holding an id take the session
/// over): a session created inside a `wp_security_context_v1` context
/// is stored with its sandbox engine and app id, and opens again only for
/// a client of the same sandbox; an unsandboxed session opens only for an
/// unsandboxed client. Every other claim is an unknown id: a new session,
/// `created`, no error and no `replaced` to the holder. The clients
/// connect through real security-context listeners on private sockets.
#[test]
fn a_session_id_from_another_app_or_sandbox_opens_a_new_session() {
    let dir = tempfile::tempdir().unwrap();
    let sockets = tempfile::tempdir().unwrap();
    let store = store_in(&dir);
    const NOTES: &str = "org.example.Notes";

    // First login: a Flatpak app and a host app each keep a window.
    let mut run = Session::start(&store);
    let mut engine = run.connect();
    let mut notes = run.connect_sandboxed(&mut engine, sockets.path(), "org.flatpak", Some(NOTES));
    let mut host = run.connect();
    let mut anonymous = run.connect_sandboxed(&mut engine, sockets.path(), "org.flatpak", None);
    let (notes_session, notes_id) = open_session(&mut run, &mut notes, None);
    let (host_session, host_id) = open_session(&mut run, &mut host, None);
    let (_anonymous_session, anonymous_id) = open_session(&mut run, &mut anonymous, None);
    let mut keep = Vec::new();
    for (peer, session, title) in [
        (&notes, &notes_session, "notes"),
        (&host, &host_session, "host"),
    ] {
        let (surface, toplevel) = peer.toplevel(title);
        keep.push(session.add_toplevel(&toplevel, "main".into(), &peer.qh(), "main".into()));
        surface.commit();
        keep_alive(surface, toplevel);
    }
    run.pump(&mut [&mut notes, &mut host]);
    let window = run.id("notes");
    assert!(run.manager.set_maximized(&mut run.comp.state, window, true));
    run.pump(&mut [&mut notes, &mut host]);
    run.exit();
    let saved = stored(&store);
    assert_eq!(
        saved["sessions"][&notes_id]["sandbox"],
        serde_json::json!({"engine": "org.flatpak", "app-id": NOTES})
    );
    assert!(saved["sessions"][&host_id].get("sandbox").is_none());
    assert_eq!(
        saved["sessions"][&anonymous_id]["sandbox"],
        serde_json::json!({})
    );
    drop(keep);

    // Next login: everyone presents every id.
    let mut run = Session::start(&store);
    let mut engine = run.connect();
    let mut mail = run.connect_sandboxed(
        &mut engine,
        sockets.path(),
        "org.flatpak",
        Some("org.example.Mail"),
    );
    let mut snap = run.connect_sandboxed(&mut engine, sockets.path(), "io.snapcraft", Some(NOTES));
    let mut anonymous = run.connect_sandboxed(&mut engine, sockets.path(), "org.flatpak", None);
    let mut notes = run.connect_sandboxed(&mut engine, sockets.path(), "org.flatpak", Some(NOTES));
    let mut host = run.connect();
    let refused = |run: &mut Session, peer: &mut Peer, id: &str, case: &str| {
        let (session, got) = open_session(run, peer, Some(id));
        assert_ne!(got, id, "{case}: a new session");
        assert!(
            !peer.app.events.iter().any(|e| e == "session restored"),
            "{case}"
        );
        session.destroy();
        run.pump(&mut [peer]);
    };
    refused(
        &mut run,
        &mut mail,
        &notes_id,
        "another app presents the app's id (spoof)",
    );
    refused(
        &mut run,
        &mut snap,
        &notes_id,
        "the same app id under another sandbox engine",
    );
    refused(
        &mut run,
        &mut host,
        &notes_id,
        "an unsandboxed client presents a sandboxed session's id",
    );
    refused(
        &mut run,
        &mut notes,
        &host_id,
        "a sandboxed client presents an unsandboxed session's id",
    );
    refused(
        &mut run,
        &mut anonymous,
        &notes_id,
        "a context with no app id",
    );
    refused(
        &mut run,
        &mut host,
        &anonymous_id,
        "nobody reopens a session created with no app id",
    );

    // The owners get theirs back.
    let (notes_session, got) = open_session(&mut run, &mut notes, Some(&notes_id));
    assert_eq!(got, notes_id);
    let qh = notes.qh();
    let (surface, toplevel) = notes.toplevel("notes");
    let _handle = notes_session.restore_toplevel(&toplevel, "main".into(), &qh, "main".into());
    surface.commit();
    run.pump(&mut [&mut notes]);
    assert!(
        notes.position("restored main").is_some(),
        "{:?}",
        notes.app.events
    );
    let window = run.id("notes");
    assert_eq!(
        run.rect(window),
        [0, PANEL, WIDTH, HEIGHT - PANEL],
        "back maximized"
    );
    let (_host_session, got) = open_session(&mut run, &mut host, Some(&host_id));
    assert_eq!(got, host_id);

    // A spoof while the owner holds it neither takes it nor tells the
    // owner anything.
    let (_spoof, got) = open_session(&mut run, &mut mail, Some(&notes_id));
    assert_ne!(got, notes_id);
    run.pump(&mut [&mut notes, &mut mail]);
    assert!(notes.position("session replaced").is_none());
    assert!(notes.error().is_none() && mail.error().is_none());
    // Another instance of the same app does take it over, as in Mutter.
    let mut second = run.connect_sandboxed(&mut engine, sockets.path(), "org.flatpak", Some(NOTES));
    let (_taken, got) = open_session(&mut run, &mut second, Some(&notes_id));
    assert_eq!(got, notes_id);
    run.pump(&mut [&mut notes, &mut second]);
    assert!(notes.position("session replaced").is_some());
    keep_alive(surface, toplevel);
}

/// Matching rule 5 of docs/design/session-restore.md: a saved workspace
/// index past the last workspace under GNOME's dynamic workspaces.
#[test]
fn a_saved_workspace_past_the_last_one_lands_after_the_last_non_empty_one() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(&dir);
    std::fs::create_dir_all(store.parent().unwrap()).unwrap();
    std::fs::write(
        &store,
        r#"{"version":1,"sessions":{"far":{"version":1,"last-used":1,"toplevels":{
            "main":{"state":1,"floating-rect":[200,150,640,480],"workspace":5}}}}}"#,
    )
    .unwrap();
    let mut run = Session::start(&store);
    let mut peer = run.connect();
    let session = peer.get_session(xdg_session_manager_v1::Reason::Launch, Some("far"));
    let qh = peer.qh();
    let (other, other_top) = peer.toplevel("other");
    other.commit();
    run.pump(&mut [&mut peer]);
    let (main, main_top) = peer.toplevel("main");
    let _handle = session.restore_toplevel(&main_top, "main".into(), &qh, "main".into());
    main.commit();
    run.pump(&mut [&mut peer]);
    let window = run.id("main");
    // Applied as saved, then the runtime's per-frame compaction of dynamic
    // workspaces closes the gap: the window ends one past the last
    // workspace holding a window, as when a window is moved there.
    assert_eq!(run.workspace(window), 5);
    for _ in 0..3 {
        run.manager.reconcile_dynamic_workspaces(
            false,
            std::time::Duration::ZERO,
            (WIDTH, HEIGHT),
            tuna_shell_control::motion::MotionPolicy::default(),
        );
    }
    assert_eq!(run.workspace(run.id("other")), 0);
    assert_eq!(run.workspace(window), 1);
    assert_eq!(run.rect(window), [200, 150, 640, 480]);
    assert!(peer.position("restored main").is_some());
    keep_alive(main, main_top);
    keep_alive(other, other_top);
}
