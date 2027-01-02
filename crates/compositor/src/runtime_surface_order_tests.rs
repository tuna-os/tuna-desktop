//! Surface trees in scene order: a parent between the subsurfaces its
//! client placed below and above it (`wl_subsurface.place_below` /
//! `place_above`), in every scene that draws one.
//!
//! Smithay's `render_elements_from_surface_tree` returns a tree front to
//! back. The window, popup and layer scenes append trees bottom to top and
//! reverse once ([`crate::layer::front_to_back`]), so each tree goes in
//! through [`surface_tree_bottom_to_top`]; a drag icon is a single tree
//! drawn in Smithay's order. Real clients over socketpairs and Smithay's
//! test renderer, so no GL is needed.

use super::*;
use smithay::backend::renderer::element::{solid, Element, Id};
use smithay::backend::renderer::test::DummyRenderer;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use wayland_client::{
    protocol::{
        wl_buffer::WlBuffer,
        wl_callback::WlCallback,
        wl_compositor::WlCompositor,
        wl_region::WlRegion,
        wl_registry::{self, WlRegistry},
        wl_shm::{Format, WlShm},
        wl_shm_pool::WlShmPool,
        wl_subcompositor::WlSubcompositor,
        wl_subsurface::WlSubsurface,
        wl_surface::WlSurface,
    },
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1,
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};
use wayland_protocols::xdg::dialog::v1::client::{
    xdg_dialog_v1::XdgDialogV1, xdg_wm_dialog_v1::XdgWmDialogV1,
};
use wayland_protocols::xdg::shell::client::{
    xdg_popup::{self, XdgPopup},
    xdg_positioner::{Anchor, Gravity, XdgPositioner},
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::XdgToplevel,
    xdg_wm_base::{self, XdgWmBase},
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1},
};

const PUMP_ROUNDS: usize = 200;

#[derive(Default)]
struct Globals {
    compositor: Option<WlCompositor>,
    subcompositor: Option<WlSubcompositor>,
    shm: Option<WlShm>,
    xdg_base: Option<XdgWmBase>,
    layer_shell: Option<ZwlrLayerShellV1>,
    dialogs: Option<XdgWmDialogV1>,
    effects: Option<ExtBackgroundEffectManagerV1>,
    synced: bool,
    /// `xdg_surface` configures acked so far.
    configures: u32,
    popup_configured: bool,
    layer_configured: bool,
}

impl Dispatch<WlRegistry, ()> for Globals {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: <WlRegistry as Proxy>::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        match interface.as_str() {
            "wl_compositor" => state.compositor = Some(registry.bind(name, version.min(6), qh, ())),
            "wl_subcompositor" => state.subcompositor = Some(registry.bind(name, 1, qh, ())),
            "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
            "xdg_wm_base" => state.xdg_base = Some(registry.bind(name, version.min(6), qh, ())),
            "xdg_wm_dialog_v1" => state.dialogs = Some(registry.bind(name, 1, qh, ())),
            "ext_background_effect_manager_v1" => {
                state.effects = Some(registry.bind(name, 1, qh, ()))
            }
            "zwlr_layer_shell_v1" => {
                state.layer_shell = Some(registry.bind(name, version.min(4), qh, ()))
            }
            _ => {}
        }
    }
}

impl Dispatch<WlCallback, ()> for Globals {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        _: <WlCallback as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.synced = true;
    }
}

impl Dispatch<XdgWmBase, ()> for Globals {
    fn event(
        _: &mut Self,
        base: &XdgWmBase,
        event: <XdgWmBase as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for Globals {
    fn event(
        state: &mut Self,
        xdg: &XdgSurface,
        event: <XdgSurface as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            state.configures += 1;
        }
    }
}

impl Dispatch<XdgPopup, ()> for Globals {
    fn event(
        state: &mut Self,
        _: &XdgPopup,
        event: <XdgPopup as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_popup::Event::Configure { .. } = event {
            state.popup_configured = true;
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for Globals {
    fn event(
        state: &mut Self,
        layer: &ZwlrLayerSurfaceV1,
        event: <ZwlrLayerSurfaceV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure { serial, .. } = event {
            layer.ack_configure(serial);
            state.layer_configured = true;
        }
    }
}

macro_rules! empty {
    ($($t:ty),* $(,)?) => {$(
        impl Dispatch<$t, ()> for Globals {
            fn event(
                _: &mut Self,
                _: &$t,
                _: <$t as Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }
    )*};
}
empty!(
    WlCompositor,
    WlSubcompositor,
    WlSubsurface,
    WlSurface,
    WlShm,
    WlShmPool,
    WlBuffer,
    XdgToplevel,
    XdgPositioner,
    ZwlrLayerShellV1,
    XdgWmDialogV1,
    XdgDialogV1,
    WlRegion,
    ExtBackgroundEffectManagerV1,
    ExtBackgroundEffectSurfaceV1,
);

/// One client connection.
struct Peer {
    conn: Connection,
    queue: EventQueue<Globals>,
    qh: QueueHandle<Globals>,
    globals: Globals,
    server: smithay::reexports::wayland_server::Client,
    /// Shm backing, open for as long as the test runs.
    files: Vec<std::fs::File>,
}

impl Peer {
    /// An application client, or with `shell` the supervised shell (the
    /// one client offered layer-shell).
    fn new(comp: &mut crate::TestCompositor, shell: bool) -> Self {
        let (server, stream) = UnixStream::pair().unwrap();
        let server = if shell {
            comp.add_shell_client(server)
        } else {
            comp.add_client(server)
        };
        let conn = Connection::from_socket(stream).unwrap();
        let queue = conn.new_event_queue();
        let qh = queue.handle();
        conn.display().get_registry(&qh, ());
        Self {
            conn,
            queue,
            qh,
            globals: Globals::default(),
            server,
            files: Vec::new(),
        }
    }

    fn surface(&self) -> WlSurface {
        self.globals
            .compositor
            .as_ref()
            .unwrap()
            .create_surface(&self.qh, ())
    }

    /// Attach and commit a `width`x`height` shm buffer of a pool of its own.
    fn draw(&mut self, surface: &WlSurface, width: i32, height: i32) {
        self.fill(surface, width, height, [0; 4]);
    }

    /// The same, every pixel `bgra`.
    fn fill(&mut self, surface: &WlSurface, width: i32, height: i32, bgra: [u8; 4]) {
        let pixels = bgra.repeat((width * height) as usize);
        self.fill_bytes(surface, width, height, &pixels);
    }

    /// The same from `pixels`, BGRA rows.
    fn fill_bytes(&mut self, surface: &WlSurface, width: i32, height: i32, pixels: &[u8]) {
        self.fill_damaged(surface, (width, height), pixels, (0, 0, width, height));
    }

    /// [`Self::fill_bytes`], damaging only `damage` (x, y, width, height).
    fn fill_damaged(
        &mut self,
        surface: &WlSurface,
        (width, height): (i32, i32),
        pixels: &[u8],
        damage: (i32, i32, i32, i32),
    ) {
        let stride = width * 4;
        let mut file = tempfile::tempfile().unwrap();
        std::io::Write::write_all(&mut file, pixels).unwrap();
        let pool = self.globals.shm.as_ref().unwrap().create_pool(
            file.as_fd(),
            stride * height,
            &self.qh,
            (),
        );
        let buffer = pool.create_buffer(0, width, height, stride, Format::Argb8888, &self.qh, ());
        pool.destroy();
        self.files.push(file);
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(damage.0, damage.1, damage.2, damage.3);
        surface.commit();
    }

    /// The compositor's handle for a client surface.
    fn server_surface(
        &self,
        comp: &crate::TestCompositor,
        surface: &WlSurface,
    ) -> smithay::reexports::wayland_server::protocol::wl_surface::WlSurface {
        self.server
            .object_from_protocol_id(&comp.display.handle(), surface.id().protocol_id())
            .expect("server surface")
    }

    /// The element id the compositor draws `surface` under.
    fn id(&self, comp: &crate::TestCompositor, surface: &WlSurface) -> Id {
        Id::from_wayland_resource(&self.server_surface(comp, surface))
    }

    /// Give `parent` a subsurface placed below it and one placed above it
    /// (the one below made first, so the default stacking would put it
    /// above), each drawn and waiting for the parent's commit, which then
    /// draws the parent: `(below, above)`.
    fn subsurfaces(&mut self, parent: &WlSurface) -> (WlSurface, WlSurface) {
        let subcompositor = self.globals.subcompositor.clone().unwrap();
        let below = self.surface();
        let below_sub = subcompositor.get_subsurface(&below, parent, &self.qh, ());
        below_sub.set_position(4, 4);
        below_sub.place_below(parent);
        let above = self.surface();
        let above_sub = subcompositor.get_subsurface(&above, parent, &self.qh, ());
        above_sub.set_position(8, 8);
        above_sub.place_above(parent);
        self.draw(&below, 16, 16);
        self.draw(&above, 16, 16);
        self.draw(parent, 64, 48);
        (below, above)
    }
}

/// An application client and the shell, connected to one compositor.
struct Session {
    comp: crate::TestCompositor,
    manager: crate::windows::WindowManager,
    app: Peer,
    shell: Peer,
}

impl Session {
    fn new() -> Self {
        let mut comp = crate::TestCompositor::new();
        let manager = comp.window_manager();
        let app = Peer::new(&mut comp, false);
        let shell = Peer::new(&mut comp, true);
        let mut session = Self {
            comp,
            manager,
            app,
            shell,
        };
        session.pump(|s| {
            let g = &s.app.globals;
            g.compositor.is_some()
                && g.subcompositor.is_some()
                && g.shm.is_some()
                && g.xdg_base.is_some()
                && s.shell.globals.layer_shell.is_some()
                && s.shell.globals.subcompositor.is_some()
                && s.shell.globals.shm.is_some()
        });
        session
    }

    /// Dispatch both clients and the compositor (the manager maps
    /// toplevels and sends their first configure) until `done`.
    fn pump(&mut self, done: impl Fn(&Self) -> bool) {
        for _ in 0..PUMP_ROUNDS {
            for peer in [&mut self.app, &mut self.shell] {
                peer.queue.flush().unwrap();
            }
            self.comp.pump();
            self.manager.reconcile(&mut self.comp.state);
            self.comp.pump();
            for peer in [&mut self.app, &mut self.shell] {
                if let Some(guard) = peer.queue.prepare_read() {
                    guard.read().unwrap();
                }
                peer.queue.dispatch_pending(&mut peer.globals).unwrap();
            }
            if done(self) {
                return;
            }
        }
        panic!("pump budget exhausted");
    }

    fn roundtrip(&mut self) {
        for peer in [&mut self.app, &mut self.shell] {
            peer.globals.synced = false;
            peer.conn.display().sync(&peer.qh, ());
        }
        self.pump(|s| s.app.globals.synced && s.shell.globals.synced);
        for peer in [&self.app, &self.shell] {
            assert!(
                peer.conn.protocol_error().is_none(),
                "{:?}",
                peer.conn.protocol_error()
            );
        }
    }

    /// A mapped toplevel with its two subsurfaces: its tree as the window
    /// scene appends it, the ids of (below, parent, above), the parent and
    /// its xdg_surface (a popup's parent).
    fn window(&mut self) -> (Vec<Id>, [Id; 3], WlSurface, XdgSurface) {
        let surface = self.app.surface();
        let xdg =
            self.app
                .globals
                .xdg_base
                .as_ref()
                .unwrap()
                .get_xdg_surface(&surface, &self.app.qh, ());
        let toplevel = xdg.get_toplevel(&self.app.qh, ());
        toplevel.set_app_id("org.example.Subsurfaces".into());
        surface.commit();
        self.pump(|s| s.app.globals.configures >= 1);
        let (below, above) = self.app.subsurfaces(&surface);
        self.roundtrip();
        let tree = self.bottom_to_top(false, &surface);
        let ids = self.ids(false, [&below, &surface, &above]);
        (tree, ids, surface, xdg)
    }

    fn ids(&self, shell: bool, surfaces: [&WlSurface; 3]) -> [Id; 3] {
        let peer = if shell { &self.shell } else { &self.app };
        surfaces.map(|surface| peer.id(&self.comp, surface))
    }

    /// `surface`'s tree as a scene appends it, bottom to top.
    fn bottom_to_top(&self, shell: bool, surface: &WlSurface) -> Vec<Id> {
        let peer = if shell { &self.shell } else { &self.app };
        let server = peer.server_surface(&self.comp, surface);
        ids(&surface_tree_bottom_to_top(
            &mut DummyRenderer,
            &server,
            (0, 0).into(),
            1.0,
            1.0,
        ))
    }
}

fn ids<E: Element>(elements: &[E]) -> Vec<Id> {
    elements.iter().map(|e| e.id().clone()).collect()
}

#[test]
fn a_window_draws_its_subsurfaces_on_either_side_of_it() {
    let mut s = Session::new();
    let (tree, [below, parent, above], surface, _xdg) = s.window();
    // The premise: Smithay hands a tree over front to back.
    let server = s.app.server_surface(&s.comp, &surface);
    let smithay: Vec<WaylandSurfaceRenderElement<DummyRenderer>> =
        render_elements_from_surface_tree(
            &mut DummyRenderer,
            &server,
            (0, 0),
            1.0,
            1.0,
            Kind::Unspecified,
        );
    assert_eq!(
        ids(&smithay),
        [above.clone(), parent.clone(), below.clone()]
    );
    assert_eq!(tree, [below.clone(), parent.clone(), above.clone()]);
    // What the window scene hands the renderer, first topmost.
    assert_eq!(crate::layer::front_to_back(tree), [above, parent, below]);
}

#[test]
fn a_popup_draws_its_subsurfaces_on_either_side_of_it_above_its_window() {
    let mut s = Session::new();
    let (window, [w_below, window_surface, w_above], _, xdg) = s.window();
    let positioner = s
        .app
        .globals
        .xdg_base
        .as_ref()
        .unwrap()
        .create_positioner(&s.app.qh, ());
    positioner.set_size(64, 48);
    positioner.set_anchor_rect(10, 10, 1, 1);
    positioner.set_anchor(Anchor::TopLeft);
    positioner.set_gravity(Gravity::BottomRight);
    let popup_surface = s.app.surface();
    let popup_xdg =
        s.app
            .globals
            .xdg_base
            .as_ref()
            .unwrap()
            .get_xdg_surface(&popup_surface, &s.app.qh, ());
    let _popup = popup_xdg.get_popup(Some(&xdg), &positioner, &s.app.qh, ());
    popup_surface.commit();
    s.pump(|s| s.app.globals.popup_configured);
    let (below, above) = s.app.subsurfaces(&popup_surface);
    s.roundtrip();
    let [p_below, popup, p_above] = s.ids(false, [&below, &popup_surface, &above]);
    let tree = s.bottom_to_top(false, &popup_surface);
    assert_eq!(tree, [p_below.clone(), popup.clone(), p_above.clone()]);
    // The window scene appends the window's tree, then its popup's.
    let scene = crate::layer::front_to_back([window, tree].concat());
    assert_eq!(
        scene,
        [p_above, popup, p_below, w_above, window_surface, w_below]
    );
}

#[test]
fn a_layer_surface_draws_its_subsurfaces_on_either_side_of_it_above_windows() {
    let mut s = Session::new();
    let (window, [w_below, window_surface, w_above], _, _xdg) = s.window();
    let surface = s.shell.surface();
    let layer = s
        .shell
        .globals
        .layer_shell
        .as_ref()
        .unwrap()
        .get_layer_surface(
            &surface,
            None,
            Layer::Top,
            "tuna-subsurface-order".into(),
            &s.shell.qh,
            (),
        );
    layer.set_size(64, 48);
    surface.commit();
    s.pump(|s| s.shell.globals.layer_configured);
    let (below, above) = s.shell.subsurfaces(&surface);
    s.roundtrip();
    let [l_below, layer_surface, l_above] = s.ids(true, [&below, &surface, &above]);
    let tree = s.bottom_to_top(true, &surface);
    assert_eq!(
        tree,
        [l_below.clone(), layer_surface.clone(), l_above.clone()]
    );
    // Layers go on top of the windows, bottom to top.
    let scene = crate::layer::front_to_back([window, tree].concat());
    assert_eq!(
        scene,
        [
            l_above,
            layer_surface,
            l_below,
            w_above,
            window_surface,
            w_below
        ]
    );
}

#[test]
fn a_drag_icon_draws_its_subsurfaces_on_either_side_of_it() {
    let mut s = Session::new();
    let icon = s.app.surface();
    let (below, above) = s.app.subsurfaces(&icon);
    s.roundtrip();
    let [below, icon_id, above] = s.ids(false, [&below, &icon, &above]);
    s.comp.state.dnd_icon = Some(s.app.server_surface(&s.comp, &icon));
    // A single tree, drawn as Smithay returns it: first topmost.
    let elements = dnd_icon_elements(
        &mut DummyRenderer,
        &s.comp.state,
        View {
            offset: (0, 0),
            scale: 1.0,
        },
        (100.0, 100.0).into(),
    );
    assert_eq!(ids(&elements), [above, icon_id, below]);
}

/// The shell maps its share confirmation (ADR 0020), full screen.
fn map_share_prompt(s: &mut Session) -> (WlSurface, ZwlrLayerSurfaceV1) {
    let surface = s.shell.surface();
    let prompt = s
        .shell
        .globals
        .layer_shell
        .as_ref()
        .unwrap()
        .get_layer_surface(
            &surface,
            None,
            Layer::Overlay,
            tuna_shell_control::SHARE_PROMPT_NAMESPACE.to_owned(),
            &s.shell.qh,
            (),
        );
    prompt.set_size(64, 48);
    surface.commit();
    s.roundtrip();
    assert!(s.comp.state.share_prompt_open());
    (surface, prompt)
}

fn close_share_prompt(s: &mut Session, (surface, prompt): (WlSurface, ZwlrLayerSurfaceV1)) {
    prompt.destroy();
    surface.destroy();
    s.roundtrip();
    assert!(!s.comp.state.share_prompt_open());
}

/// ADR 0020: a drag icon is drawn over every layer and takes no keyboard,
/// so none is drawn while the share confirmation is up.
#[test]
fn a_share_prompt_leaves_out_the_drag_icon() {
    let mut s = Session::new();
    let icon = s.app.surface();
    s.app.subsurfaces(&icon);
    s.roundtrip();
    s.comp.state.dnd_icon = Some(s.app.server_surface(&s.comp, &icon));
    let drawn = |s: &Session| {
        let view = View {
            offset: (0, 0),
            scale: 1.0,
        };
        dnd_icon_elements(&mut DummyRenderer, &s.comp.state, view, (9.0, 9.0).into()).len()
    };
    assert_eq!(drawn(&s), 3);
    let prompt = map_share_prompt(&mut s);
    assert_eq!(drawn(&s), 0);
    close_share_prompt(&mut s, prompt);
    assert_eq!(drawn(&s), 3, "the drag goes on");
}

/// ADR 0020: a cursor surface can be of any size. While the share
/// confirmation is up, neither the pointer nor a tablet tool draws a
/// client's; the shell's own stays.
#[test]
fn a_share_prompt_replaces_a_clients_pointer_and_tablet_cursor() {
    use crate::cursor::Pointer;
    use smithay::input::pointer::{CursorIcon, CursorImageStatus, MotionEvent};

    let mut s = Session::new();
    s.comp.state.set_output_size(1280, 800);
    let (_, _, window, _xdg) = s.window();
    let own = s.shell.surface();
    s.shell.draw(&own, 16, 16);
    s.roundtrip();
    let app = s.app.server_surface(&s.comp, &window);
    let shell = s.shell.server_surface(&s.comp, &own);
    // Pointer focus on a client, so that its cursor request is in force.
    let pointer = s.comp.state.seat.get_pointer().unwrap();
    pointer.motion(
        &mut s.comp.state,
        Some((app.clone(), (0.0, 0.0).into())),
        &MotionEvent {
            location: (1.0, 1.0).into(),
            serial: smithay::utils::SERIAL_COUNTER.next_serial(),
            time: 1,
        },
    );
    let tool = smithay::backend::input::TabletToolDescriptor {
        tool_type: smithay::backend::input::TabletToolType::Pen,
        hardware_serial: 1,
        hardware_id_wacom: 0,
        capabilities: smithay::backend::input::TabletToolCapabilities::empty(),
    };
    // What the pointer and the tool draw for a cursor surface.
    let drawn =
        |s: &mut Session,
         surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface| {
            let image = CursorImageStatus::Surface(surface.clone());
            s.comp.state.cursor_image = image.clone();
            s.comp.state.tablet_cursor = None;
            let session = unlocked_pointer(&s.comp.state, &s.manager, false, false);
            let frame = frame_pointer(&s.comp.state, &s.manager, false, true, false, false);
            assert_eq!(frame, (session.clone(), None));
            s.comp.state.tablet_cursor = Some((tool.clone(), (5.0, 5.0).into()));
            s.comp
                .state
                .tablet_cursor_images
                .insert(tool.clone(), image);
            let (tablet, at) = frame_pointer(&s.comp.state, &s.manager, false, true, false, false);
            assert_eq!(at, Some((5.0, 5.0).into()));
            (session, tablet)
        };
    let theirs = Pointer::Surface(app.clone());
    assert_eq!(drawn(&mut s, &app), (theirs.clone(), theirs.clone()));
    let prompt = map_share_prompt(&mut s);
    let replaced = drawn(&mut s, &app);
    assert!(
        matches!(replaced.0, Pointer::Named(CursorIcon::Default, _)),
        "{replaced:?}"
    );
    assert!(
        matches!(replaced.1, Pointer::Named(CursorIcon::Default, _)),
        "{replaced:?}"
    );
    let ours = Pointer::Surface(shell.clone());
    assert_eq!(drawn(&mut s, &shell), (ours.clone(), ours));
    close_share_prompt(&mut s, prompt);
    assert_eq!(drawn(&mut s, &app), (theirs.clone(), theirs));
}

/// ADR 0020: the switcher's window images are drawn over every layer and
/// show a client's content, so none are while the share confirmation is up.
#[cfg(feature = "drm")]
#[test]
fn a_share_prompt_leaves_out_the_switchers_window_images() {
    let Some(mut renderer) = headless_renderer() else {
        // G-CLOUDDRIVE-SHARE-PROMPT-COVER must not pass on a skip.
        assert_ne!(
            std::env::var("TUNA_REQUIRE_SHARE_PROMPT").as_deref(),
            Ok("1"),
            "no surfaceless EGL"
        );
        eprintln!("no surfaceless EGL: skipped");
        return;
    };
    let mut s = Session::new();
    s.comp.state.set_output_size(1280, 800);
    s.window();
    let window = s.manager.window_ids().next().unwrap();
    let thumbnails = [tuna_shell_control::SwitcherThumbnail {
        window,
        x: 0,
        y: 0,
        width: 32,
        height: 24,
        opacity: 255,
    }];
    let drawn = |s: &Session, renderer: &mut GlesRenderer| {
        let view = View {
            offset: (0, 0),
            scale: 1.0,
        };
        switcher_elements(
            renderer,
            &mut Default::default(),
            &s.comp.state,
            &s.manager,
            view,
            &thumbnails,
            &HashSet::new(),
        )
        .len()
    };
    let shown = drawn(&s, &mut renderer);
    assert!(shown > 0);
    let prompt = map_share_prompt(&mut s);
    assert_eq!(drawn(&s, &mut renderer), 0);
    close_share_prompt(&mut s, prompt);
    assert_eq!(drawn(&s, &mut renderer), shown);
}

/// A surfaceless GL renderer, or `None` on a machine without EGL (the
/// test skips, as the other GL tests do).
#[cfg(feature = "drm")]
fn headless_renderer() -> Option<GlesRenderer> {
    use smithay::backend::egl::{native::EGLSurfacelessDisplay, EGLContext, EGLDisplay};
    let display = unsafe { EGLDisplay::new(EGLSurfacelessDisplay) }.ok()?;
    let context = EGLContext::new(&display).ok()?;
    unsafe { GlesRenderer::new(context) }.ok()
}

/// Mosaic (#1722): a miniature is drawn in its slot above every window, and
/// right below a window that covers the work area, never at full size.
#[cfg(feature = "drm")]
#[test]
fn a_mosaic_miniature_is_drawn_below_a_covering_window() {
    let Some(mut renderer) = headless_renderer() else {
        eprintln!("no surfaceless EGL: skipped");
        return;
    };
    let mut s = Session::new();
    s.comp.state.add_output("tuna-0", None, 1280, 800);
    let base = s.app.globals.xdg_base.clone().unwrap();
    let mut keep = Vec::new();
    for count in 1..=2 {
        let surface = s.app.surface();
        let xdg = base.get_xdg_surface(&surface, &s.app.qh, ());
        let toplevel = xdg.get_toplevel(&s.app.qh, ());
        toplevel.set_min_size(1300, 200);
        toplevel.set_max_size(1300, 200);
        surface.commit();
        s.pump(|s| s.app.globals.configures >= count);
        s.app.fill(&surface, 1300, 200, [200, 160, 120, 255]);
        s.roundtrip();
        keep.push((surface, xdg, toplevel));
    }
    s.manager.set_mosaic(true);
    s.manager.reconcile(&mut s.comp.state);
    let summary = s.manager.mosaic_summary();
    let front = summary["front"].as_u64().unwrap();
    let stashed = summary["stash"][0]["id"].as_u64().unwrap();
    // The windows drawn, topmost first, and how wide.
    let mut drawn = |s: &Session| -> Vec<(u64, i32)> {
        let mut mipmaps = crate::scaled_surface::Mipmaps::default();
        let scene = scene_elements(
            &mut renderer,
            &s.manager,
            &mut mipmaps,
            &Default::default(),
            &s.comp.state,
            View {
                offset: (0, 0),
                scale: 1.0,
            },
            true,
            None,
            None,
            None,
            Ghosts::Omitted,
            &HashSet::new(),
        );
        scene
            .elements
            .iter()
            .zip(&scene.owners)
            .filter_map(|(element, owner)| Some(((*owner)?, element.geometry(1.0.into()).size.w)))
            .collect()
    };
    let widths = |drawn: &[(u64, i32)]| -> Vec<(u64, bool)> {
        drawn.iter().map(|(id, w)| (*id, *w > 256)).collect()
    };
    assert_eq!(widths(&drawn(&s)), [(stashed, false), (front, true)]);
    assert!(s.manager.set_maximized(&mut s.comp.state, front, true));
    s.manager.reconcile(&mut s.comp.state);
    assert_eq!(widths(&drawn(&s)), [(front, true), (stashed, false)]);
}

/// Two overflowing 1300x200 windows under Mosaic on a 1280x800 output, one
/// in front and one a miniature, drawn with a real renderer.
#[cfg(feature = "drm")]
struct Stash {
    renderer: GlesRenderer,
    s: Session,
    front: u64,
    stashed: u64,
    /// Client handles by window id; dropping them does not close anything.
    clients: Vec<(u64, WlSurface, XdgSurface, XdgToplevel)>,
}

#[cfg(feature = "drm")]
impl Stash {
    /// `None` without surfaceless EGL.
    fn new() -> Option<Self> {
        let Some(renderer) = headless_renderer() else {
            eprintln!("no surfaceless EGL: skipped");
            return None;
        };
        let mut s = Session::new();
        s.comp.state.add_output("tuna-0", None, 1280, 800);
        s.manager.set_mosaic(true);
        let mut stash = Self {
            renderer,
            s,
            front: 0,
            stashed: 0,
            clients: Vec::new(),
        };
        stash.open();
        stash.open();
        stash.follow();
        // Their map effects are over.
        stash.step(0);
        stash.step(1000);
        Some(stash)
    }

    /// Open one more window that does not fit.
    fn open(&mut self) -> u64 {
        self.open_sized(1300, 200)
    }

    /// Open a window of one fixed size.
    fn open_sized(&mut self, width: i32, height: i32) -> u64 {
        let s = &mut self.s;
        let base = s.app.globals.xdg_base.clone().unwrap();
        let surface = s.app.surface();
        let xdg = base.get_xdg_surface(&surface, &s.app.qh, ());
        let toplevel = xdg.get_toplevel(&s.app.qh, ());
        toplevel.set_min_size(width, height);
        toplevel.set_max_size(width, height);
        surface.commit();
        let before = s.app.globals.configures;
        s.pump(|s| s.app.globals.configures > before);
        s.app.fill(&surface, width, height, [200, 160, 120, 255]);
        s.roundtrip();
        let server = s.app.server_surface(&s.comp, &surface);
        let id = s
            .manager
            .window_ids()
            .find(|id| s.manager.surface_of(*id).as_ref() == Some(&server))
            .unwrap();
        self.clients.push((id, surface, xdg, toplevel));
        id
    }

    fn follow(&mut self) {
        self.s.manager.reconcile(&mut self.s.comp.state);
        let summary = self.s.manager.mosaic_summary();
        self.front = summary["front"].as_u64().unwrap();
        self.stashed = summary["stash"][0]["id"].as_u64().unwrap();
    }

    fn slot(&self, id: u64) -> Rectangle<i32, Logical> {
        self.s.manager.mosaic_stash(id).expect("a stash slot").0
    }

    /// Step the window effects to `at` milliseconds.
    fn step(&mut self, at: u64) {
        crate::window_lifecycle::step_frame(
            &mut self.s.manager,
            &mut self.renderer,
            &self.s.comp.state,
            Duration::from_millis(at),
            Default::default(),
            true,
            crate::minimize::TargetContext {
                right_to_left: false,
                dash_visible: false,
            },
        );
    }

    /// The windows drawn now, topmost first, and where.
    fn drawn(&mut self) -> Vec<(u64, Rectangle<i32, Logical>)> {
        let mut mipmaps = crate::scaled_surface::Mipmaps::default();
        let scene = scene_elements(
            &mut self.renderer,
            &self.s.manager,
            &mut mipmaps,
            &Default::default(),
            &self.s.comp.state,
            View {
                offset: (0, 0),
                scale: 1.0,
            },
            true,
            None,
            None,
            None,
            Ghosts::Omitted,
            &HashSet::new(),
        );
        scene
            .elements
            .iter()
            .zip(&scene.owners)
            .filter_map(|(element, owner)| {
                let rect = element.geometry(1.0.into()).to_logical(1);
                Some(((*owner)?, rect))
            })
            .collect()
    }

    fn drawn_at(&mut self, id: u64) -> Rectangle<i32, Logical> {
        let drawn = self.drawn();
        let found = drawn.iter().find(|(other, _)| *other == id);
        found.unwrap_or_else(|| panic!("{id} in {drawn:?}")).1
    }
}

/// Within a pixel: a slot rounds the scaled window.
#[cfg(feature = "drm")]
#[track_caller]
fn assert_at(drawn: Rectangle<i32, Logical>, slot: Rectangle<i32, Logical>) {
    let off = [
        drawn.loc.x - slot.loc.x,
        drawn.loc.y - slot.loc.y,
        drawn.size.w - slot.size.w,
        drawn.size.h - slot.size.h,
    ];
    assert!(
        off.iter().all(|d| d.abs() <= 1),
        "{drawn:?} is not {slot:?}"
    );
}

/// Mosaic (#1722): show-desktop takes a miniature from its slot, above the
/// other windows, to its icon, and back into the slot when it is undone.
#[cfg(feature = "drm")]
#[test]
fn a_mosaic_miniature_minimizes_from_its_slot_and_returns_to_it() {
    let Some(mut t) = Stash::new() else { return };
    let (front, stashed) = (t.front, t.stashed);
    let slot = t.slot(stashed);
    assert_at(t.drawn_at(stashed), slot);

    assert!(t.s.manager.toggle_show_desktop(&mut t.s.comp.state));
    t.s.manager.reconcile(&mut t.s.comp.state);
    t.step(2000);
    let order: Vec<u64> = t.drawn().iter().map(|(id, _)| *id).collect();
    assert_eq!(order, [stashed, front]);
    assert_at(t.drawn_at(stashed), slot);
    t.step(2100);
    let away = t.drawn_at(stashed);
    assert!(
        away.size.w < slot.size.w && away.loc.y < slot.loc.y,
        "{away:?}"
    );
    t.step(3000);
    assert_eq!(t.drawn(), []);

    assert!(t.s.manager.toggle_show_desktop(&mut t.s.comp.state));
    t.follow();
    let stashed = t.stashed;
    let slot = t.slot(stashed);
    t.step(4000);
    t.step(4100);
    let back = t.drawn_at(stashed);
    assert!(
        back.size.w < slot.size.w - 8 && back.loc.y < slot.loc.y - 8,
        "{back:?}"
    );
    t.step(5000);
    assert_at(t.drawn_at(stashed), slot);
}

/// Mosaic (#1722): under a covering window the slot outlives the minimize,
/// and the miniature still leaves from it, below that window.
#[cfg(feature = "drm")]
#[test]
fn a_covered_mosaic_miniature_minimizes_from_its_slot() {
    let Some(mut t) = Stash::new() else { return };
    let (front, stashed) = (t.front, t.stashed);
    let slot = t.slot(stashed);
    assert!(t.s.manager.set_maximized(&mut t.s.comp.state, front, true));
    t.s.manager.reconcile(&mut t.s.comp.state);
    t.step(2000);
    assert!(t.s.manager.minimize(&mut t.s.comp.state, stashed));
    t.s.manager.reconcile(&mut t.s.comp.state);
    t.step(3000);
    let order: Vec<u64> = t.drawn().iter().map(|(id, _)| *id).collect();
    assert_eq!(order, [front, stashed]);
    assert_at(t.drawn_at(stashed), slot);
    t.step(3100);
    let away = t.drawn_at(stashed);
    assert!(
        away.size.w < slot.size.w && away.loc.y < slot.loc.y,
        "{away:?}"
    );
}

/// Mosaic (#1722): a miniature whose client goes away while it minimizes
/// goes on from where it was, not from the full-size rectangle.
#[cfg(feature = "drm")]
#[test]
fn a_mosaic_miniature_closed_while_minimizing_goes_on_from_its_slot() {
    let Some(mut t) = Stash::new() else { return };
    let stashed = t.stashed;
    let slot = t.slot(stashed);
    assert!(t.s.manager.minimize(&mut t.s.comp.state, stashed));
    t.s.manager.reconcile(&mut t.s.comp.state);
    t.step(2000);
    let at = t.clients.iter().position(|c| c.0 == stashed).unwrap();
    let (_, surface, xdg, toplevel) = t.clients.remove(at);
    toplevel.destroy();
    xdg.destroy();
    surface.destroy();
    t.s.roundtrip();
    // Its last frame again: the copy takes over without a jump.
    t.step(2000);
    let life = t.s.manager.window_lifecycle();
    assert_eq!(life.ghosts().count(), 1);
    let rect = &life.to_json()["minimizing"][0]["rect"];
    let part = |i: usize| rect[i].as_f64().unwrap().round() as i32;
    let drawn = Rectangle::new((part(0), part(1)).into(), (part(2), part(3)).into());
    assert_at(drawn, slot);
}

/// Mosaic (#1722): a window that opens straight into the stash has its map
/// effect there.
#[cfg(feature = "drm")]
#[test]
fn a_window_opening_into_the_mosaic_stash_grows_in_its_slot() {
    let Some(mut t) = Stash::new() else { return };
    let front = t.front;
    let opened = t.open();
    // Something else kept the focus.
    assert!(t.s.manager.focus(&mut t.s.comp.state, Some(front)));
    t.s.manager.reconcile(&mut t.s.comp.state);
    let slot = t.slot(opened);
    t.step(2000);
    t.step(2030);
    let growing = t.drawn_at(opened);
    assert!(growing.size.w < slot.size.w - 8, "{growing:?}");
    assert!(growing.loc.x > slot.loc.x && growing.loc.y > slot.loc.y);
    t.step(3000);
    assert_at(t.drawn_at(opened), slot);
}

/// Mosaic (#1722): a stashed client that maximizes itself grows out of its
/// slot; the size change does not start at the full-size rectangle.
#[cfg(feature = "drm")]
#[test]
fn a_mosaic_miniature_maximizes_from_its_slot() {
    let Some(mut t) = Stash::new() else { return };
    let stashed = t.stashed;
    let slot = t.slot(stashed);
    assert!(t
        .s
        .manager
        .set_maximized(&mut t.s.comp.state, stashed, true));
    t.s.manager.reconcile(&mut t.s.comp.state);
    crate::size_change::step_frame(
        &mut t.s.manager,
        &mut t.renderer,
        &t.s.comp.state,
        Duration::from_millis(2000),
        crate::size_change::Policy::from_motion(Default::default()),
        true,
    );
    let changes = t.s.manager.size_changes().to_json();
    assert_eq!(
        changes["in_flight"][0]["from"],
        serde_json::json!([slot.loc.x, slot.loc.y, slot.size.w, slot.size.h]),
        "{changes}"
    );
}

/// #498: GNOME's window clones (overview previews, workspace thumbnails,
/// the switcher's thumbnails) paint the window actor with its
/// `WindowDimmer` effect, so the parent of an attached modal dialog is
/// dimmed in them too, and nothing else is.
#[cfg(feature = "drm")]
#[test]
fn window_clones_keep_the_modal_dim_of_their_window() {
    use smithay::backend::{
        allocator::Fourcc,
        renderer::{gles::GlesTexture, Bind, ExportMem, Offscreen, Renderer},
    };
    const BODY: [u8; 4] = [200, 160, 120, 255];
    let Some(mut renderer) = headless_renderer() else {
        eprintln!("no surfaceless EGL: skipped");
        return;
    };
    let mut s = Session::new();
    let globals = &s.app.globals;
    let (base, dialogs) = (
        globals.xdg_base.clone().unwrap(),
        globals.dialogs.clone().unwrap(),
    );
    let mut windows = Vec::new();
    for count in 1..=2 {
        let surface = s.app.surface();
        let xdg = base.get_xdg_surface(&surface, &s.app.qh, ());
        let toplevel = xdg.get_toplevel(&s.app.qh, ());
        if let Some((_, _, parent, _)) = windows.first() {
            toplevel.set_parent(Some(parent));
        }
        surface.commit();
        s.pump(|s| s.app.globals.configures >= count);
        // Drawn at the size the manager laid it out.
        let server = s.app.server_surface(&s.comp, &surface);
        let mut ids = s.manager.window_ids();
        let id = ids
            .find(|id| s.manager.surface_of(*id).as_ref() == Some(&server))
            .unwrap();
        drop(ids);
        let size = s.manager.geometry(id).unwrap().size;
        s.app.fill(&surface, size.w, size.h, BODY);
        s.roundtrip();
        windows.push((surface, xdg, toplevel, id));
    }
    let [parent, dialog] = [windows[0].3, windows[1].3];

    let view = View {
        offset: (0, 0),
        scale: 1.0,
    };
    // Each window's clone in a 32x24 slot: the overview's at the top, the
    // switcher's below.
    let slot = |id: u64| if id == parent { 0 } else { 40 };
    let layout = crate::overview::OverviewLayout {
        previews: [parent, dialog]
            .map(|id| {
                let rect = Rectangle::new((slot(id), 0).into(), (32, 24).into());
                crate::overview::Preview {
                    id,
                    rect,
                    exact: rect.to_f64(),
                    scale: 0.5,
                    active: true,
                    alpha: 1.0,
                    clip: None,
                }
            })
            .to_vec(),
        ..Default::default()
    };
    let thumbnails = [parent, dialog].map(|window| tuna_shell_control::SwitcherThumbnail {
        window,
        x: slot(window),
        y: 40,
        width: 32,
        height: 24,
        opacity: 255,
    });
    // The red channel in the middle of the parent's and the dialog's
    // clones, overview then switcher, and how many elements are dimmed.
    let mut shown = |s: &Session| -> ([u8; 4], usize) {
        let mut mipmaps = crate::scaled_surface::Mipmaps::default();
        let mut scene = scene_elements(
            &mut renderer,
            &s.manager,
            &mut mipmaps,
            &Default::default(),
            &s.comp.state,
            view,
            true,
            Some(&layout),
            None,
            None,
            Ghosts::Omitted,
            &HashSet::new(),
        );
        scene.top = switcher_elements(
            &mut renderer,
            &mut mipmaps,
            &s.comp.state,
            &s.manager,
            view,
            &thumbnails,
            &HashSet::new(),
        );
        let previews = preview_elements(
            &mut renderer,
            &mut mipmaps,
            &s.manager,
            view,
            Some(&layout),
            &HashSet::new(),
        );
        let output = Rectangle::from_size((80, 80).into());
        let mut texture: GlesTexture = renderer
            .create_buffer(Fourcc::Abgr8888, (80, 80).into())
            .unwrap();
        let mut target = renderer.bind(&mut texture).unwrap();
        let mut frame = renderer
            .render(&mut target, output.size, Transform::Normal)
            .unwrap();
        draw_scene(
            &mut frame,
            Color32F::BLACK,
            &[],
            &scene,
            Target {
                output,
                damage: &[output],
                scale: 1.0,
                blank_alpha: 0.0,
                tint: None,
                colors: &Default::default(),
                opaque: false,
            },
            &[],
            &previews,
        )
        .unwrap();
        let _ = frame.finish().unwrap();
        let mapping = renderer
            .copy_framebuffer(
                &target,
                Rectangle::from_size((80, 80).into()),
                Fourcc::Abgr8888,
            )
            .unwrap();
        let pixels = renderer.map_texture(&mapping).unwrap();
        let red = |x: usize, y: usize| pixels[(y * 80 + x) * 4];
        (
            [red(16, 12), red(56, 12), red(16, 52), red(56, 52)],
            scene.dimmed(&previews).len(),
        )
    };
    let step = |s: &mut Session, enabled: bool| {
        let policy = tuna_shell_control::motion::MotionPolicy::default();
        s.manager
            .step_modal_dim(Duration::ZERO, policy, false, enabled);
    };

    // A dialog that is only transient dims nothing.
    step(&mut s, true);
    assert_eq!(shown(&s), ([120; 4], 0));
    let modal = dialogs.get_xdg_dialog(&windows[1].2, &s.app.qh, ());
    modal.set_modal();
    s.roundtrip();
    step(&mut s, true);
    let dimmed = (120.0 * crate::modal_dim::DIM_MULTIPLIER).round() as u8;
    assert_eq!(shown(&s), ([dimmed, 120, dimmed, 120], 2));
    // attach-modal-dialogs off.
    step(&mut s, false);
    assert_eq!(shown(&s), ([120; 4], 0));
}

/// #498: each level of a nested modal stack dims its own parent, and
/// closing the innermost dialog restores only the one it was modal for.
#[test]
fn a_nested_modal_stack_dims_every_parent_and_closing_the_top_restores_one() {
    let mut s = Session::new();
    let globals = &s.app.globals;
    let (base, dialogs) = (
        globals.xdg_base.clone().unwrap(),
        globals.dialogs.clone().unwrap(),
    );
    let mut stack = Vec::new();
    for count in 1..=3 {
        let surface = s.app.surface();
        let xdg = base.get_xdg_surface(&surface, &s.app.qh, ());
        let toplevel = xdg.get_toplevel(&s.app.qh, ());
        let modal = stack.last().map(|(_, _, parent, _, _)| {
            toplevel.set_parent(Some(parent));
            let modal = dialogs.get_xdg_dialog(&toplevel, &s.app.qh, ());
            modal.set_modal();
            modal
        });
        surface.commit();
        s.pump(|s| s.app.globals.configures >= count);
        s.app.fill(&surface, 200, 100, [200, 160, 120, 255]);
        s.roundtrip();
        let server = s.app.server_surface(&s.comp, &surface);
        let id = s
            .manager
            .window_ids()
            .find(|id| s.manager.surface_of(*id).as_ref() == Some(&server))
            .unwrap();
        stack.push((surface, xdg, toplevel, modal, id));
    }
    let ids = [stack[0].4, stack[1].4, stack[2].4];
    let brightness = |s: &mut Session| {
        let policy = tuna_shell_control::motion::MotionPolicy::default();
        s.manager
            .step_modal_dim(Duration::ZERO, policy, false, true);
        ids.map(|id| s.manager.modal_dim().multiplier(id))
    };
    let dim = crate::modal_dim::DIM_MULTIPLIER;
    // Parent P, modal A on P, modal B on A.
    assert_eq!(brightness(&mut s), [dim, dim, 1.0]);

    let (surface, xdg, toplevel, modal, top) = stack.pop().unwrap();
    modal.unwrap().destroy();
    toplevel.destroy();
    xdg.destroy();
    surface.destroy();
    s.roundtrip();
    assert!(!s.manager.window_ids().any(|id| id == top));
    assert_eq!(brightness(&mut s), [dim, 1.0, 1.0]);
}

/// #2027: the border is just outside the window; the ring and PaperWM's
/// selection, which are beneath it, reach their own width past it.
#[test]
fn strip_border_is_drawn_inside_the_focus_indicator() {
    use crate::windows::{FocusIndicator, FocusRing};
    let mut s = Session::new();
    s.comp.state.set_output_size(1280, 800);
    s.manager.set_motion_allowed(false);
    let _window = s.window();
    s.manager.set_scroll(&mut s.comp.state, true);
    let id = s.manager.model().focused().unwrap();
    let extents = |elements: &[solid::SolidColorRenderElement]| {
        elements
            .iter()
            .map(|element| element.geometry(1.0.into()))
            .reduce(|all, geo| all.merge(geo))
    };
    let view = View {
        offset: (0, 0),
        scale: 1.0,
    };
    for width in [0, 8] {
        let border = FocusRing::border_default().with_keys(width, "#ff0000", "", "");
        s.manager.set_strip_border(&mut s.comp.state, border);
        s.manager.step_strip_view(0.0);
        let window = s.manager.render_geometry(id).unwrap();
        let around = |by: i32| {
            Some(Rectangle::<i32, smithay::utils::Physical>::new(
                (window.loc.x - by, window.loc.y - by).into(),
                (window.size.w + 2 * by, window.size.h + 2 * by).into(),
            ))
        };
        // A border is four solids, drawn over the mark.
        let solids = if width > 0 { 4 } else { 0 };
        for (indicator, reach) in [
            (FocusIndicator::None, None),
            (FocusIndicator::Ring, Some(4)),
            (FocusIndicator::PaperWm, Some(10)),
        ] {
            s.manager.set_focus_indicator(indicator);
            s.manager.step_strip_view(0.0);
            let drawn = focus_ring_elements(
                &s.manager,
                &s.comp.state,
                view,
                [0.0, 0.0, 1.0],
                &HashSet::new(),
            );
            let (border, mark) = drawn.split_at(solids);
            let expected = if width > 0 { around(width) } else { None };
            assert_eq!(extents(border), expected, "{indicator:?}, border {width}");
            assert!(border
                .iter()
                .all(|solid| solid.color() == Color32F::new(1.0, 0.0, 0.0, 1.0)));
            assert_eq!(
                extents(mark),
                reach.and_then(|reach| around(width + reach)),
                "{indicator:?}, border {width}"
            );
        }
    }
}

/// #3994: the ring takes the accent, live, unless its key names a colour
/// or a gradient.
#[test]
fn focus_ring_follows_the_accent_unless_overridden() {
    use crate::windows::{FocusIndicator, FocusRing};
    let mut s = Session::new();
    s.comp.state.set_output_size(1280, 800);
    s.manager.set_motion_allowed(false);
    let _window = s.window();
    s.manager.set_scroll(&mut s.comp.state, true);
    s.manager.set_focus_indicator(FocusIndicator::Ring);
    s.manager.step_strip_view(0.0);
    let view = View {
        offset: (0, 0),
        scale: 1.0,
    };
    let drawn = |s: &Session, accent| {
        let elements =
            focus_ring_elements(&s.manager, &s.comp.state, view, accent, &HashSet::new());
        assert!(!elements.is_empty());
        elements[0].color()
    };
    let (blue, orange) = ([0.0, 0.0, 1.0], [1.0, 0.5, 0.0]);
    // As the schema ships it: no colour of its own.
    s.manager
        .set_focus_ring(FocusRing::from_keys(4, "", "#505050", "#9b0000"));
    assert_eq!(drawn(&s, blue), Color32F::new(0.0, 0.0, 1.0, 1.0));
    assert_eq!(drawn(&s, orange), Color32F::new(1.0, 0.5, 0.0, 1.0));
    let red = FocusRing::from_keys(4, "#ff0000", "#505050", "#9b0000");
    s.manager.set_focus_ring(red);
    assert_eq!(drawn(&s, blue), Color32F::new(1.0, 0.0, 0.0, 1.0));
    s.manager
        .set_focus_ring(FocusRing::from_keys(4, "", "", "").with_gradients(
            "#00ff00 #00ff00",
            "",
            "",
        ));
    assert_eq!(drawn(&s, blue), Color32F::new(0.0, 1.0, 0.0, 1.0));
}

/// #2025: the open and close keys drive the drawn effects, in scroll mode
/// only and from the next effect on; `off` runs none and copies nothing.
#[cfg(feature = "drm")]
#[test]
fn strip_window_animation_settings_drive_open_and_close_in_scroll_mode_only() {
    use crate::animation_settings::{AnimationKeys, AnimationSettings};
    let Some(renderer) = headless_renderer() else {
        eprintln!("no surfaceless EGL: skipped");
        return;
    };
    let mut s = Session::new();
    s.comp.state.add_output("tuna-0", None, 1280, 800);
    let mut t = Stash {
        renderer,
        s,
        front: 0,
        stashed: 0,
        clients: Vec::new(),
    };
    let set = |t: &mut Stash, open: &str, close: &str| {
        let (settings, invalid) = AnimationSettings::from_keys(&AnimationKeys {
            window_open: open.into(),
            window_close: close.into(),
            ..Default::default()
        });
        assert!(invalid.is_empty(), "{invalid:?}");
        t.s.manager.set_animation_settings(settings);
    };
    let close = |t: &mut Stash| {
        let (_, surface, xdg, toplevel) = t.clients.pop().unwrap();
        toplevel.destroy();
        xdg.destroy();
        surface.destroy();
        t.s.roundtrip();
    };
    // Every running effect of `kind`, and how long it lasts.
    let running = |t: &Stash, kind: &str| -> Vec<u64> {
        let life = t.s.manager.window_lifecycle().to_json();
        let effects = life[kind].as_array().unwrap();
        effects
            .iter()
            .map(|run| run["duration_ms"].as_u64().unwrap())
            .collect()
    };
    let slow = "easing duration-ms=400 curve=linear";

    // GNOME mode ignores the keys.
    set(&mut t, slow, "off");
    t.open();
    t.step(0);
    assert_eq!(running(&t, "opening"), [150]);
    t.step(1000);
    close(&mut t);
    t.step(1000);
    assert_eq!(running(&t, "destroying"), [150]);
    t.step(2000);

    // Scroll mode follows them; a change waits for the next effect.
    t.s.manager.set_scroll(&mut t.s.comp.state, true);
    let id = t.open();
    t.step(3000);
    assert_eq!(running(&t, "opening"), [400]);
    set(&mut t, "off", slow);
    t.step(3200);
    let frame = t.s.manager.window_lifecycle().opening_frame(id).unwrap();
    assert!((frame.scale.0 - 0.505).abs() < 1e-9, "{frame:?}");
    t.step(3400);
    assert!(!t.s.manager.window_lifecycle().running());
    close(&mut t);
    t.step(4000);
    assert_eq!(running(&t, "destroying"), [400]);
    set(&mut t, "off", "off");
    t.step(4399);
    assert_eq!(running(&t, "destroying"), [400]);
    t.step(4400);
    assert!(!t.s.manager.window_lifecycle().running());

    // `off` shows and removes the window at once, and a later setting
    // does not replay the map.
    let id = t.open();
    t.step(5000);
    let life = t.s.manager.window_lifecycle();
    assert!(!life.running() && life.holds(id));
    set(&mut t, slow, "off");
    t.step(5100);
    assert!(!t.s.manager.window_lifecycle().running());
    close(&mut t);
    t.step(6000);
    assert_eq!(t.s.manager.window_lifecycle().ghosts().count(), 0);
}

/// closeDialog.js parents the dialog to the window actor (P-WM-11): it is
/// drawn right above its window, under a window raised over that one, and
/// goes with the window.
#[cfg(feature = "drm")]
#[test]
fn a_close_dialog_is_drawn_right_above_its_window() {
    let Some(mut renderer) = headless_renderer() else {
        eprintln!("no surfaceless EGL: skipped");
        return;
    };
    let mut s = Session::new();
    s.comp.state.add_output("tuna-0", None, 1280, 800);
    let base = s.app.globals.xdg_base.clone().unwrap();
    let mut windows = Vec::new();
    for count in 1..=2 {
        let surface = s.app.surface();
        let xdg = base.get_xdg_surface(&surface, &s.app.qh, ());
        let toplevel = xdg.get_toplevel(&s.app.qh, ());
        surface.commit();
        s.pump(|s| s.app.globals.configures >= count);
        s.app.fill(&surface, 300, 200, [200, 160, 120, 255]);
        s.roundtrip();
        let server = s.app.server_surface(&s.comp, &surface);
        let id = s
            .manager
            .window_ids()
            .find(|id| s.manager.surface_of(*id).as_ref() == Some(&server))
            .unwrap();
        windows.push((id, s.app.id(&s.comp, &surface), surface, xdg, toplevel));
    }
    let (hung, other) = (windows[0].0, windows[1].0);
    let (hung_id, other_id) = (windows[0].1.clone(), windows[1].1.clone());

    let surface = s.shell.surface();
    let layer = s
        .shell
        .globals
        .layer_shell
        .as_ref()
        .unwrap()
        .get_layer_surface(
            &surface,
            None,
            Layer::Top,
            tuna_shell_control::close_dialog_namespace(hung),
            &s.shell.qh,
            (),
        );
    layer.set_size(300, 200);
    surface.commit();
    s.pump(|s| s.shell.globals.layer_configured);
    s.shell.fill(&surface, 300, 200, [0, 0, 0, 77]);
    s.roundtrip();
    let dialog = s.shell.id(&s.comp, &surface);

    // The scene topmost first, each element with its owner.
    let mut drawn = |s: &Session| -> Vec<(Id, Option<u64>)> {
        let mut mipmaps = crate::scaled_surface::Mipmaps::default();
        let scene = scene_elements(
            &mut renderer,
            &s.manager,
            &mut mipmaps,
            &Default::default(),
            &s.comp.state,
            View {
                offset: (0, 0),
                scale: 1.0,
            },
            true,
            None,
            None,
            None,
            Ghosts::Omitted,
            &HashSet::new(),
        );
        ids(&scene.elements)
            .into_iter()
            .zip(scene.owners.iter().copied())
            .collect()
    };
    // Their map effects do not matter: only the order does.
    let below = [
        (other_id.clone(), Some(other)),
        (dialog.clone(), Some(hung)),
        (hung_id.clone(), Some(hung)),
    ];
    assert!(s.manager.focus(&mut s.comp.state, Some(other)));
    assert_eq!(drawn(&s), below);
    assert!(s.manager.focus(&mut s.comp.state, Some(hung)));
    assert_eq!(
        drawn(&s),
        [
            (dialog, Some(hung)),
            (hung_id, Some(hung)),
            (other_id.clone(), Some(other))
        ]
    );
    assert!(s.manager.minimize(&mut s.comp.state, hung));
    s.manager.reconcile(&mut s.comp.state);
    assert_eq!(drawn(&s), [(other_id, Some(other))]);
}

/// A child of the window actor moves, scales and fades with it (P-WM-11):
/// while its window restores, opens, changes size or slides with its
/// workspace, the close dialog is drawn where the window is and takes the
/// pointer there.
#[cfg(feature = "drm")]
#[test]
fn a_close_dialog_follows_its_windows_animations() {
    let Some(renderer) = headless_renderer() else {
        eprintln!("no surfaceless EGL: skipped");
        return;
    };
    let mut s = Session::new();
    s.comp.state.add_output("tuna-0", None, 1280, 800);
    let mut t = Stash {
        renderer,
        s,
        front: 0,
        stashed: 0,
        clients: Vec::new(),
    };
    let id = t.open_sized(300, 200);
    let frame = t.s.manager.geometry(id).unwrap();
    // The dialog covers its window exactly, as the shell places it.
    let shell = &mut t.s.shell;
    let surface = shell.surface();
    let layer = shell
        .globals
        .layer_shell
        .as_ref()
        .unwrap()
        .get_layer_surface(
            &surface,
            None,
            Layer::Top,
            tuna_shell_control::close_dialog_namespace(id),
            &shell.qh,
            (),
        );
    layer.set_size(frame.size.w as u32, frame.size.h as u32);
    layer.set_anchor(zwlr_layer_surface_v1::Anchor::Top | zwlr_layer_surface_v1::Anchor::Left);
    layer.set_margin(frame.loc.y, 0, 0, frame.loc.x);
    layer.set_exclusive_zone(-1);
    surface.commit();
    t.s.pump(|s| s.shell.globals.layer_configured);
    t.s.shell
        .fill(&surface, frame.size.w, frame.size.h, [0, 0, 0, 77]);
    t.s.roundtrip();
    let dialog = t.s.shell.server_surface(&t.s.comp, &surface);

    // The dialog and the window under it, as drawn: both `id`'s, in the
    // same place, with the pointer going to the dialog only there.
    let follows = |t: &mut Stash, what: &str| -> Rectangle<i32, Logical> {
        let size = crate::windows::buffer_size(&dialog).unwrap();
        let drawn = t.drawn();
        let [(top, over), (bottom, under)] = drawn[..] else {
            panic!("{what}: {drawn:?} is not a dialog over its window");
        };
        assert_eq!((top, bottom), (id, id), "{what}");
        assert_at(over, under);
        let hit = |x: i32, y: i32| {
            let pos = Point::<i32, Logical>::from((x, y)).to_f64();
            t.s.manager
                .close_dialog_hit(&t.s.comp.state, id, pos)
                .map(|(surface, origin)| {
                    assert_eq!(surface, dialog, "{what}");
                    pos - origin
                })
        };
        let (left, top) = (over.loc.x, over.loc.y);
        let (right, bottom) = (left + over.size.w, top + over.size.h);
        // The client hears the point of its surface that shows there.
        let middle = hit((left + right) / 2, (top + bottom) / 2)
            .unwrap_or_else(|| panic!("{what}: the drawn dialog is not hit"));
        let off = middle - size.to_f64().downscale(2.0).to_point();
        let step = f64::from(size.w) / f64::from(over.size.w);
        assert!(
            off.x.abs() <= 2.0 * step && off.y.abs() <= 2.0 * step,
            "{what}: the middle is {middle:?}"
        );
        for (x, y) in [
            (left - 2, top + 5),
            (right + 2, top + 5),
            (left + 5, top - 2),
            (left + 5, bottom + 2),
        ] {
            assert_eq!(hit(x, y), None, "{what}: beside it at {x},{y}");
        }
        over
    };

    t.step(0);
    t.step(75);
    assert!(t.s.manager.window_lifecycle().opening_frame(id).is_some());
    assert!(follows(&mut t, "opening").size.w < frame.size.w);
    t.step(1000);
    assert_at(follows(&mut t, "at rest"), frame);

    assert!(t.s.manager.minimize(&mut t.s.comp.state, id));
    t.step(1000);
    t.step(1010);
    // The shell hides the dialog as its window minimizes.
    assert_eq!(t.drawn().len(), 1);
    t.step(3000);
    assert!(t.s.manager.focus(&mut t.s.comp.state, Some(id)));
    t.step(3000);
    t.step(3100);
    assert!(t.s.manager.window_lifecycle().arriving(id));
    assert!(follows(&mut t, "restoring").size.w < frame.size.w);
    t.step(5000);
    assert_at(follows(&mut t, "restored"), frame);

    // Maximized, the shell's dialog already at the new place: it waits
    // over the old frame's snapshot, and travels with the window once the
    // client answers with a new size.
    assert!(t.s.manager.set_maximized(&mut t.s.comp.state, id, true));
    t.s.manager.reconcile(&mut t.s.comp.state);
    let to = t.s.manager.geometry(id).unwrap().loc;
    assert_ne!(to, frame.loc);
    layer.set_margin(to.y, 0, 0, to.x);
    surface.commit();
    t.s.roundtrip();
    let change = |t: &mut Stash, at: u64| {
        crate::size_change::step_frame(
            &mut t.s.manager,
            &mut t.renderer,
            &t.s.comp.state,
            Duration::from_millis(at),
            crate::size_change::Policy::from_motion(Default::default()),
            true,
        )
    };
    assert!(change(&mut t, 6000));
    assert_eq!(t.drawn(), [(id, frame)]);
    let client = t.clients[0].1.clone();
    t.s.app.fill(&client, 360, 240, [200, 160, 120, 255]);
    layer.set_size(360, 240);
    t.s.shell.fill(&surface, 360, 240, [0, 0, 0, 77]);
    t.s.roundtrip();
    assert!(change(&mut t, 6100));
    assert!(change(&mut t, 6150));
    let on_the_way = follows(&mut t, "changing size");
    assert!((301..360).contains(&on_the_way.size.w), "{on_the_way:?}");
    assert!(!change(&mut t, 7000));
    let frame = Rectangle::new(to, (360, 240).into());
    assert_at(follows(&mut t, "maximized"), frame);

    // A workspace switch takes both along, to the pixel.
    let motion = tuna_shell_control::MotionPolicy::default();
    let row = crate::workspace_slide::SlidePath {
        output: (1280, 800),
        axis: crate::workspace_slide::Axis::Horizontal,
    };
    let observe = |t: &mut Stash, at: Duration| {
        let active = t.s.manager.model().active_workspace();
        let workspaces = t.s.manager.model().workspaces().to_vec();
        t.s.manager
            .workspace_slide_mut()
            .observe(active, &workspaces, row, motion, false, at);
    };
    observe(&mut t, Duration::from_secs(10));
    assert!(t.s.manager.switch_relative(&mut t.s.comp.state, 1));
    observe(&mut t, Duration::from_secs(10));
    assert!(t
        .s
        .manager
        .workspace_slide_mut()
        .step(Duration::from_millis(10_050)));
    let dx = t.s.manager.slide_offset(id).x;
    assert!(dx < 0);
    let slid = Rectangle::new((frame.loc.x + dx, frame.loc.y).into(), frame.size);
    assert_eq!(follows(&mut t, "sliding"), slid);
}

/// Hide from Screen Sharing (#1725): a capture draws neither the marked
/// window nor its dialog, in the scene, the overview, the window switcher
/// or their close effects. The screen draws all of them.
#[cfg(feature = "drm")]
#[test]
fn a_window_hidden_from_captures_is_left_out_of_every_scene_but_the_screens() {
    let Some(mut renderer) = headless_renderer() else {
        eprintln!("no surfaceless EGL: skipped");
        return;
    };
    let mut s = Session::new();
    s.comp.state.add_output("tuna-0", None, 1280, 800);
    let base = s.app.globals.xdg_base.clone().unwrap();
    // A window, its dialog, and another window.
    let mut windows: Vec<(WlSurface, XdgSurface, XdgToplevel, u64)> = Vec::new();
    for index in 0..3 {
        let surface = s.app.surface();
        let xdg = base.get_xdg_surface(&surface, &s.app.qh, ());
        let toplevel = xdg.get_toplevel(&s.app.qh, ());
        if index == 1 {
            toplevel.set_parent(Some(&windows[0].2));
        }
        surface.commit();
        let before = s.app.globals.configures;
        s.pump(|s| s.app.globals.configures > before);
        s.app.fill(&surface, 200, 100, [200, 160, 120, 255]);
        s.roundtrip();
        let server = s.app.server_surface(&s.comp, &surface);
        let id = s
            .manager
            .window_ids()
            .find(|id| s.manager.surface_of(*id).as_ref() == Some(&server))
            .unwrap();
        windows.push((surface, xdg, toplevel, id));
    }
    let [marked, dialog, other] = [0, 1, 2].map(|i: usize| windows[i].3);
    let policy = tuna_shell_control::WorkspacePolicy {
        capture_exclusion: true,
        ..Default::default()
    };
    s.manager.apply_workspace_policy(&mut s.comp.state, policy);
    let toggle = tuna_shell_control::WindowAction::ToggleCaptureExclusion;
    assert!(s.manager.window_action(&mut s.comp.state, marked, toggle));

    let view = View {
        offset: (0, 0),
        scale: 1.0,
    };
    let rect = Rectangle::new((0, 0).into(), (32, 24).into());
    let layout = crate::overview::OverviewLayout {
        previews: [marked, dialog, other]
            .map(|id| crate::overview::Preview {
                id,
                rect,
                exact: rect.to_f64(),
                scale: 0.5,
                active: true,
                alpha: 1.0,
                clip: None,
            })
            .to_vec(),
        ..Default::default()
    };
    let thumbnails = [marked, dialog, other].map(|window| tuna_shell_control::SwitcherThumbnail {
        window,
        x: 0,
        y: 0,
        width: 32,
        height: 24,
        opacity: 255,
    });
    // The scene's windows; how many clones and close effects are drawn.
    let shown = |s: &Session, renderer: &mut GlesRenderer, excluded: &HashSet<u64>| {
        let mut mipmaps = crate::scaled_surface::Mipmaps::default();
        let scene = scene_elements(
            renderer,
            &s.manager,
            &mut mipmaps,
            &Default::default(),
            &s.comp.state,
            view,
            true,
            None,
            None,
            None,
            Ghosts::Drawn,
            excluded,
        );
        let mut ids: Vec<u64> = scene.owners.iter().copied().flatten().collect();
        ids.sort_unstable();
        let switcher = switcher_elements(
            renderer,
            &mut mipmaps,
            &s.comp.state,
            &s.manager,
            view,
            &thumbnails,
            excluded,
        );
        let previews = preview_elements(
            renderer,
            &mut mipmaps,
            &s.manager,
            view,
            Some(&layout),
            excluded,
        );
        (ids, switcher.len(), previews.len(), scene.snapshots.len())
    };
    let step = |s: &mut Session, renderer: &mut GlesRenderer, at: u64| {
        crate::window_lifecycle::step_frame(
            &mut s.manager,
            renderer,
            &s.comp.state,
            Duration::from_millis(at),
            Default::default(),
            true,
            crate::minimize::TargetContext {
                right_to_left: false,
                dash_visible: false,
            },
        );
    };
    step(&mut s, &mut renderer, 0);
    step(&mut s, &mut renderer, 1000);
    let screen = HashSet::new();
    let capture = s.manager.capture_excluded();
    assert_eq!(
        shown(&s, &mut renderer, &screen),
        (vec![marked, dialog, other], 3, 3, 0)
    );
    assert_eq!(shown(&s, &mut renderer, &capture), (vec![other], 1, 1, 0));

    // Closed, the dialog and then the window (which ends its dialog's effect)
    // fade out on the screen, and are in no capture.
    for (index, at) in [(1, 1010), (0, 1020)] {
        let (surface, xdg, toplevel, _) = windows.remove(index);
        toplevel.destroy();
        xdg.destroy();
        surface.destroy();
        s.roundtrip();
        s.manager.reconcile(&mut s.comp.state);
        step(&mut s, &mut renderer, at);
        let capture = s.manager.capture_excluded();
        let (_, _, _, on_screen) = shown(&s, &mut renderer, &screen);
        assert_eq!(on_screen, 1);
        assert_eq!(shown(&s, &mut renderer, &capture), (vec![other], 1, 1, 0));
    }
}

/// Mutter paints a surface's background blur inside the surface actor's own
/// paint (meta-surface-content.c), so the window clones blur too, their
/// region and radius scaled with them: the overview's previews and the
/// Alt+Tab switcher's thumbnails.
#[cfg(feature = "drm")]
#[test]
fn window_clones_blur_what_is_behind_their_blur_region() {
    use smithay::backend::{
        allocator::Fourcc,
        renderer::{gles::GlesTexture, Bind, ExportMem, Offscreen, Renderer},
    };
    const W: i32 = 160;
    const H: i32 = 96;
    let Some(mut renderer) = headless_renderer() else {
        eprintln!("no surfaceless EGL: skipped");
        return;
    };
    let mut s = Session::new();
    let surface = s.app.surface();
    let base = s.app.globals.xdg_base.clone().unwrap();
    let xdg = base.get_xdg_surface(&surface, &s.app.qh, ());
    let _toplevel = xdg.get_toplevel(&s.app.qh, ());
    surface.commit();
    s.pump(|s| s.app.globals.configures >= 1);
    let server = s.app.server_surface(&s.comp, &surface);
    let id = s
        .manager
        .window_ids()
        .find(|id| s.manager.surface_of(*id).as_ref() == Some(&server))
        .unwrap();
    let size = s.manager.geometry(id).unwrap().size;
    // A clear window: all that shows in its clone is the blur.
    s.app.fill(&surface, size.w, size.h, [0; 4]);
    s.roundtrip();
    let effects = &mut s.comp.state.protocols.background_effects;
    effects.set_blur_supported(true);
    let manager = s.app.globals.effects.clone().unwrap();
    let effect = manager.get_background_effect(&surface, &s.app.qh, ());
    let compositor = s.app.globals.compositor.clone().unwrap();

    let view = View {
        offset: (0, 0),
        scale: 1.0,
    };
    let slot = Rectangle::new((16, 16).into(), (64, 48).into());
    let preview = |clip| crate::overview::OverviewLayout {
        previews: vec![crate::overview::Preview {
            id,
            rect: slot,
            exact: slot.to_f64(),
            scale: 64.0 / f64::from(size.w),
            active: false,
            alpha: 1.0,
            clip,
        }],
        ..Default::default()
    };
    // One-pixel white stripes on black, under the clones.
    let stripes = [(
        Color32F::new(1.0, 1.0, 1.0, 1.0),
        (0..W / 2)
            .map(|x| Rectangle::new((2 * x, 0).into(), (1, H).into()))
            .collect::<Vec<_>>(),
    )];
    // The mean step between neighbouring pixels of row `y` over `x`:
    // about 255 across sharp stripes, near 0 where they are blurred.
    let step = |pixels: &[u8], x: std::ops::Range<i32>, y: i32| {
        let red = |x: i32| i32::from(pixels[((y * W + x) * 4) as usize]);
        let count = x.len() as i32;
        x.map(|x| (red(x + 1) - red(x)).abs()).sum::<i32>() / count
    };
    let mut draw =
        |s: &Session, layout: Option<&crate::overview::OverviewLayout>, thumbnails: &[_]| {
            let mut mipmaps = crate::scaled_surface::Mipmaps::default();
            let mut scene = scene_elements(
                &mut renderer,
                &s.manager,
                &mut mipmaps,
                &Default::default(),
                &s.comp.state,
                view,
                true,
                // The overview's scene has no windows of its own.
                Some(&Default::default()),
                None,
                None,
                Ghosts::Omitted,
                &HashSet::new(),
            );
            scene.top = switcher_elements(
                &mut renderer,
                &mut mipmaps,
                &s.comp.state,
                &s.manager,
                view,
                thumbnails,
                &HashSet::new(),
            );
            let previews = preview_elements(
                &mut renderer,
                &mut mipmaps,
                &s.manager,
                view,
                layout,
                &HashSet::new(),
            );
            scene.blur_clones(&s.comp.state, &previews, view.scale);
            let output = Rectangle::from_size((W, H).into());
            let mut texture: GlesTexture = renderer
                .create_buffer(Fourcc::Abgr8888, (W, H).into())
                .unwrap();
            let mut target = renderer.bind(&mut texture).unwrap();
            let mut frame = renderer
                .render(&mut target, output.size, Transform::Normal)
                .unwrap();
            draw_scene(
                &mut frame,
                Color32F::BLACK,
                &[],
                &scene,
                Target {
                    output,
                    damage: &[output],
                    scale: 1.0,
                    blank_alpha: 0.0,
                    tint: None,
                    colors: &Default::default(),
                    opaque: false,
                },
                &stripes,
                &previews,
            )
            .unwrap();
            let _ = frame.finish().unwrap();
            let mapping = renderer
                .copy_framebuffer(
                    &target,
                    Rectangle::from_size((W, H).into()),
                    Fourcc::Abgr8888,
                )
                .unwrap();
            let pixels = renderer.map_texture(&mapping).unwrap().to_vec();
            // What a change under one pixel of the clone repaints.
            let damage = scene.blur_damage(
                vec![Rectangle::new((40, 40).into(), (1, 1).into())],
                output,
                &[],
            );
            (pixels, scene.blurs_live(), damage)
        };
    let commit_region = |s: &mut Session, rect: Option<(i32, i32, i32, i32)>| {
        let region = rect.map(|(x, y, w, h)| {
            let region = compositor.create_region(&s.app.qh, ());
            region.add(x, y, w, h);
            region
        });
        effect.set_blur_region(region.as_ref());
        surface.commit();
        s.roundtrip();
    };
    let inside = 20..76;
    let beside = 100..150;

    // No region: a sharp clone, and nothing extra to draw or repaint.
    let layout = preview(None);
    let (pixels, live, damage) = draw(&s, Some(&layout), &[]);
    assert!(step(&pixels, inside.clone(), 40) > 128);
    assert!(!live);
    assert_eq!(damage.len(), 1);

    commit_region(&mut s, Some((0, 0, size.w, size.h)));
    let (pixels, live, damage) = draw(&s, Some(&layout), &[]);
    assert!(
        step(&pixels, inside.clone(), 40) < 16,
        "preview not blurred: {}",
        step(&pixels, inside.clone(), 40)
    );
    // Outside the preview the stripes stay sharp.
    assert!(step(&pixels, beside.clone(), 40) > 128);
    assert!(step(&pixels, inside.clone(), 8) > 128);
    assert!(step(&pixels, inside.clone(), 72) > 128);
    // A change beneath repaints all the blur samples.
    assert!(live);
    assert!(
        damage.iter().any(|d| d.contains_rect(slot_physical(slot))),
        "{damage:?}"
    );

    // The region is mapped into the scaled clone: the left half alone.
    commit_region(&mut s, Some((0, 0, size.w / 2, size.h)));
    let (pixels, ..) = draw(&s, Some(&layout), &[]);
    assert!(step(&pixels, 20..44, 40) < 16);
    assert!(step(&pixels, 52..76, 40) > 128);

    // A clipped clone blurs nothing past its clip.
    commit_region(&mut s, Some((0, 0, size.w, size.h)));
    let clipped = preview(Some(Rectangle::new((0, 0).into(), (48, H).into())));
    let (pixels, ..) = draw(&s, Some(&clipped), &[]);
    assert!(step(&pixels, 20..44, 40) < 16);
    assert!(step(&pixels, 52..76, 40) > 128);

    // The switcher's thumbnail.
    let thumbnails = [tuna_shell_control::SwitcherThumbnail {
        window: id,
        x: 16,
        y: 16,
        width: 64,
        height: 48,
        opacity: 255,
    }];
    let at = switcher_previews(&s.manager, &thumbnails)[0].rect;
    let row = at.loc.y + at.size.h / 2;
    let (pixels, ..) = draw(&s, None, &thumbnails);
    let within = at.loc.x + 4..at.loc.x + at.size.w - 4;
    assert!(
        step(&pixels, within.clone(), row) < 16,
        "thumbnail not blurred"
    );
    assert!(step(&pixels, beside.clone(), row) > 128);

    // Region removed: sharp again.
    commit_region(&mut s, None);
    let (pixels, live, _) = draw(&s, Some(&layout), &thumbnails);
    assert!(step(&pixels, inside.clone(), 40) > 128);
    assert!(!live);

    // The window blurred behind as a whole (Blur my Shell's applications):
    // its preview stays sharp until `blur-on-overview`, the default.
    let whole = vec![(server.clone(), vec![Rectangle::from_size(size)])];
    let effects = |s: &mut Session, windows: &[_], overview| {
        let effects = &mut s.comp.state.protocols.background_effects;
        effects.set_blurred_windows(windows.to_vec());
        effects.set_overview_windows(overview);
    };
    effects(&mut s, &whole, false);
    let (pixels, live, damage) = draw(&s, Some(&layout), &[]);
    assert!(step(&pixels, inside.clone(), 40) > 128);
    assert!(!live);
    assert_eq!(damage.len(), 1);
    // Turned on live: blurred in the preview alone, not the thumbnail.
    effects(&mut s, &whole, true);
    let (pixels, live, _) = draw(&s, Some(&layout), &[]);
    assert!(
        step(&pixels, inside.clone(), 40) < 16,
        "preview of a whole-window blur not blurred: {}",
        step(&pixels, inside.clone(), 40)
    );
    assert!(step(&pixels, beside.clone(), 40) > 128);
    assert!(live);
    let (pixels, ..) = draw(&s, None, &thumbnails);
    assert!(step(&pixels, within, row) > 128, "thumbnail changed");
    // The client's own region wins: blurred there once, nowhere else.
    commit_region(&mut s, Some((0, 0, size.w / 2, size.h)));
    let (pixels, ..) = draw(&s, Some(&layout), &[]);
    assert!(step(&pixels, 20..44, 40) < 16);
    assert!(step(&pixels, 52..76, 40) > 128);
    commit_region(&mut s, None);
    // A window the policy does not list is not among them.
    effects(&mut s, &[], true);
    let (pixels, live, _) = draw(&s, Some(&layout), &[]);
    assert!(step(&pixels, inside.clone(), 40) > 128);
    assert!(!live);
    // Turned off live.
    effects(&mut s, &whole, false);
    let (pixels, live, _) = draw(&s, Some(&layout), &[]);
    assert!(step(&pixels, inside, 40) > 128);
    assert!(!live);
}

#[cfg(feature = "drm")]
fn slot_physical(slot: Rectangle<i32, Logical>) -> Rectangle<i32, smithay::utils::Physical> {
    Rectangle::new(
        (slot.loc.x, slot.loc.y).into(),
        (slot.size.w, slot.size.h).into(),
    )
}

/// Scroll mode with a second output to the right of the primary and three
/// columns, the view on the first, so that the third reaches past the
/// primary's right edge. `None` without surfaceless EGL.
#[cfg(feature = "drm")]
fn overflowing_strip() -> Option<Stash> {
    let renderer = headless_renderer()?;
    let mut s = Session::new();
    s.comp.state.add_output("tuna-0", None, 1280, 800);
    s.comp.state.add_output("secondary", None, 1024, 768);
    s.comp.state.set_output_location("secondary", (1280, 0));
    s.manager.set_scroll(&mut s.comp.state, true);
    let mut t = Stash {
        renderer,
        s,
        front: 0,
        stashed: 0,
        clients: Vec::new(),
    };
    for _ in 0..3 {
        t.open_sized(600, 400);
    }
    let first = t.clients[0].0;
    assert!(t.s.manager.focus(&mut t.s.comp.state, Some(first)));
    t.s.manager.reconcile(&mut t.s.comp.state);
    for _ in 0..400 {
        if !t.s.manager.step_strip_view(0.016) && !t.s.manager.strip_animating() {
            break;
        }
    }
    // Their map effects are over.
    t.step(0);
    t.step(1000);
    Some(t)
}

/// Where the size-change and closing snapshots are drawn on the output at
/// the origin.
#[cfg(feature = "drm")]
fn snapshots_drawn(t: &mut Stash) -> Vec<Rectangle<i32, smithay::utils::Physical>> {
    let scene = scene_elements(
        &mut t.renderer,
        &t.s.manager,
        &mut Default::default(),
        &Default::default(),
        &t.s.comp.state,
        View {
            offset: (0, 0),
            scale: 1.0,
        },
        true,
        None,
        None,
        None,
        Ghosts::Drawn,
        &HashSet::new(),
    );
    scene
        .snapshots
        .iter()
        .map(|(_, element, _)| element.geometry(1.0.into()))
        .collect()
}

/// ADR 0019 slice 2: a closing strip window's ghost stays on the strip's
/// output.
#[cfg(feature = "drm")]
#[test]
fn a_closing_strip_windows_ghost_stays_off_the_neighbouring_output() {
    let Some(mut t) = overflowing_strip() else {
        eprintln!("no surfaceless EGL: skipped");
        return;
    };
    let third = t.s.manager.geometry(t.clients[2].0).unwrap();
    assert!(third.loc.x + third.size.w > 1280, "{third:?}");
    let (_, surface, xdg, toplevel) = t.clients.pop().unwrap();
    toplevel.destroy();
    xdg.destroy();
    surface.destroy();
    t.s.roundtrip();
    t.step(1001);
    assert_eq!(t.s.manager.window_lifecycle().ghosts().count(), 1);
    let drawn = snapshots_drawn(&mut t);
    assert!(
        drawn.iter().all(|r| r.loc.x + r.size.w <= 1280),
        "{drawn:?}"
    );
}

/// ADR 0019 slice 2: a strip window's size-change snapshot is cut to the
/// strip's output.
#[cfg(feature = "drm")]
#[test]
fn a_strip_size_change_snapshot_is_cut_to_the_strips_output() {
    use smithay::backend::allocator::Fourcc;
    use smithay::backend::renderer::Offscreen;
    let Some(mut t) = overflowing_strip() else {
        eprintln!("no surfaceless EGL: skipped");
        return;
    };
    let third = t.clients[2].0;
    // An old frame straddling the primary's right edge.
    let from = Rectangle::new((1180, 100).into(), (200, 100).into());
    let texture = t
        .renderer
        .create_buffer(Fourcc::Abgr8888, (200, 100).into())
        .unwrap();
    t.s.manager.size_changes_mut().begin(
        third,
        from,
        from,
        from.size,
        crate::size_change::Snapshot {
            texture,
            id: Id::new(),
        },
        Duration::from_millis(1000),
    );
    assert_eq!(
        snapshots_drawn(&mut t),
        [Rectangle::new((1180, 100).into(), (100, 100).into())]
    );
}

/// The scroll-mode overview's wheel (#3513): [`overview_wheel_step`] with
/// the real window manager and state. A `Runtime` needs a display, so the
/// decision it makes for a scroll lives in that function; the gtk-shell
/// proof G-SCROLL-OVERVIEW-ORDER drives the call site.
mod overview_wheel {
    use super::*;
    use crate::overview::WheelSteps;
    use crate::windows::{AxisStop, ManagerInput, ScrollSource, SessionMode};

    const OPEN: OverviewWheelGate = OverviewWheelGate {
        overview_open: true,
        app_grid: false,
        search: false,
        secondary: false,
    };

    /// A session in scroll mode on four fixed workspaces, the first active.
    fn scroll_session() -> Session {
        let mut s = Session::new();
        s.manager.apply_workspace_policy(
            &mut s.comp.state,
            tuna_shell_control::WorkspacePolicy {
                dynamic: false,
                fixed_count: 4,
                ..Default::default()
            },
        );
        s.manager.set_scroll(&mut s.comp.state, true);
        assert_eq!(s.manager.session_mode(), SessionMode::Scroll);
        assert_eq!(s.manager.workspace_popup().0, 0);
        s
    }

    fn wheel(vertical: f64, time: u32) -> ManagerInput {
        ManagerInput::Axis {
            horizontal: 0.0,
            vertical,
            source: ScrollSource::Wheel,
            inverted: false,
            stop: AxisStop::NONE,
            time,
        }
    }

    fn scroll(
        s: &mut Session,
        wheel_steps: &mut WheelSteps,
        gate: OverviewWheelGate,
        input: &ManagerInput,
    ) -> (bool, u32) {
        let consumed =
            overview_wheel_step(wheel_steps, &mut s.manager, &mut s.comp.state, gate, input);
        (consumed, s.manager.workspace_popup().0)
    }

    /// A point of the screen, on a coarse grid, where `hit` holds.
    fn find(s: &Session, hit: impl Fn(&Session, f64, f64) -> bool) -> (f64, f64) {
        (0..1200)
            .step_by(8)
            .flat_map(|y| {
                (0..1600)
                    .step_by(8)
                    .map(move |x| (f64::from(x), f64::from(y)))
            })
            .find(|&(x, y)| hit(s, x, y))
            .expect("a point to scroll over")
    }

    fn point_at(s: &mut Session, (x, y): (f64, f64)) {
        s.manager
            .pointer_motion(&mut s.comp.state, (x, y).into(), 1);
    }

    #[test]
    fn a_vertical_scroll_steps_the_open_overviews_column_one_workspace_at_a_time() {
        let mut s = scroll_session();
        let mut steps = WheelSteps::default();
        // Down, one workspace for a detent, and the scroll is the overview's.
        assert_eq!(
            scroll(&mut s, &mut steps, OPEN, &wheel(120.0, 1000)),
            (true, 1)
        );
        // A second detent inside the cooldown is taken and does nothing.
        assert_eq!(
            scroll(&mut s, &mut steps, OPEN, &wheel(120.0, 1010)),
            (true, 1)
        );
        assert_eq!(
            scroll(&mut s, &mut steps, OPEN, &wheel(120.0, 1500)),
            (true, 2)
        );
        // Up goes back the same way.
        assert_eq!(
            scroll(&mut s, &mut steps, OPEN, &wheel(-120.0, 2000)),
            (true, 1)
        );
        // Less than a detent waits for the rest.
        assert_eq!(
            scroll(&mut s, &mut steps, OPEN, &wheel(-60.0, 2500)),
            (true, 1)
        );
        assert_eq!(
            scroll(&mut s, &mut steps, OPEN, &wheel(-60.0, 2510)),
            (true, 0)
        );
        // The first workspace has nothing above it: consumed, and it stays.
        assert_eq!(
            scroll(&mut s, &mut steps, OPEN, &wheel(-120.0, 3000)),
            (true, 0)
        );
    }

    #[test]
    fn only_a_scroll_is_the_overviews_wheel() {
        let mut s = scroll_session();
        let mut steps = WheelSteps::default();
        let motion = ManagerInput::Motion {
            pos: (10.0, 10.0).into(),
            time: 1000,
        };
        assert_eq!(scroll(&mut s, &mut steps, OPEN, &motion), (false, 0));
        // A sideways scroll is no step but stays out of the clients' way too.
        let sideways = ManagerInput::Axis {
            horizontal: 120.0,
            vertical: 0.0,
            source: ScrollSource::Wheel,
            inverted: false,
            stop: AxisStop::NONE,
            time: 1000,
        };
        assert_eq!(scroll(&mut s, &mut steps, OPEN, &sideways), (true, 0));
    }

    #[test]
    fn a_scroll_outside_the_scroll_mode_overview_is_left_alone() {
        let scroll_closed = OverviewWheelGate {
            overview_open: false,
            ..OPEN
        };
        let grid = OverviewWheelGate {
            app_grid: true,
            ..OPEN
        };
        let search = OverviewWheelGate {
            search: true,
            ..OPEN
        };
        let secondary = OverviewWheelGate {
            secondary: true,
            ..OPEN
        };
        for (what, gate) in [
            ("a closed overview", scroll_closed),
            ("the app grid", grid),
            ("the search results", search),
            ("a secondary monitor", secondary),
        ] {
            let mut s = scroll_session();
            let mut steps = WheelSteps::default();
            assert_eq!(
                scroll(&mut s, &mut steps, gate, &wheel(120.0, 1000)),
                (false, 0),
                "{what}"
            );
        }
        // GNOME's overview scrolls its own way.
        let mut s = scroll_session();
        s.manager.set_scroll(&mut s.comp.state, false);
        let mut steps = WheelSteps::default();
        assert_eq!(
            scroll(&mut s, &mut steps, OPEN, &wheel(120.0, 1000)),
            (false, 0)
        );
    }

    #[test]
    fn a_scroll_over_a_layer_surface_is_the_surfaces_own() {
        let mut s = scroll_session();
        let surface = s.shell.surface();
        let layer = s
            .shell
            .globals
            .layer_shell
            .as_ref()
            .unwrap()
            .get_layer_surface(
                &surface,
                None,
                Layer::Top,
                "tuna-overview-wheel".into(),
                &s.shell.qh,
                (),
            );
        layer.set_size(64, 48);
        surface.commit();
        s.pump(|s| s.shell.globals.layer_configured);
        s.shell.draw(&surface, 64, 48);
        s.roundtrip();
        let over = find(&s, |s, x, y| {
            crate::layer::topmost_layer_at(&s.comp.state, x as i32, y as i32).is_some()
        });
        let beside = find(&s, |s, x, y| {
            crate::layer::topmost_layer_at(&s.comp.state, x as i32, y as i32).is_none()
        });
        let mut steps = WheelSteps::default();
        point_at(&mut s, over);
        assert_eq!(
            scroll(&mut s, &mut steps, OPEN, &wheel(120.0, 1000)),
            (false, 0)
        );
        point_at(&mut s, beside);
        assert_eq!(
            scroll(&mut s, &mut steps, OPEN, &wheel(120.0, 2000)),
            (true, 1)
        );
    }

    #[test]
    fn a_scroll_over_a_popup_is_the_popups_own() {
        let mut s = scroll_session();
        let (_, _, _, xdg) = s.window();
        let positioner = s
            .app
            .globals
            .xdg_base
            .as_ref()
            .unwrap()
            .create_positioner(&s.app.qh, ());
        positioner.set_size(64, 48);
        positioner.set_anchor_rect(10, 10, 1, 1);
        positioner.set_anchor(Anchor::TopLeft);
        positioner.set_gravity(Gravity::BottomRight);
        let popup_surface = s.app.surface();
        let popup_xdg =
            s.app
                .globals
                .xdg_base
                .as_ref()
                .unwrap()
                .get_xdg_surface(&popup_surface, &s.app.qh, ());
        let _popup = popup_xdg.get_popup(Some(&xdg), &positioner, &s.app.qh, ());
        popup_surface.commit();
        s.pump(|s| s.app.globals.popup_configured);
        s.app.draw(&popup_surface, 64, 48);
        s.roundtrip();
        let over = find(&s, |s, x, y| {
            s.manager.popup_at(&s.comp.state, (x, y).into()).is_some()
        });
        let beside = find(&s, |s, x, y| {
            s.manager.popup_at(&s.comp.state, (x, y).into()).is_none()
        });
        let mut steps = WheelSteps::default();
        point_at(&mut s, over);
        assert_eq!(
            scroll(&mut s, &mut steps, OPEN, &wheel(120.0, 1000)),
            (false, 0)
        );
        point_at(&mut s, beside);
        assert_eq!(
            scroll(&mut s, &mut steps, OPEN, &wheel(120.0, 2000)),
            (true, 1)
        );
    }
}

/// A touchpad ends a scroll gesture with an axis event of no distance and
/// `stop` set (#4159). These go through [`overview_wheel_route`], the
/// decision the runtime makes for every scroll, so they fail when the
/// lift stops clearing the distance the gesture gathered: two separate
/// 30 px gestures must not add up to one 60 px step.
mod overview_gesture_end {
    use super::*;
    use crate::overview::WheelSteps;
    use crate::windows::{AxisStop, ManagerInput, ScrollSource, SessionMode};

    const OPEN: OverviewWheelGate = OverviewWheelGate {
        overview_open: true,
        app_grid: false,
        search: false,
        secondary: false,
    };
    const VERTICAL_LIFT: AxisStop = AxisStop {
        horizontal: false,
        vertical: true,
    };
    const SIDEWAYS_LIFT: AxisStop = AxisStop {
        horizontal: true,
        vertical: false,
    };

    fn scroll_session() -> Session {
        let mut s = Session::new();
        s.manager.apply_workspace_policy(
            &mut s.comp.state,
            tuna_shell_control::WorkspacePolicy {
                dynamic: false,
                fixed_count: 4,
                ..Default::default()
            },
        );
        s.manager.set_scroll(&mut s.comp.state, true);
        assert_eq!(s.manager.session_mode(), SessionMode::Scroll);
        s
    }

    fn finger(horizontal: f64, vertical: f64, stop: AxisStop, time: u32) -> ManagerInput {
        ManagerInput::Axis {
            horizontal,
            vertical,
            source: ScrollSource::Finger,
            inverted: false,
            stop,
            time,
        }
    }

    /// The two wheels of the runtime and what one scroll did: whether it
    /// was consumed, and the columns it panned.
    struct Wheels {
        session: Session,
        vertical: WheelSteps,
        pan: WheelSteps,
    }

    impl Wheels {
        fn new() -> Self {
            Self {
                session: scroll_session(),
                vertical: WheelSteps::default(),
                pan: WheelSteps::default(),
            }
        }

        fn route(&mut self, gate: OverviewWheelGate, input: ManagerInput) -> (bool, i32) {
            let s = &mut self.session;
            overview_wheel_route(
                &mut self.vertical,
                &mut self.pan,
                &mut s.manager,
                &mut s.comp.state,
                gate,
                &input,
            )
        }

        fn workspace(&self) -> u32 {
            self.session.manager.workspace_popup().0
        }
    }

    #[test]
    fn a_sideways_lift_clears_the_partial_pan() {
        let mut w = Wheels::new();
        assert_eq!(
            w.route(OPEN, finger(30.0, 0.0, AxisStop::NONE, 1000)),
            (true, 0)
        );
        // The lift carries no distance, so it is no sideways scroll.
        assert_eq!(
            w.route(OPEN, finger(0.0, 0.0, SIDEWAYS_LIFT, 1010)),
            (true, 0)
        );
        assert_eq!(
            w.route(OPEN, finger(30.0, 0.0, AxisStop::NONE, 1500)),
            (true, 0),
            "the first 30 px did not carry over"
        );
        // Without a lift in between, the same two halves make one step.
        assert_eq!(
            w.route(OPEN, finger(30.0, 0.0, AxisStop::NONE, 2000)),
            (true, 1)
        );
        assert_eq!(w.workspace(), 0, "a pan is not a workspace step");
    }

    #[test]
    fn a_vertical_lift_clears_the_partial_step_the_overview_did_not_get() {
        let mut w = Wheels::new();
        assert_eq!(
            w.route(OPEN, finger(0.0, 30.0, AxisStop::NONE, 1000)),
            (true, 0)
        );
        // The fingers lift while the app grid has the scroll: the wheel
        // does not see the lift, the runtime still clears it.
        let grid = OverviewWheelGate {
            app_grid: true,
            ..OPEN
        };
        assert_eq!(
            w.route(grid, finger(0.0, 0.0, VERTICAL_LIFT, 1010)),
            (false, 0)
        );
        assert_eq!(
            w.route(OPEN, finger(0.0, 30.0, AxisStop::NONE, 1500)),
            (true, 0),
            "the first 30 px did not carry over"
        );
        assert_eq!(w.workspace(), 0);
        assert_eq!(
            w.route(OPEN, finger(0.0, 30.0, AxisStop::NONE, 2000)),
            (true, 0)
        );
        assert_eq!(w.workspace(), 1, "without the lift the halves make a step");
    }

    #[test]
    fn a_sideways_lift_clears_the_partial_pan_the_overview_did_not_get() {
        let mut w = Wheels::new();
        assert_eq!(
            w.route(OPEN, finger(30.0, 0.0, AxisStop::NONE, 1000)),
            (true, 0)
        );
        let search = OverviewWheelGate {
            search: true,
            ..OPEN
        };
        assert_eq!(
            w.route(search, finger(0.0, 0.0, SIDEWAYS_LIFT, 1010)),
            (false, 0)
        );
        assert_eq!(
            w.route(OPEN, finger(30.0, 0.0, AxisStop::NONE, 1500)),
            (true, 0)
        );
    }

    #[test]
    fn a_lift_on_the_other_axis_leaves_the_partial_pan_alone() {
        let mut w = Wheels::new();
        assert_eq!(
            w.route(OPEN, finger(30.0, 0.0, AxisStop::NONE, 1000)),
            (true, 0)
        );
        assert_eq!(
            w.route(OPEN, finger(0.0, 0.0, VERTICAL_LIFT, 1010)),
            (true, 0)
        );
        assert_eq!(
            w.route(OPEN, finger(30.0, 0.0, AxisStop::NONE, 1500)),
            (true, 1)
        );
    }
}

/// The rounded-corner proofs (`G-ROUND-CORNERS`) set
/// `TUNA_REQUIRE_ROUND_CORNER_GL`, so a runner without surfaceless EGL
/// cannot pass them by skipping.
#[cfg(feature = "drm")]
fn skipped_without_gl() {
    assert!(
        std::env::var_os("TUNA_REQUIRE_ROUND_CORNER_GL").is_none(),
        "no surfaceless EGL, and the rounded-corner proof requires it"
    );
    eprintln!("no surfaceless EGL: skipped");
}

/// The red channel of the scene drawn on a `w` x `h` output at `scale`
/// (windows only, cleared to black), `tint` and a modal `dim` applied as
/// the frame and a dimmed parent apply them.
#[cfg(feature = "drm")]
fn red_channel(
    renderer: &mut GlesRenderer,
    s: &Session,
    (w, h): (i32, i32),
    scale: f64,
    tint: Option<&FrameColor>,
    dim: f32,
) -> Vec<u8> {
    use smithay::backend::{
        allocator::Fourcc,
        renderer::{gles::GlesTexture, Bind, ExportMem, Offscreen, Renderer},
    };
    let mut mipmaps = crate::scaled_surface::Mipmaps::default();
    let view = View {
        offset: (0, 0),
        scale,
    };
    let mut scene = scene_elements(
        renderer,
        &s.manager,
        &mut mipmaps,
        &Default::default(),
        &s.comp.state,
        view,
        true,
        None,
        None,
        None,
        Ghosts::Omitted,
        &HashSet::new(),
    );
    if dim < 1.0 {
        scene.brightness.iter_mut().for_each(|b| *b = dim);
        scene.dim_program = crate::modal_dim::program(renderer);
        assert!(scene.dim_program.is_some());
    }
    let output = Rectangle::from_size((w, h).into());
    let mut texture: GlesTexture = renderer
        .create_buffer(Fourcc::Abgr8888, (w, h).into())
        .unwrap();
    let mut target = renderer.bind(&mut texture).unwrap();
    let mut gl = renderer
        .render(&mut target, output.size, Transform::Normal)
        .unwrap();
    draw_scene(
        &mut gl,
        Color32F::BLACK,
        &[],
        &scene,
        Target {
            output,
            damage: &[output],
            scale,
            blank_alpha: 0.0,
            tint,
            colors: &Default::default(),
            opaque: true,
        },
        &[],
        &[],
    )
    .unwrap();
    let _ = gl.finish().unwrap();
    let mapping = renderer
        .copy_framebuffer(
            &target,
            Rectangle::from_size((w, h).into()),
            Fourcc::Abgr8888,
        )
        .unwrap();
    let pixels = renderer.map_texture(&mapping).unwrap();
    pixels.chunks(4).map(|pixel| pixel[0]).collect()
}

/// Whether the window drawn in `red` (a `w` wide red channel) has all four
/// corners of its bounding box clipped away and its middle drawn, `None`
/// when no window is drawn.
#[cfg(feature = "drm")]
fn drawn_rounded(red: &[u8], w: i32) -> Option<bool> {
    const SEEN: u8 = 8;
    let h = red.len() as i32 / w;
    let at = |x: i32, y: i32| red[(y * w + x) as usize];
    let lit: Vec<(i32, i32)> = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .filter(|&(x, y)| at(x, y) > SEEN)
        .collect();
    let left = lit.iter().map(|p| p.0).min()?;
    let right = lit.iter().map(|p| p.0).max()?;
    let top = lit.iter().map(|p| p.1).min()?;
    let bottom = lit.iter().map(|p| p.1).max()?;
    let middle = at((left + right) / 2, (top + bottom) / 2) > SEEN;
    let corners = [(left, top), (right, top), (left, bottom), (right, bottom)];
    let clipped = corners.iter().all(|&(x, y)| at(x, y) <= SEEN);
    let square = corners.iter().all(|&(x, y)| at(x, y) > SEEN);
    assert!(clipped || square, "some corners clipped, some not");
    Some(middle && clipped)
}

/// #3511: a floating window of an app on `round-corner-app-ids` (Zen
/// Browser by default) is drawn with its square corners clipped to the
/// 15 px radius, its centre untouched. The same window with the list
/// emptied, or maximized, or of another app, stays square.
#[cfg(feature = "drm")]
#[test]
fn a_listed_apps_window_is_drawn_with_rounded_corners() {
    const BODY: [u8; 4] = [200, 160, 120, 255];
    // The red channel of BODY, and of the black the scene is cleared to.
    const RED: u8 = 120;
    let Some(mut renderer) = headless_renderer() else {
        skipped_without_gl();
        return;
    };
    // The clip also compiles over the modal dim, for a dimmed parent.
    assert!(crate::modal_dim::clip_program(&mut renderer).is_some());
    let mut s = Session::new();
    let globals = &s.app.globals;
    let base = globals.xdg_base.clone().unwrap();
    let surface = s.app.surface();
    let xdg = base.get_xdg_surface(&surface, &s.app.qh, ());
    let toplevel = xdg.get_toplevel(&s.app.qh, ());
    toplevel.set_app_id("zen".into());
    surface.commit();
    s.pump(|s| s.app.globals.configures >= 1);
    let server = s.app.server_surface(&s.comp, &surface);
    let id = s
        .manager
        .window_ids()
        .find(|id| s.manager.surface_of(*id).as_ref() == Some(&server))
        .unwrap();
    let frame = s.manager.geometry(id).unwrap();
    s.app.fill(&surface, frame.size.w, frame.size.h, BODY);
    s.roundtrip();
    s.manager.reconcile(&mut s.comp.state);
    let (w, h) = (
        frame.loc.x + frame.size.w + 8,
        frame.loc.y + frame.size.h + 8,
    );
    // The tint Night Light puts on the frame: half the red.
    let tint = FrameColor::night_light(
        &mut renderer,
        Some(crate::night_light::ColorGains {
            red: 0.5,
            green: 1.0,
            blue: 1.0,
        }),
    )
    .unwrap();

    // The red channel of the window's corner pixel and its centre, and of
    // a pixel just past the corner arc along its top edge, at `scale`,
    // under a tint or a modal dim. 0 is the black behind the window.
    let shown = |renderer: &mut GlesRenderer,
                 s: &Session,
                 scale: f64,
                 tint: Option<&FrameColor>,
                 dim: f32|
     -> [u8; 3] {
        let size = (
            (f64::from(w) * scale).ceil() as i32,
            (f64::from(h) * scale).ceil() as i32,
        );
        let red = red_channel(renderer, s, size, scale, tint, dim);
        let px = |x: f64, y: f64| {
            red[((y * scale).round() as i32 * size.0 + (x * scale).round() as i32) as usize]
        };
        let (x, y) = (f64::from(frame.loc.x), f64::from(frame.loc.y));
        [
            px(x, y),
            px(
                x + f64::from(frame.size.w) / 2.0,
                y + f64::from(frame.size.h) / 2.0,
            ),
            px(x + 20.0, y),
        ]
    };
    let near = |got: [u8; 3], want: [u8; 3]| {
        let ok = got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 3);
        assert!(ok, "{got:?} is not {want:?}");
    };
    let plain = |renderer: &mut GlesRenderer, s: &Session| shown(renderer, s, 1.0, None, 1.0);

    assert_eq!(s.manager.round_corner_radius(id), 15);
    assert_eq!(plain(&mut renderer, &s), [0, RED, RED]);
    // Under the Night Light tint, a modal dim, and at a fractional scale.
    near(
        shown(&mut renderer, &s, 1.0, Some(&tint), 1.0),
        [0, RED / 2, RED / 2],
    );
    near(
        shown(&mut renderer, &s, 1.0, None, 0.5),
        [0, RED / 2, RED / 2],
    );
    near(
        shown(&mut renderer, &s, 1.0, Some(&tint), 0.5),
        [0, RED / 4, RED / 4],
    );
    near(shown(&mut renderer, &s, 1.5, None, 1.0), [0, RED, RED]);
    // Maximized windows are square.
    assert!(s.manager.set_maximized(&mut s.comp.state, id, true));
    s.manager.reconcile(&mut s.comp.state);
    assert_eq!(s.manager.round_corner_radius(id), 0);
    assert!(s.manager.set_maximized(&mut s.comp.state, id, false));
    s.manager.reconcile(&mut s.comp.state);
    assert_eq!(plain(&mut renderer, &s), [0, RED, RED]);
    // An empty list turns it off, under the tint and the dim too.
    s.manager.set_round_corner_app_ids(Vec::<String>::new());
    assert_eq!(plain(&mut renderer, &s), [RED; 3]);
    near(
        shown(&mut renderer, &s, 1.0, Some(&tint), 1.0),
        [RED / 2; 3],
    );
    near(shown(&mut renderer, &s, 1.0, None, 0.5), [RED / 2; 3]);
    // Another app is never rounded.
    s.manager.set_round_corner_app_ids(["org.example.Other"]);
    assert_eq!(plain(&mut renderer, &s), [RED; 3]);
}

/// #3991: `round-all-corners` rounds an unlisted app's floating window
/// too, live, and leaves it square when maximized or turned off again. Each
/// change bumps the generation the frame signature carries, so the corners
/// are repainted although no client damaged anything.
#[cfg(feature = "drm")]
#[test]
fn round_all_corners_rounds_an_unlisted_apps_window() {
    const BODY: [u8; 4] = [200, 160, 120, 255];
    const RED: u8 = 120;
    let Some(mut renderer) = headless_renderer() else {
        skipped_without_gl();
        return;
    };
    let mut s = Session::new();
    let base = s.app.globals.xdg_base.clone().unwrap();
    let surface = s.app.surface();
    let xdg = base.get_xdg_surface(&surface, &s.app.qh, ());
    let toplevel = xdg.get_toplevel(&s.app.qh, ());
    toplevel.set_app_id("firefox".into());
    surface.commit();
    s.pump(|s| s.app.globals.configures >= 1);
    let server = s.app.server_surface(&s.comp, &surface);
    let id = s
        .manager
        .window_ids()
        .find(|id| s.manager.surface_of(*id).as_ref() == Some(&server))
        .unwrap();
    let frame = s.manager.geometry(id).unwrap();
    s.app.fill(&surface, frame.size.w, frame.size.h, BODY);
    s.roundtrip();
    s.manager.reconcile(&mut s.comp.state);
    let size = (
        frame.loc.x + frame.size.w + 8,
        frame.loc.y + frame.size.h + 8,
    );
    // The red channel of the window's top left pixel: 0 is the black behind.
    let corner = |renderer: &mut GlesRenderer, s: &Session| {
        let red = red_channel(renderer, s, size, 1.0, None, 1.0);
        red[(frame.loc.y * size.0 + frame.loc.x) as usize]
    };

    assert_eq!(s.manager.round_corner_radius(id), 0, "off by default");
    assert_eq!(corner(&mut renderer, &s), RED);
    let before = s.manager.round_corner_generation();
    s.manager.set_round_all_corners(true);
    assert_ne!(s.manager.round_corner_generation(), before, "repaints");
    assert_eq!(s.manager.round_corner_radius(id), 15);
    assert_eq!(corner(&mut renderer, &s), 0);
    let on = s.manager.round_corner_generation();
    s.manager.set_round_all_corners(true);
    assert_eq!(s.manager.round_corner_generation(), on, "nothing changed");
    assert!(s.manager.set_maximized(&mut s.comp.state, id, true));
    s.manager.reconcile(&mut s.comp.state);
    assert_eq!(s.manager.round_corner_radius(id), 0, "maximized");
    assert!(s.manager.set_maximized(&mut s.comp.state, id, false));
    s.manager.reconcile(&mut s.comp.state);
    s.manager.set_round_all_corners(false);
    assert_ne!(s.manager.round_corner_generation(), on, "repaints");
    assert_eq!(s.manager.round_corner_radius(id), 0);
    assert_eq!(corner(&mut renderer, &s), RED);
}

/// #3991: a window that draws its own shadow margins (as browsers do) is
/// clipped to its window geometry, not its buffer: its frame's corners are
/// cut, a subsurface over one too, and the shadow stays, filling the cut
/// wedge.
#[cfg(feature = "drm")]
#[test]
fn round_all_corners_clips_a_shadowed_window_to_its_geometry() {
    use smithay::backend::allocator::Fourcc;
    use smithay::backend::renderer::ImportMem;
    // Margins: left, top, right, bottom, uneven as libadwaita's are.
    const MARGINS: (i32, i32, i32, i32) = (16, 10, 16, 16);
    // Premultiplied BGRA.
    const BODY: [u8; 4] = [200, 160, 120, 255];
    const SHADOW: [u8; 4] = [30, 30, 30, 80];
    const RED: u8 = 120;
    let Some(mut renderer) = headless_renderer() else {
        skipped_without_gl();
        return;
    };
    let (mut s, surface, xdg, id) = unlisted_toplevel();
    let (w, h) = (400, 300);
    let (left, top, right, bottom) = MARGINS;
    let (bw, bh) = (w + left + right, h + top + bottom);
    // The buffer: shadow margins around a body whose corners have the
    // radius `round`, the shadow showing past the arc.
    let buffer = |round: f64| -> Vec<u8> {
        (0..bh)
            .flat_map(|y| (0..bw).map(move |x| (x - left, y - top)))
            .flat_map(|(x, y)| {
                let inside = x >= 0 && y >= 0 && x < w && y < h;
                let dx = (round - (f64::from(x.min(w - 1 - x)) + 0.5)).max(0.0);
                let dy = (round - (f64::from(y.min(h - 1 - y)) + 0.5)).max(0.0);
                let cover = match inside {
                    false => 0.0,
                    true if dx > 0.0 && dy > 0.0 => (0.5 - (dx.hypot(dy) - round)).clamp(0.0, 1.0),
                    true => 1.0,
                };
                std::array::from_fn::<u8, 4, _>(|c| {
                    let (under, over) = (f64::from(SHADOW[c]), f64::from(BODY[c]));
                    (under + (over - under) * cover).round() as u8
                })
            })
            .collect()
    };
    xdg.set_window_geometry(left, top, w, h);
    s.app.fill_bytes(&surface, bw, bh, &buffer(0.0));
    s.roundtrip();
    s.manager.reconcile(&mut s.comp.state);
    let frame = s.manager.geometry(id).unwrap();
    assert_eq!((frame.size.w, frame.size.h), (w, h), "{frame:?}");
    let size = (1280, 800);
    let shot =
        |renderer: &mut GlesRenderer, s: &Session| red_channel(renderer, s, size, 1.0, None, 1.0);
    let at = |red: &[u8], x: i32, y: i32| red[(y * size.0 + x) as usize];
    let (x0, y0) = (frame.loc.x, frame.loc.y);
    let (x1, y1) = (x0 + w - 1, y0 + h - 1);
    let corners = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)];
    let shadow = SHADOW[2];
    let check = |red: &[u8], clipped: bool, what: &str| {
        for (x, y) in corners {
            let want = if clipped { shadow } else { RED };
            assert!(
                at(red, x, y).abs_diff(want) <= 3,
                "{what}: corner {x},{y} is {}, not {want}",
                at(red, x, y)
            );
        }
        // The body and the shadow beside the frame are as drawn.
        assert!(at(red, x0 + w / 2, y0 + h / 2).abs_diff(RED) <= 3, "{what}");
        assert!(at(red, x0 + 20, y0).abs_diff(RED) <= 3, "{what}: top edge");
        for (x, y) in [(x0 - 4, y0 + h / 2), (x0 - 4, y0 - 4), (x1 + 4, y1 + 4)] {
            assert!(
                at(red, x, y).abs_diff(shadow) <= 3,
                "{what}: shadow {x},{y}"
            );
        }
    };
    check(&shot(&mut renderer, &s), false, "off");
    s.manager.set_round_all_corners(true);
    check(&shot(&mut renderer, &s), true, "on");

    // Under the dim and the tint, the shadow still fills the wedge.
    let dimmed = red_channel(&mut renderer, &s, size, 1.0, None, 0.5);
    assert!(at(&dimmed, x0, y0).abs_diff(shadow / 2) <= 3);
    let tint = FrameColor::night_light(
        &mut renderer,
        Some(crate::night_light::ColorGains {
            red: 0.5,
            green: 1.0,
            blue: 1.0,
        }),
    )
    .unwrap();
    let tinted = red_channel(&mut renderer, &s, size, 1.0, Some(&tint), 1.0);
    assert!(at(&tinted, x0, y0).abs_diff(shadow / 2) <= 3);

    // A subsurface over the top left corner of the frame is cut too.
    let subcompositor = s.app.globals.subcompositor.clone().unwrap();
    let content = s.app.surface();
    let sub = subcompositor.get_subsurface(&content, &surface, &s.app.qh, ());
    sub.set_position(left, top);
    sub.set_desync();
    s.app.fill(&content, 64, 64, BODY);
    surface.commit();
    s.roundtrip();
    s.manager.reconcile(&mut s.comp.state);
    check(&shot(&mut renderer, &s), true, "under a subsurface");
    content.attach(None, 0, 0);
    content.commit();
    s.roundtrip();

    // A buffer stored upside down is cut at the same corners: the margins
    // are uneven, so a mapping that ignored the transform would miss them.
    let flipped: Vec<u8> = buffer(0.0)
        .chunks(bw as usize * 4)
        .rev()
        .flatten()
        .copied()
        .collect();
    surface.set_buffer_transform(wayland_client::protocol::wl_output::Transform::Flipped180);
    s.app.fill_bytes(&surface, bw, bh, &flipped);
    s.roundtrip();
    check(&shot(&mut renderer, &s), true, "flipped buffer");
    surface.set_buffer_transform(wayland_client::protocol::wl_output::Transform::Normal);
    s.app.fill_bytes(&surface, bw, bh, &buffer(0.0));
    s.roundtrip();

    // Its old frame while it changes size has no shadow: clipped whole.
    let texels = [200u8, 160, 120, 255].repeat((w * h) as usize);
    let texture = renderer
        .import_memory(&texels, Fourcc::Abgr8888, (w, h).into(), false)
        .unwrap();
    s.manager.size_changes_mut().begin(
        id,
        frame,
        frame,
        (w - 40, h).into(),
        crate::size_change::Snapshot {
            texture,
            id: Id::new(),
        },
        Duration::from_millis(5000),
    );
    let red = shot(&mut renderer, &s);
    assert!(
        corners.iter().all(|&(x, y)| at(&red, x, y) <= 3),
        "old frame"
    );
    s.manager
        .size_changes_mut()
        .skip(id, frame, frame, "test", Duration::from_millis(5000));
}

/// #3991: a client that rounds its own corners at about 15 px looks the
/// same with the option on, over a shadow that fades with the distance from
/// its arc and has libadwaita's 1 px outline. Square corners and clearly
/// smaller ones are still cut, and a repaint of the shadow margins alone
/// repaints the corners, whose fill is sampled from them.
#[cfg(feature = "drm")]
#[test]
fn round_all_corners_leaves_a_clients_own_corners_alone() {
    use smithay::backend::renderer::element::Element;
    let Some(mut renderer) = headless_renderer() else {
        skipped_without_gl();
        return;
    };
    let (mut s, surface, xdg, id) = unlisted_toplevel();
    let (w, h, left, top) = (400, 300, 16, 10);
    let (bw, bh) = (w + 32, h + 26);
    // White premultiplied shadows, so the red channel reads their alpha,
    // around a frame of radius `round` with a body of alpha `body`.
    let buffer = |round: f64, outline: f64, body: f64| -> Vec<u8> {
        (0..bh)
            .flat_map(|y| (0..bw).map(move |x| (x - left, y - top)))
            .flat_map(|(x, y)| {
                let from = |v: i32, len: i32| {
                    (f64::from(v) + 0.5 - f64::from(len) / 2.0).abs()
                        - (f64::from(len) / 2.0 - round)
                };
                let (qx, qy) = (from(x, w), from(y, h));
                let d = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - round;
                let fade =
                    |alpha: f64, reach: f64| alpha * (1.0 - d.max(0.0) / reach).max(0.0).powi(2);
                // The outline covers the first pixel outside the arc.
                let ring = outline * (0.5 - (d - 1.0)).clamp(0.0, 1.0);
                let shadow = 1.0 - (1.0 - fade(0.15, 19.0)) * (1.0 - fade(0.1, 7.0)) * (1.0 - ring);
                let cover = (0.5 - d).clamp(0.0, 1.0);
                let pixel = |content: f64| {
                    (content * body * cover + shadow * 255.0 * (1.0 - cover)).round() as u8
                };
                [pixel(200.0), pixel(160.0), pixel(120.0), pixel(255.0)]
            })
            .collect()
    };
    xdg.set_window_geometry(left, top, w, h);
    let draw = |s: &mut Session, pixels: &[u8]| {
        s.app.fill_bytes(&surface, bw, bh, pixels);
        s.roundtrip();
        s.manager.reconcile(&mut s.comp.state);
    };
    draw(&mut s, &buffer(15.0, 0.05, 1.0));
    let frame = s.manager.geometry(id).unwrap();
    let (x0, y0) = (frame.loc.x, frame.loc.y);
    let size = (1280, 800);
    let shots = |renderer: &mut GlesRenderer, s: &mut Session, scale: f64| {
        let out = (
            (f64::from(size.0) * scale) as i32,
            (f64::from(size.1) * scale) as i32,
        );
        [false, true].map(|on| {
            s.manager.set_round_all_corners(on);
            red_channel(renderer, s, out, scale, None, 1.0)
        })
    };

    // Normal and high contrast outlines.
    for outline in [0.05, 0.8] {
        draw(&mut s, &buffer(15.0, outline, 1.0));
        for scale in [1.0, 1.5, 2.0] {
            let [off, on] = shots(&mut renderer, &mut s, scale);
            let worst = off.iter().zip(&on).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(
                worst <= Some(3),
                "{outline} at {scale}: changed by {worst:?}"
            );
        }
    }

    // Square and 8 px corners, opaque and translucent, are cut to the
    // shadow just past the corner.
    for (round, body) in [(0.0, 1.0), (8.0, 1.0), (0.0, 0.6)] {
        for outline in [0.05, 0.8] {
            draw(&mut s, &buffer(round, outline, body));
            let [off, on] = shots(&mut renderer, &mut s, 1.0);
            let at = |red: &[u8], x: i32, y: i32| red[(y * size.0 + x) as usize];
            let past = at(&off, x0 - 2, y0 - 2);
            let what = format!("radius {round}, outline {outline}, body {body}");
            assert!(at(&off, x0 + 3, y0 + 3).abs_diff(past) > 20, "{what}");
            for (x, y) in [
                (x0 + 3, y0 + 3),
                (x0 + w - 4, y0 + 3),
                (x0 + 3, y0 + h - 4),
                (x0 + w - 4, y0 + h - 4),
            ] {
                assert!(
                    at(&on, x, y) <= past + 3,
                    "{what}: {x},{y} is {}, not {past}",
                    at(&on, x, y)
                );
            }
        }
    }

    // A square client that repaints only its shadow margins.
    let pixels = buffer(0.0, 0.05, 1.0);
    draw(&mut s, &pixels);
    let view = View {
        offset: (0, 0),
        scale: 1.0,
    };
    let mut mipmaps = crate::scaled_surface::Mipmaps::default();
    let mut element = |renderer: &mut GlesRenderer, s: &Session| {
        let mut scene = scene_elements(
            renderer,
            &s.manager,
            &mut mipmaps,
            &Default::default(),
            &s.comp.state,
            view,
            true,
            None,
            None,
            None,
            Ghosts::Omitted,
            &HashSet::new(),
        );
        assert_eq!(scene.elements.len(), 1);
        scene.elements.remove(0)
    };
    // Whether repainting `damage` of the buffer repaints the frame's top
    // left pixel.
    let mut repaints = |s: &mut Session, renderer: &mut GlesRenderer, damage| {
        let before = element(renderer, s).current_commit();
        s.app.fill_damaged(&surface, (bw, bh), &pixels, damage);
        s.roundtrip();
        let after = element(renderer, s);
        let pixel = Point::from((x0, y0)) - after.geometry(1.0.into()).loc;
        after
            .damage_since(1.0.into(), Some(before))
            .iter()
            .any(|rect| rect.contains(pixel))
    };
    assert!(repaints(&mut s, &mut renderer, (0, 0, left, top)));
    assert!(!repaints(&mut s, &mut renderer, (0, bh / 2, 4, 4)));
}

/// A session with one unlisted app's toplevel, not yet drawn.
#[cfg(feature = "drm")]
fn unlisted_toplevel() -> (
    Session,
    WlSurface,
    wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface,
    u64,
) {
    let mut s = Session::new();
    s.comp.state.add_output("tuna-0", None, 1280, 800);
    let base = s.app.globals.xdg_base.clone().unwrap();
    let surface = s.app.surface();
    let xdg = base.get_xdg_surface(&surface, &s.app.qh, ());
    let toplevel = xdg.get_toplevel(&s.app.qh, ());
    toplevel.set_app_id("firefox".into());
    surface.commit();
    s.pump(|s| s.app.globals.configures >= 1);
    let server = s.app.server_surface(&s.comp, &surface);
    let id = s
        .manager
        .window_ids()
        .find(|id| s.manager.surface_of(*id).as_ref() == Some(&server))
        .unwrap();
    (s, surface, xdg, id)
}

/// #3511: a listed app's window keeps its round corners while it opens,
/// minimizes, restores and changes size (its old frame included), instead
/// of snapping from square to round when the effect ends.
#[cfg(feature = "drm")]
#[test]
fn a_listed_apps_corners_stay_round_through_its_window_effects() {
    use smithay::backend::allocator::Fourcc;
    use smithay::backend::renderer::ImportMem;
    let Some(renderer) = headless_renderer() else {
        skipped_without_gl();
        return;
    };
    let mut s = Session::new();
    s.comp.state.add_output("tuna-0", None, 1280, 800);
    let mut t = Stash {
        renderer,
        s,
        front: 0,
        stashed: 0,
        clients: Vec::new(),
    };
    let size = (1280, 800);
    let id = t.open_sized(400, 300);
    t.clients[0].3.set_app_id("zen".into());
    t.s.roundtrip();
    let frame = t.s.manager.geometry(id).unwrap();
    assert_eq!(t.s.manager.round_corner_radius(id), 15);
    let drawn = |t: &mut Stash| {
        let red = red_channel(&mut t.renderer, &t.s, size, 1.0, None, 1.0);
        drawn_rounded(&red, size.0)
    };

    // Opening: the window grows from its centre.
    t.step(0);
    t.step(75);
    assert!(t.s.manager.window_lifecycle().opening_frame(id).is_some());
    assert_eq!(drawn(&mut t), Some(true), "opening");
    t.step(1000);
    assert!(!t.s.manager.window_lifecycle().running());
    assert_eq!(drawn(&mut t), Some(true), "at rest");

    // Minimizing, then restoring.
    assert!(t.s.manager.minimize(&mut t.s.comp.state, id));
    t.step(1000);
    t.step(1010);
    assert_eq!(drawn(&mut t), Some(true), "minimizing");
    t.step(3000);
    assert!(t.s.manager.focus(&mut t.s.comp.state, Some(id)));
    t.step(3000);
    t.step(3100);
    assert!(t.s.manager.window_lifecycle().arriving(id));
    assert_eq!(drawn(&mut t), Some(true), "restoring");
    t.step(5000);
    assert_eq!(drawn(&mut t), Some(true), "restored");

    // A size change: the old frame (square, as the client drew it) waits
    // over nothing, then fades over the live window as it eases.
    let snapshot = |t: &mut Stash| {
        let texels = [200u8, 160, 120, 255].repeat((frame.size.w * frame.size.h) as usize);
        let texture = t
            .renderer
            .import_memory(
                &texels,
                Fourcc::Abgr8888,
                (frame.size.w, frame.size.h).into(),
                false,
            )
            .unwrap();
        crate::size_change::Snapshot {
            texture,
            id: Id::new(),
        }
    };
    let old = snapshot(&mut t);
    t.s.manager.size_changes_mut().begin(
        id,
        frame,
        frame,
        (frame.size.w - 40, frame.size.h).into(),
        old,
        Duration::from_millis(5000),
    );
    assert_eq!(drawn(&mut t), Some(true), "its old frame");
    let old = snapshot(&mut t);
    t.s.manager.size_changes_mut().begin(
        id,
        frame,
        frame,
        frame.size,
        old,
        Duration::from_millis(5000),
    );
    t.s.manager.size_changes_mut().step(
        Duration::from_millis(5100),
        crate::size_change::Policy {
            motion: crate::size_change::Motion::Full,
            duration: Duration::from_millis(250),
        },
        |_| {
            Some(crate::size_change::Live {
                target: frame,
                committed: frame.size,
            })
        },
    );
    let (eased, _) = t.s.manager.size_changes().frame(id).unwrap();
    assert!(eased.live_visible && eased.snapshot_alpha > 0.0);
    assert_eq!(drawn(&mut t), Some(true), "easing to its new size");
    // Square when it is not listed.
    t.s.manager.set_round_corner_app_ids(Vec::<String>::new());
    assert_eq!(drawn(&mut t), Some(false), "unlisted");
}

/// #3511: a strip column that the strip's output cuts (scrolled partly past
/// its right edge) is rounded as the whole window is: its real corners
/// (the left ones) are round, and the edge the output cut is not, instead
/// of the clip being stretched over the visible part.
#[cfg(feature = "drm")]
#[test]
fn a_listed_apps_strip_window_cut_by_its_output_keeps_its_real_corners() {
    let Some(mut t) = overflowing_strip() else {
        skipped_without_gl();
        return;
    };
    let third = t.clients[2].0;
    t.clients[2].3.set_app_id("zen".into());
    // The client says all of it is opaque.
    let region =
        t.s.app
            .globals
            .compositor
            .as_ref()
            .unwrap()
            .create_region(&t.s.app.qh, ());
    region.add(0, 0, 600, 400);
    t.clients[2].1.set_opaque_region(Some(&region));
    // A new buffer takes the region up.
    t.s.app
        .fill(&t.clients[2].1, 600, 400, [200, 160, 120, 255]);
    t.s.roundtrip();
    assert_eq!(t.s.manager.round_corner_radius(third), 15);
    let frame = t.s.manager.geometry(third).unwrap();
    let (left, top) = (frame.loc.x, frame.loc.y);
    let bottom = top + frame.size.h - 1;
    let shown = 1280 - left;
    // A sliver wider than the corner arc, but narrow enough to be stretched.
    assert!((30..frame.size.w / 2).contains(&shown), "{frame:?}");
    let (w, h) = (1280, 800);
    let red = red_channel(&mut t.renderer, &t.s, (w, h), 1.0, None, 1.0);
    let check = |red: &[u8], what: &str| {
        let lit = |x: i32, y: i32| red[(y * w + x) as usize] > 8;
        // The real corner at the left is clipped away, and its arc ends
        // within the 15 px radius: past it the top edge is drawn.
        assert!(!lit(left, top), "{what}: top left corner is square");
        assert!(!lit(left, bottom), "{what}: bottom left corner is square");
        assert!(lit(left + 20, top), "{what}: top edge past the arc");
        assert!(lit(left + 20, bottom), "{what}: bottom edge past the arc");
        // The cut edge is the output's, not the window's: nothing is shaved.
        for y in [top, top + 3, top + frame.size.h / 2, bottom - 3, bottom] {
            assert!(lit(w - 1, y), "{what}: output edge at row {y} is cut away");
            assert!(lit(w - 8, y), "{what}: next to the output edge, row {y}");
        }
    };
    check(&red, "at rest");

    // What stays opaque is the whole window's cross, cut as the window is:
    // the output's edge is no corner, so its top row stays opaque.
    let scene = scene_elements(
        &mut t.renderer,
        &t.s.manager,
        &mut Default::default(),
        &Default::default(),
        &t.s.comp.state,
        View {
            offset: (0, 0),
            scale: 1.0,
        },
        true,
        None,
        None,
        None,
        Ghosts::Omitted,
        &HashSet::new(),
    );
    let rounded: Vec<_> = scene
        .elements
        .iter()
        .filter(|e| e.corner().is_some())
        .collect();
    assert_eq!(rounded.len(), 1);
    let geometry = rounded[0].geometry(1.0.into());
    assert_eq!(geometry.size.w, shown, "{geometry:?}");
    let opaque = rounded[0].opaque_regions(1.0.into());
    assert!(!opaque.is_empty(), "a filled window has opaque pixels");
    let covers = |x: i32, y: i32| opaque.iter().any(|r| r.contains((x, y)));
    assert!(!covers(0, 0), "the real corner is not opaque");
    assert!(covers(20, 0), "past the arc");
    assert!(covers(shown - 1, 0), "the cut edge is not a corner");
    assert!(covers(shown - 1, frame.size.h - 1), "nor is its bottom");

    // Its old frame while it changes size, cut by the output the same way.
    use smithay::backend::allocator::Fourcc;
    use smithay::backend::renderer::ImportMem;
    let texels = [200u8, 160, 120, 255].repeat((frame.size.w * frame.size.h) as usize);
    let texture = t
        .renderer
        .import_memory(
            &texels,
            Fourcc::Abgr8888,
            (frame.size.w, frame.size.h).into(),
            false,
        )
        .unwrap();
    t.s.manager.size_changes_mut().begin(
        third,
        frame,
        frame,
        (frame.size.w - 40, frame.size.h).into(),
        crate::size_change::Snapshot {
            texture,
            id: Id::new(),
        },
        Duration::from_millis(5000),
    );
    let red = red_channel(&mut t.renderer, &t.s, (w, h), 1.0, None, 1.0);
    check(&red, "old frame");
}

/// #3511: a listed app's window is rounded when it floats or sits on the
/// strip, and square when tiled, fullscreen or windowed-fullscreen; an
/// unlisted app's never is.
#[test]
fn a_listed_apps_radius_follows_its_layout() {
    use crate::windows::TileSide;
    let mut s = Session::new();
    s.comp.state.add_output("tuna-0", None, 1280, 800);
    let base = s.app.globals.xdg_base.clone().unwrap();
    let surface = s.app.surface();
    let xdg = base.get_xdg_surface(&surface, &s.app.qh, ());
    let toplevel = xdg.get_toplevel(&s.app.qh, ());
    toplevel.set_app_id("app.zen_browser.zen".into());
    surface.commit();
    s.pump(|s| s.app.globals.configures >= 1);
    let server = s.app.server_surface(&s.comp, &surface);
    let id = s
        .manager
        .window_ids()
        .find(|id| s.manager.surface_of(*id).as_ref() == Some(&server))
        .unwrap();
    s.app.fill(&surface, 400, 300, [200, 160, 120, 255]);
    s.roundtrip();
    s.manager.reconcile(&mut s.comp.state);
    let radius = |s: &Session| s.manager.round_corner_radius(id);
    assert_eq!(radius(&s), 15, "floating");
    assert!(s.manager.set_tiled(&mut s.comp.state, id, TileSide::Left));
    assert_eq!(radius(&s), 0, "tiled");
    assert!(s
        .manager
        .set_tiled(&mut s.comp.state, id, TileSide::BottomRight));
    assert_eq!(radius(&s), 0, "quarter tiled");
    assert!(s.manager.set_fullscreen(&mut s.comp.state, id, true));
    assert_eq!(radius(&s), 0, "fullscreen");
    assert!(s.manager.set_fullscreen(&mut s.comp.state, id, false));
    s.manager.set_scroll(&mut s.comp.state, true);
    s.manager.reconcile(&mut s.comp.state);
    assert_eq!(radius(&s), 15, "strip");
    assert!(s
        .manager
        .set_windowed_fullscreen(&mut s.comp.state, id, true));
    assert_eq!(radius(&s), 0, "windowed fullscreen");
    assert!(s
        .manager
        .set_windowed_fullscreen(&mut s.comp.state, id, false));
    assert_eq!(radius(&s), 15, "strip again");
    s.manager.set_round_corner_app_ids(["org.example.Other"]);
    assert_eq!(radius(&s), 0, "unlisted");
}

/// Session restore in scroll mode: windows come back to their columns, in
/// whatever order their apps open them.
mod session_strip {
    use super::*;
    use crate::windows::SessionMode;

    fn scrolling(count: usize) -> (Session, Vec<u64>) {
        let mut s = Session::new();
        s.manager.set_scroll(&mut s.comp.state, true);
        assert_eq!(s.manager.session_mode(), SessionMode::Scroll);
        for _ in 0..count {
            let before = s.manager.window_ids().count();
            let surface = s.app.surface();
            let base = s.app.globals.xdg_base.clone().unwrap();
            let xdg = base.get_xdg_surface(&surface, &s.app.qh, ());
            xdg.get_toplevel(&s.app.qh, ())
                .set_app_id("org.example.Restored".into());
            surface.commit();
            s.pump(|s| s.manager.window_ids().count() > before);
            s.roundtrip();
            s.app.draw(&surface, 64, 48);
            s.roundtrip();
        }
        let mut ids: Vec<u64> = s.manager.window_ids().collect();
        ids.sort_unstable();
        (s, ids)
    }

    #[test]
    fn a_column_comes_back_with_its_windows_order_width_and_tabs() {
        let (mut before, ids) = scrolling(3);
        // The third joins the second: [first] [second, third].
        before.manager.test_build_column(&mut before.comp.state);
        let strip = before.manager.test_strip();
        assert_eq!(strip, [vec![ids[0]], vec![ids[1], ids[2]]], "{strip:?}");
        let saved: Vec<_> = ids
            .iter()
            .map(|id| {
                before
                    .manager
                    .test_session_snapshot(&before.comp.state, *id)
                    .expect("a snapshot")
            })
            .collect();

        // Restore them last first, into windows that opened in any order.
        let (mut after, new) = scrolling(3);
        for index in [2, 0, 1] {
            after
                .manager
                .test_session_restore(&mut after.comp.state, new[index], &saved[index]);
        }
        let strip = after.manager.test_strip();
        assert_eq!(strip, [vec![new[0]], vec![new[1], new[2]]], "{strip:?}");
        for (index, id) in new.iter().enumerate() {
            let now = after
                .manager
                .test_session_snapshot(&after.comp.state, *id)
                .expect("a snapshot");
            assert_eq!(now.strip, saved[index].strip, "window {index}");
        }
    }

    /// #4178: a window its session puts back keeps the width it was saved
    /// with, not the one remembered for its app, when its first commit
    /// settles its column.
    #[test]
    fn a_restored_column_keeps_its_width_over_the_one_remembered_for_its_app() {
        use crate::xdg_session::{StripHeight, StripPlace, StripState};
        let store =
            std::env::temp_dir().join(format!("tuna-widths-restore-{}", std::process::id()));
        std::fs::create_dir_all(&store).unwrap();
        let file = store.join("widths.json");
        std::fs::write(
            &file,
            r#"{"version":1,"widths":[{"app-id":"org.example.Restored","width":0.7}]}"#,
        )
        .unwrap();
        for (proportion, full) in [(400_000, false), (500_000, false), (500_000, true)] {
            let (before, ids) = scrolling(1);
            let mut saved = before
                .manager
                .test_session_snapshot(&before.comp.state, ids[0])
                .expect("a snapshot");
            let place = StripPlace {
                column: 0,
                tile: 0,
                tiles: 1,
                tabbed: false,
                fullscreen: false,
                proportion,
                preset: None,
                fixed: None,
                full,
                height: StripHeight::Auto(1000),
            };
            saved.strip = Some(StripState::Column(place));

            let mut after = Session::new();
            after.manager.start_width_memory_at(file.clone());
            after.manager.set_scroll(&mut after.comp.state, true);
            // Restored after the toplevel exists and before its first
            // commit, as a session asks for a window already mapped.
            let surface = after.app.surface();
            let base = after.app.globals.xdg_base.clone().unwrap();
            let xdg = base.get_xdg_surface(&surface, &after.app.qh, ());
            xdg.get_toplevel(&after.app.qh, ())
                .set_app_id("org.example.Restored".into());
            after.roundtrip();
            after.pump(|s| s.manager.window_ids().count() == 1);
            let id = after.manager.window_ids().next().expect("a window");
            after
                .manager
                .test_session_restore(&mut after.comp.state, id, &saved);
            surface.commit();
            after.roundtrip();
            after.app.draw(&surface, 64, 48);
            after.roundtrip();
            let now = after
                .manager
                .test_session_snapshot(&after.comp.state, id)
                .expect("a snapshot");
            assert_eq!(
                now.strip,
                Some(StripState::Column(place)),
                "proportion {proportion}, full {full}"
            );
        }
        std::fs::remove_dir_all(store).ok();
    }
}

/// Scroll mode keeps the windows in column order, so a column's menu that
/// reaches over the next one is drawn above it, submenus too (#3963).
#[cfg(feature = "drm")]
#[test]
fn a_strip_columns_popups_draw_above_the_neighbouring_columns() {
    let Some(mut renderer) = headless_renderer() else {
        // G-SCROLL-POPUP-ABOVE must not pass on a skip.
        assert_ne!(
            std::env::var("TUNA_REQUIRE_STRIP_POPUP").as_deref(),
            Ok("1"),
            "no surfaceless EGL"
        );
        eprintln!("no surfaceless EGL: skipped");
        return;
    };
    let mut s = Session::new();
    s.comp.state.add_output("tuna-0", None, 1280, 800);
    s.manager.set_scroll(&mut s.comp.state, true);
    let base = s.app.globals.xdg_base.clone().unwrap();
    let mut columns = Vec::new();
    for _ in 0..2 {
        let surface = s.app.surface();
        let xdg = base.get_xdg_surface(&surface, &s.app.qh, ());
        let toplevel = xdg.get_toplevel(&s.app.qh, ());
        surface.commit();
        let before = s.app.globals.configures;
        s.pump(|s| s.app.globals.configures > before);
        s.app.draw(&surface, 600, 400);
        s.roundtrip();
        columns.push((surface, xdg, toplevel));
    }
    // A menu at the column's right edge, and its submenu further right.
    let mut popup = |parent: &XdgSurface, at: i32| {
        let positioner = base.create_positioner(&s.app.qh, ());
        positioner.set_size(200, 100);
        positioner.set_anchor_rect(at, 10, 1, 1);
        positioner.set_anchor(Anchor::TopLeft);
        positioner.set_gravity(Gravity::BottomRight);
        let surface = s.app.surface();
        let xdg = base.get_xdg_surface(&surface, &s.app.qh, ());
        let role = xdg.get_popup(Some(parent), &positioner, &s.app.qh, ());
        s.app.globals.popup_configured = false;
        surface.commit();
        s.pump(|s| s.app.globals.popup_configured);
        s.app.draw(&surface, 200, 100);
        s.roundtrip();
        (surface, xdg, role)
    };
    let menu = popup(&columns[0].1, 590);
    let submenu = popup(&menu.1, 190);

    let scene = scene_elements(
        &mut renderer,
        &s.manager,
        &mut Default::default(),
        &Default::default(),
        &s.comp.state,
        View {
            offset: (0, 0),
            scale: 1.0,
        },
        true,
        None,
        None,
        None,
        Ghosts::Omitted,
        &HashSet::new(),
    );
    // Topmost first.
    let drawn = |surface: &WlSurface| {
        let id = s.app.id(&s.comp, surface);
        let at = scene.elements.iter().position(|e| *e.id() == id).unwrap();
        (at, scene.elements[at].geometry(1.0.into()))
    };
    let (right_at, right) = drawn(&columns[1].0);
    for surface in [&menu.0, &submenu.0] {
        let (at, rect) = drawn(surface);
        assert!(rect.overlaps(right), "{rect:?} misses {right:?}");
        assert!(
            at < right_at,
            "popup at {at}, under the column at {right_at}"
        );
    }
}

/// #4157: with `round-all-corners` the ring's corners follow the window's.
#[test]
fn focus_ring_rounds_with_the_window_corners() {
    use crate::windows::FocusIndicator;
    let mut s = Session::new();
    s.comp.state.set_output_size(1280, 800);
    s.manager.set_motion_allowed(false);
    let _window = s.window();
    let id = s.manager.window_ids().next().unwrap();
    s.manager.set_scroll(&mut s.comp.state, true);
    s.manager.set_focus_indicator(FocusIndicator::Ring);
    s.manager.step_strip_view(0.0);
    let view = View {
        offset: (0, 0),
        scale: 1.0,
    };
    let window = s.manager.render_geometry(id).unwrap();
    // 2px inside the ring's outer top-left corner: the ring is 4px wide.
    let corner = (window.loc.x - 2, window.loc.y - 2);
    let covered = |s: &Session| {
        focus_ring_elements(&s.manager, &s.comp.state, view, [0.0; 3], &HashSet::new())
            .iter()
            .any(|solid| solid.geometry(1.0.into()).contains(corner))
    };
    assert!(covered(&s), "square by default");
    s.manager.set_round_all_corners(true);
    assert_eq!(s.manager.round_corner_radius(id), 15);
    assert!(!covered(&s), "rounded with the window");
}
