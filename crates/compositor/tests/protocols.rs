//! Advertised protocols (#89) and the xdg-activation focus policy.
//!
//! The globals list is golden: adding or dropping a protocol is a
//! deliberate change that updates `EXPECTED` and `docs/protocols.md`
//! together. xdg-decoration stays absent on purpose (Mutter parity).
//! `EXPECTED` is what an ordinary client sees; `SHELL_ONLY` holds the
//! globals the supervised shell's connection sees on top of it (#1048),
//! `IME_BRIDGE_ONLY` the ones the compositor's own IBus bridge sees on
//! top of it, and `SANDBOX_HIDDEN` the ones a client inside a
//! wp_security_context_v1 does not see (#1046).

use std::collections::BTreeMap;
use std::os::fd::AsFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::{Duration, Instant};

use smithay::backend::allocator::{Fourcc, Modifier};
use tuna_compositor::windows::WindowManager;
use tuna_compositor::TestCompositor;
use wayland_client::{
    protocol::{
        wl_compositor::WlCompositor,
        wl_keyboard::{self, WlKeyboard},
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
        wl_surface::WlSurface,
    },
    Connection, Dispatch, EventQueue, QueueHandle,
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

use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_feedback_v1::{self, ZwpLinuxDmabufFeedbackV1},
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};
use wayland_protocols::xdg::toplevel_icon::v1::client::{
    xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1, xdg_toplevel_icon_v1::XdgToplevelIconV1,
};
wayland_client::delegate_noop!(Client: ignore XdgToplevelIconManagerV1);
wayland_client::delegate_noop!(Client: ignore XdgToplevelIconV1);
wayland_client::delegate_noop!(Client: ignore wayland_client::protocol::wl_shm::WlShm);
wayland_client::delegate_noop!(Client: ignore wayland_client::protocol::wl_shm_pool::WlShmPool);
wayland_client::delegate_noop!(Client: ignore wayland_client::protocol::wl_buffer::WlBuffer);
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::ZwlrLayerShellV1;
wayland_client::delegate_noop!(Client: ignore ZwlrLayerShellV1);
use wayland_protocols::ext::{
    foreign_toplevel_list::v1::client::{
        ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
        ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
    },
    idle_notify::v1::client::{
        ext_idle_notification_v1::{self, ExtIdleNotificationV1},
        ext_idle_notifier_v1::ExtIdleNotifierV1,
    },
};
use wayland_protocols::wp::{
    content_type::v1::client::{
        wp_content_type_manager_v1::WpContentTypeManagerV1,
        wp_content_type_v1::{self, WpContentTypeV1},
    },
    idle_inhibit::zv1::client::{
        zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1,
        zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
    },
    security_context::v1::client::{
        wp_security_context_manager_v1::WpSecurityContextManagerV1,
        wp_security_context_v1::WpSecurityContextV1,
    },
    tearing_control::v1::client::{
        wp_tearing_control_manager_v1::{self, WpTearingControlManagerV1},
        wp_tearing_control_v1::{PresentationHint, WpTearingControlV1},
    },
};
wayland_client::delegate_noop!(Client: ignore ExtIdleNotifierV1);
wayland_client::delegate_noop!(Client: ignore WpContentTypeManagerV1);
wayland_client::delegate_noop!(Client: ignore WpContentTypeV1);
wayland_client::delegate_noop!(Client: ignore ZwpIdleInhibitManagerV1);
wayland_client::delegate_noop!(Client: ignore ZwpIdleInhibitorV1);
wayland_client::delegate_noop!(Client: ignore WpSecurityContextManagerV1);
wayland_client::delegate_noop!(Client: ignore WpSecurityContextV1);
wayland_client::delegate_noop!(Client: ignore WpTearingControlManagerV1);
wayland_client::delegate_noop!(Client: ignore WpTearingControlV1);

const ROUNDS: usize = 200;

/// Every global an ordinary client sees on a headless compositor, by
/// version. linux-dmabuf joins once a renderer reports formats (see
/// below), and wl_output once an output is connected.
const EXPECTED: &[(&str, u32)] = &[
    ("ext_background_effect_manager_v1", 1),
    ("ext_idle_notifier_v1", 2),
    ("ext_session_lock_manager_v1", 1),
    ("wl_compositor", 6),
    ("wl_data_device_manager", 3),
    ("wl_fixes", 1),
    ("wl_seat", 10),
    ("wl_shm", 2),
    ("wl_subcompositor", 1),
    ("wp_alpha_modifier_v1", 1),
    ("wp_color_manager_v1", 2),
    ("wp_color_representation_manager_v1", 1),
    ("wp_commit_timing_manager_v1", 1),
    ("wp_content_type_manager_v1", 1),
    ("wp_cursor_shape_manager_v1", 2),
    ("wp_fifo_manager_v1", 1),
    ("wp_fractional_scale_manager_v1", 1),
    ("wp_pointer_warp_v1", 1),
    ("wp_presentation", 2),
    ("wp_security_context_manager_v1", 1),
    ("wp_single_pixel_buffer_manager_v1", 1),
    ("wp_viewporter", 1),
    ("xdg_activation_v1", 1),
    ("xdg_session_manager_v1", 1),
    ("xdg_system_bell_v1", 1),
    ("xdg_toplevel_drag_manager_v1", 1),
    ("xdg_toplevel_icon_manager_v1", 1),
    ("xdg_toplevel_tag_manager_v1", 1),
    ("xdg_wm_base", 7),
    ("xdg_wm_dialog_v1", 1),
    ("zwp_idle_inhibit_manager_v1", 1),
    ("zwp_keyboard_shortcuts_inhibit_manager_v1", 1),
    ("zwp_pointer_constraints_v1", 1),
    ("zwp_pointer_gestures_v1", 3),
    ("zwp_primary_selection_device_manager_v1", 1),
    ("zwp_relative_pointer_manager_v1", 1),
    ("zwp_tablet_manager_v2", 2),
    ("zwp_text_input_manager_v3", 2),
    ("zxdg_exporter_v1", 1),
    ("zxdg_exporter_v2", 1),
    ("zxdg_importer_v1", 1),
    ("zxdg_importer_v2", 1),
    ("zxdg_output_manager_v1", 3),
];

/// Globals filtered to the supervised shell's connection (#1048): its
/// registry is `EXPECTED` plus these, an ordinary client's lacks them.
/// The foreign toplevel list publishes every window's title and app id,
/// which only the shell may read (docs/security-model.md, #1046).
const SHELL_ONLY: &[(&str, u32)] = &[
    ("ext_foreign_toplevel_list_v1", 1),
    ("zwlr_layer_shell_v1", 4),
];

/// Globals filtered to the compositor's own IBus bridge connection: its
/// registry is `EXPECTED` plus these, every other client's lacks them.
/// They type for other clients and observe their text, so the filter is
/// `ClientState::privileged` on the bridge flag (docs/security-model.md).
/// `tuna_osk_input_v1` is the on-screen keyboard's private virtual-text
/// route (#349, `crates/compositor/src/osk_ime.rs`).
const IME_BRIDGE_ONLY: &[(&str, u32)] = &[
    ("tuna_osk_input_v1", 1),
    ("zwp_input_method_manager_v2", 1),
    ("zwp_virtual_keyboard_manager_v1", 1),
];

/// Globals of `EXPECTED` a client inside a wp_security_context_v1 does
/// not see (#1046): it cannot lock the session or nest a context.
const SANDBOX_HIDDEN: &[&str] = &[
    "ext_session_lock_manager_v1",
    "wp_security_context_manager_v1",
];

/// One ext_foreign_toplevel_handle_v1 as its listener sees it.
#[derive(Debug, Default, Clone, PartialEq)]
struct Listed {
    title: String,
    app_id: String,
    closed: bool,
}

#[derive(Default)]
struct Client {
    globals: BTreeMap<String, (u32, u32)>,
    compositor: Option<WlCompositor>,
    seat: Option<WlSeat>,
    wm: Option<XdgWmBase>,
    activation: Option<XdgActivationV1>,
    icons: Option<XdgToplevelIconManagerV1>,
    shm: Option<wayland_client::protocol::wl_shm::WlShm>,
    keyboard_serial: Option<u32>,
    /// Interfaces each tagged registry announced.
    tagged: BTreeMap<u32, Vec<String>>,
    token: Option<String>,
    /// ext-idle-notify events by notification tag: `true` for idled.
    idle_events: Vec<(u32, bool)>,
    /// ext-foreign-toplevel-list handles in announcement order.
    listed: Vec<(ExtForeignToplevelHandleV1, Listed)>,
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
                    state.compositor = Some(registry.bind(name, version.min(6), qh, ()))
                }
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "wl_seat" => state.seat = Some(registry.bind(name, version.min(7), qh, ())),
                "xdg_toplevel_icon_manager_v1" => {
                    state.icons = Some(registry.bind(name, 1, qh, ()))
                }
                "xdg_wm_base" => state.wm = Some(registry.bind(name, 1, qh, ())),
                "xdg_activation_v1" => state.activation = Some(registry.bind(name, 1, qh, ())),
                _ => {}
            }
            state.globals.insert(interface, (name, version));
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
        if let wl_keyboard::Event::Enter { serial, .. } = event {
            state.keyboard_serial = Some(serial);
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

wayland_client::delegate_noop!(Client: ignore WlCompositor);
wayland_client::delegate_noop!(Client: ignore WlSurface);
wayland_client::delegate_noop!(Client: ignore XdgToplevel);
wayland_client::delegate_noop!(Client: ignore XdgActivationV1);
wayland_client::delegate_noop!(Client: ignore wayland_client::protocol::wl_fixes::WlFixes);

/// A second registry, tagged: the interfaces each one announced.
impl Dispatch<WlRegistry, u32> for Client {
    fn event(
        state: &mut Self,
        _: &WlRegistry,
        event: wl_registry::Event,
        tag: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { interface, .. } = event {
            state.tagged.entry(*tag).or_default().push(interface);
        }
    }
}

impl Dispatch<ExtIdleNotificationV1, u32> for Client {
    fn event(
        state: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        tag: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => state.idle_events.push((*tag, true)),
            ext_idle_notification_v1::Event::Resumed => state.idle_events.push((*tag, false)),
            _ => {}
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
        let Some((_, listed)) = state.listed.iter_mut().find(|(h, _)| h == handle) else {
            return;
        };
        match event {
            ext_foreign_toplevel_handle_v1::Event::Title { title } => listed.title = title,
            ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => listed.app_id = app_id,
            ext_foreign_toplevel_handle_v1::Event::Closed => listed.closed = true,
            _ => {}
        }
    }
}

struct Peer {
    _conn: Connection,
    registry: WlRegistry,
    queue: EventQueue<Client>,
    client: Client,
}

fn connect(comp: &mut TestCompositor) -> Peer {
    connect_with(comp, TestCompositor::add_client)
}

fn connect_with(
    comp: &mut TestCompositor,
    admit: fn(&mut TestCompositor, UnixStream) -> wayland_server::Client,
) -> Peer {
    let (server, stream) = UnixStream::pair().unwrap();
    admit(comp, server);
    peer(stream)
}

/// A client on `stream`, its registry requested.
fn peer(stream: UnixStream) -> Peer {
    let conn = Connection::from_socket(stream).unwrap();
    let queue = conn.new_event_queue();
    let registry = conn.display().get_registry(&queue.handle(), ());
    Peer {
        _conn: conn,
        registry,
        queue,
        client: Client::default(),
    }
}

/// Pump until `peer`'s connection dies of a protocol error; whether it
/// did within the round budget.
fn refused(comp: &mut TestCompositor, peer: &mut Peer) -> bool {
    for _ in 0..ROUNDS {
        let _ = peer.queue.flush();
        comp.pump();
        if let Some(guard) = peer.queue.prepare_read() {
            let _ = guard.read();
        }
        let _ = peer.queue.dispatch_pending(&mut peer.client);
        if peer._conn.backend().last_error().is_some() {
            return true;
        }
    }
    false
}

fn pump(comp: &mut TestCompositor, manager: &mut WindowManager, peers: &mut [&mut Peer]) {
    for _ in 0..ROUNDS / 20 {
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

/// Map one toplevel; returns its surface.
fn window(peer: &mut Peer, title: &str) -> WlSurface {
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
    // The protocol objects live with the connection.
    std::mem::forget((xdg, toplevel));
    surface
}

fn focused_title(manager: &WindowManager) -> Option<String> {
    let id = manager.model().focused()?;
    manager
        .model()
        .windows()
        .find(|w| w.id == id)
        .map(|w| w.title.clone())
}

#[test]
fn advertised_globals_match_the_golden_list() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let mut peer = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let seen: Vec<(String, u32)> = peer
        .client
        .globals
        .iter()
        .map(|(k, (_, v))| (k.clone(), *v))
        .collect();
    let expected: Vec<(String, u32)> = EXPECTED
        .iter()
        .map(|(k, v)| ((*k).to_owned(), *v))
        .collect();
    assert_eq!(
        seen, expected,
        "update EXPECTED and docs/protocols.md together"
    );
    assert!(
        !peer
            .client
            .globals
            .contains_key("zxdg_decoration_manager_v1"),
        "GNOME is client-side decorations only"
    );
}

fn seen_globals(peer: &Peer) -> Vec<(String, u32)> {
    peer.client
        .globals
        .iter()
        .map(|(k, (_, v))| (k.clone(), *v))
        .collect()
}

#[test]
fn layer_shell_is_visible_and_bindable_only_by_the_supervised_shell() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let mut app = connect(&mut comp);
    let mut shell = connect_with(&mut comp, TestCompositor::add_shell_client);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut shell]);

    // The shell's registry is the ordinary one plus the filtered globals.
    let mut expected: Vec<(String, u32)> = EXPECTED
        .iter()
        .chain(SHELL_ONLY)
        .map(|(k, v)| ((*k).to_owned(), *v))
        .collect();
    expected.sort();
    assert_eq!(seen_globals(&shell), expected);
    for (interface, _) in SHELL_ONLY {
        assert!(
            !app.client.globals.contains_key(*interface),
            "{interface} must stay out of an ordinary client's registry"
        );
    }

    // Knowing the global's name (from the shell's registry) must not let
    // an ordinary client bind it blind: the bind is a protocol error.
    let (name, _) = shell.client.globals["zwlr_layer_shell_v1"];
    let _forced: ZwlrLayerShellV1 = app.registry.bind(name, 4, &app.queue.handle(), ());
    assert!(
        refused(&mut comp, &mut app),
        "a blind bind of the shell-only global must fail"
    );
    // The shell's own connection is untouched by the denial.
    let _bound: ZwlrLayerShellV1 = shell.registry.bind(name, 4, &shell.queue.handle(), ());
    pump(&mut comp, &mut manager, &mut [&mut shell]);
    assert!(shell._conn.backend().last_error().is_none());
}

#[test]
fn ime_bridge_globals_are_visible_only_to_the_supervised_bridge() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let mut app = connect(&mut comp);
    let mut shell = connect_with(&mut comp, TestCompositor::add_shell_client);
    let mut bridge = connect_with(&mut comp, TestCompositor::add_ime_bridge_client);
    pump(
        &mut comp,
        &mut manager,
        &mut [&mut app, &mut shell, &mut bridge],
    );

    // The bridge's registry is the ordinary one plus the filtered globals.
    let mut expected: Vec<(String, u32)> = EXPECTED
        .iter()
        .chain(IME_BRIDGE_ONLY)
        .map(|(k, v)| ((*k).to_owned(), *v))
        .collect();
    expected.sort();
    assert_eq!(
        seen_globals(&bridge),
        expected,
        "update IME_BRIDGE_ONLY and docs/protocols.md together"
    );
    for (interface, _) in IME_BRIDGE_ONLY {
        assert!(
            !app.client.globals.contains_key(*interface),
            "{interface} must stay out of an ordinary client's registry"
        );
        assert!(
            !shell.client.globals.contains_key(*interface),
            "{interface} must stay out of the supervised shell's registry"
        );
    }
}

#[test]
fn dmabuf_is_advertised_only_with_renderer_formats() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    comp.state.enable_dmabuf(Vec::new(), Some(RENDER_NODE));
    let mut peer = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(!peer.client.globals.contains_key("zwp_linux_dmabuf_v1"));

    // No renderer device: version 3, as Mutter without
    // EGL_EXT_device_drm(_render_node).
    comp.state.enable_dmabuf(
        vec![smithay::backend::allocator::Format {
            code: Fourcc::Argb8888,
            modifier: Modifier::Linear,
        }],
        None,
    );
    let mut late = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut late]);
    assert_eq!(
        late.client.globals.get("zwp_linux_dmabuf_v1").map(|g| g.1),
        Some(3)
    );
}

/// A stand-in import device: the gate only needs one to exist (timeline
/// imports on it fail).
#[cfg(feature = "drm")]
fn stand_in_drm_device() -> smithay::backend::drm::DrmDeviceFd {
    let file = std::fs::File::open("/dev/null").unwrap();
    smithay::backend::drm::DrmDeviceFd::new(smithay::utils::DeviceFd::from(
        std::os::fd::OwnedFd::from(file),
    ))
}

/// Mutter creates wp_linux_drm_syncobj_manager_v1 only when every check of
/// `meta_wayland_drm_syncobj_manager_new` passes; one missing capability
/// keeps it away, all of them give version 1.
#[cfg(feature = "drm")]
#[test]
fn explicit_sync_is_advertised_only_with_timeline_syncobj() {
    use tuna_compositor::explicit_sync::SyncobjSupport;
    let capable = || SyncobjSupport {
        native_fence_sync: true,
        device_path: Some("/dev/dri/renderD128".into()),
        device: Some(stand_in_drm_device()),
        timeline: true,
        eventfd: true,
    };
    type Without = fn(&mut SyncobjSupport);
    let lacking: [(&str, Without); 5] = [
        ("native fence sync", |s| s.native_fence_sync = false),
        ("EGL device node", |s| s.device_path = None),
        ("opened device", |s| s.device = None),
        ("timeline syncobj", |s| s.timeline = false),
        ("syncobj eventfd", |s| s.eventfd = false),
    ];
    for (missing, without) in lacking {
        let mut comp = TestCompositor::new();
        let mut manager = comp.window_manager();
        let mut support = capable();
        without(&mut support);
        assert!(!comp.state.enable_explicit_sync(support), "{missing}");
        let mut peer = connect(&mut comp);
        pump(&mut comp, &mut manager, &mut [&mut peer]);
        assert!(
            !peer
                .client
                .globals
                .contains_key("wp_linux_drm_syncobj_manager_v1"),
            "advertised without {missing}"
        );
    }

    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    assert!(comp.state.enable_explicit_sync(capable()));
    let mut peer = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        peer.client
            .globals
            .get("wp_linux_drm_syncobj_manager_v1")
            .map(|g| g.1),
        Some(1)
    );
}

/// renderD128's device number (major 226, minor 128).
const RENDER_NODE: u64 = (226 << 8) | 128;

#[derive(Default)]
struct Feedback {
    main_device: Option<Vec<u8>>,
    table: Option<(std::os::fd::OwnedFd, u32)>,
    target_device: Option<Vec<u8>>,
    indices: Vec<u16>,
    tranche_flags: Option<u32>,
    tranches: usize,
    done: bool,
}

impl Feedback {
    /// The formats and modifiers `indices` name in the format table, whose
    /// entries are 16 bytes: format, padding, modifier.
    fn formats(&self, indices: &[u16]) -> Vec<(u32, u64)> {
        let (fd, size) = self.table.as_ref().expect("format table");
        let mut table = vec![0u8; *size as usize];
        let file = std::fs::File::from(fd.try_clone().unwrap());
        std::os::unix::fs::FileExt::read_exact_at(&file, &mut table, 0).unwrap();
        indices
            .iter()
            .map(|&i| {
                let entry = &table[usize::from(i) * 16..usize::from(i) * 16 + 16];
                (
                    u32::from_ne_bytes(entry[0..4].try_into().unwrap()),
                    u64::from_ne_bytes(entry[8..16].try_into().unwrap()),
                )
            })
            .collect()
    }
}

/// A tranche's flags, and the formats and modifiers it lists.
type Tranche = (u32, Vec<(u32, u64)>);

#[derive(Default)]
struct DmabufClient {
    globals: BTreeMap<String, (u32, u32)>,
    feedback: Feedback,
    /// The tranches of the feedback arriving now.
    arriving: Vec<Tranche>,
    /// The tranches of each complete feedback, in arrival order.
    received: Vec<Vec<Tranche>>,
    /// Buffer import replies and sync callbacks, in arrival order.
    replies: Vec<&'static str>,
}

impl Dispatch<WlRegistry, ()> for DmabufClient {
    fn event(
        state: &mut Self,
        _: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            state.globals.insert(interface, (name, version));
        }
    }
}

impl Dispatch<ZwpLinuxDmabufFeedbackV1, ()> for DmabufClient {
    fn event(
        state: &mut Self,
        _: &ZwpLinuxDmabufFeedbackV1,
        event: zwp_linux_dmabuf_feedback_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_linux_dmabuf_feedback_v1::Event;
        let feedback = &mut state.feedback;
        match event {
            Event::MainDevice { device } => feedback.main_device = Some(device),
            Event::FormatTable { fd, size } => feedback.table = Some((fd, size)),
            Event::TrancheTargetDevice { device } => feedback.target_device = Some(device),
            Event::TrancheFormats { indices } => {
                let indices: Vec<u16> = indices
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|i| u16::from_ne_bytes(*i))
                    .collect();
                let flags = feedback.tranche_flags.expect("flags before formats");
                state.arriving.push((flags, feedback.formats(&indices)));
                feedback.indices.extend(indices);
            }
            Event::TrancheFlags { flags } => {
                feedback.tranche_flags = Some(match flags {
                    wayland_client::WEnum::Value(flags) => flags.bits(),
                    wayland_client::WEnum::Unknown(bits) => bits,
                })
            }
            Event::TrancheDone => feedback.tranches += 1,
            Event::Done => {
                state.received.push(std::mem::take(&mut state.arriving));
                feedback.done = true;
            }
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(DmabufClient: ignore ZwpLinuxDmabufV1);
wayland_client::delegate_noop!(DmabufClient: WlCompositor);
wayland_client::delegate_noop!(DmabufClient: ignore WlSurface);
wayland_client::delegate_noop!(DmabufClient: ignore wayland_client::protocol::wl_buffer::WlBuffer);

impl Dispatch<ZwpLinuxBufferParamsV1, ()> for DmabufClient {
    fn event(
        state: &mut Self,
        _: &ZwpLinuxBufferParamsV1,
        event: zwp_linux_buffer_params_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_linux_buffer_params_v1::Event::Created { .. } => state.replies.push("created"),
            zwp_linux_buffer_params_v1::Event::Failed => state.replies.push("failed"),
            _ => {}
        }
    }

    wayland_client::event_created_child!(DmabufClient, ZwpLinuxBufferParamsV1, [
        zwp_linux_buffer_params_v1::EVT_CREATED_OPCODE =>
            (wayland_client::protocol::wl_buffer::WlBuffer, ()),
    ]);
}

impl Dispatch<wayland_client::protocol::wl_callback::WlCallback, ()> for DmabufClient {
    fn event(
        state: &mut Self,
        _: &wayland_client::protocol::wl_callback::WlCallback,
        _: wayland_client::protocol::wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.replies.push("sync");
    }
}

/// Import one 4x4 buffer into a compositor whose renderer accepts buffers
/// or not; the replies in order, and the protocol error's code if any.
fn import_dmabuf(importable: bool, immediate: bool) -> (Vec<&'static str>, Option<u32>) {
    import_regular_file(Box::new(move |_| importable), immediate)
}

/// Import a regular file as one 4x4 buffer, answered by `check`.
fn import_regular_file(
    check: tuna_compositor::protocols::DmabufImportCheck,
    immediate: bool,
) -> (Vec<&'static str>, Option<u32>) {
    import_file(check, memfd(), immediate)
}

/// A memory file holding one 4x4 buffer.
fn memfd() -> std::fs::File {
    let file = std::fs::File::from(
        rustix::fs::memfd_create("not-a-dmabuf", rustix::fs::MemfdFlags::CLOEXEC).unwrap(),
    );
    file.set_len(4 * 4 * 4).unwrap();
    file
}

/// Import `file` as one 4x4 buffer, answered by `check`.
fn import_file(
    check: tuna_compositor::protocols::DmabufImportCheck,
    file: std::fs::File,
    immediate: bool,
) -> (Vec<&'static str>, Option<u32>) {
    let mut comp = TestCompositor::new();
    comp.state.set_dmabuf_import_check(check);
    comp.state.enable_dmabuf(
        vec![smithay::backend::allocator::Format {
            code: Fourcc::Argb8888,
            modifier: Modifier::Linear,
        }],
        None,
    );
    let (server, stream) = UnixStream::pair().unwrap();
    comp.add_client(server);
    let conn = Connection::from_socket(stream).unwrap();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let registry = conn.display().get_registry(&qh, ());
    let mut client = DmabufClient::default();
    let mut pump = |client: &mut DmabufClient, comp: &mut TestCompositor| {
        for _ in 0..10 {
            // Fails once the client was disconnected by its error.
            let _ = queue.flush();
            comp.pump();
            if let Some(guard) = queue.prepare_read() {
                let _ = guard.read();
            }
            let _ = queue.dispatch_pending(client);
        }
    };
    pump(&mut client, &mut comp);
    let (name, version) = client.globals["zwp_linux_dmabuf_v1"];
    let dmabuf: ZwpLinuxDmabufV1 = registry.bind(name, version, &qh, ());
    let params = dmabuf.create_params(&qh, ());
    params.add(std::os::fd::AsFd::as_fd(&file), 0, 0, 16, 0, 0);
    let flags = zwp_linux_buffer_params_v1::Flags::empty();
    let format = Fourcc::Argb8888 as u32;
    if immediate {
        params.create_immed(4, 4, format, flags, &qh, ());
    } else {
        params.create(4, 4, format, flags);
    }
    conn.display().sync(&qh, ());
    pump(&mut client, &mut comp);
    (client.replies, conn.protocol_error().map(|e| e.code))
}

/// linux-dmabuf-v1: a failed import answers `failed`, or is the
/// invalid_wl_buffer error for `create_immed`. The answer comes before the
/// reply to a later request, so a client's roundtrip after `create` sees it.
#[test]
fn a_dmabuf_the_renderer_cannot_import_is_refused() {
    assert_eq!(import_dmabuf(true, false), (vec!["created", "sync"], None));
    assert_eq!(import_dmabuf(false, false), (vec!["failed", "sync"], None));
    assert_eq!(import_dmabuf(true, true), (vec!["sync"], None));
    let (replies, error) = import_dmabuf(false, true);
    assert!(replies.is_empty(), "{replies:?}");
    assert_eq!(
        error,
        Some(zwp_linux_buffer_params_v1::Error::InvalidWlBuffer as u32)
    );
}

#[cfg(feature = "drm")]
fn surfaceless_renderer() -> Option<smithay::backend::renderer::gles::GlesRenderer> {
    use smithay::backend::egl::{native::EGLSurfacelessDisplay, EGLContext, EGLDisplay};
    use smithay::backend::renderer::gles::GlesRenderer;
    // SAFETY: the surfaceless platform has no native display to outlive, and
    // the context is current on no other thread.
    unsafe { EGLDisplay::new(EGLSurfacelessDisplay) }
        .and_then(|display| EGLContext::new(&display))
        .ok()
        .and_then(|context| unsafe { GlesRenderer::new(context) }.ok())
}

/// V-SYNCOBJ's failed-dmabuf case (#1015) with the check the runtime
/// installs, on a real EGL display: a plane FD that is a regular file is
/// answered `failed` once, never `created`, with no frame drawn, and the
/// connection still answers the next request.
#[cfg(feature = "drm")]
#[test]
fn a_regular_file_fails_the_real_renderer_import_check() {
    let Some(mut renderer) = surfaceless_renderer() else {
        eprintln!("regular file import test skipped: no surfaceless EGL");
        return;
    };
    let mut check = || tuna_compositor::protocols::renderer_import_check(&mut renderer);
    assert_eq!(
        import_regular_file(check(), false),
        (vec!["failed", "sync"], None)
    );
    assert_eq!(
        import_regular_file(check(), true),
        (
            vec![],
            Some(zwp_linux_buffer_params_v1::Error::InvalidWlBuffer as u32)
        )
    );
}

/// Software GL imports a dma-buf it cannot map, such as a GPU's buffer
/// without CPU access, and then crashes drawing it (#3634). A memory file
/// opened write-only refuses every mapping too.
#[cfg(feature = "drm")]
#[test]
fn software_gl_refuses_a_buffer_it_cannot_map() {
    use std::os::fd::AsRawFd;
    let Some(mut renderer) = surfaceless_renderer() else {
        eprintln!("unmappable buffer test skipped: no surfaceless EGL");
        return;
    };
    let software = renderer
        .with_context(|gl| {
            // SAFETY: the context is current; GL_RENDERER is static.
            let name = unsafe { gl.GetString(smithay::backend::renderer::gles::ffi::RENDERER) };
            let name = unsafe { std::ffi::CStr::from_ptr(name.cast()) };
            tuna_shell_control::gl::is_software_renderer(&name.to_string_lossy())
        })
        .unwrap();
    if !software {
        eprintln!("unmappable buffer test skipped: not software GL");
        return;
    }
    let mut check = || tuna_compositor::protocols::renderer_buffer_check(&mut renderer);
    let unmappable = || {
        let file = memfd();
        let path = format!("/proc/self/fd/{}", file.as_raw_fd());
        std::fs::OpenOptions::new().write(true).open(path).unwrap()
    };
    assert_eq!(
        import_file(check(), memfd(), false),
        (vec!["created", "sync"], None)
    );
    assert_eq!(
        import_file(check(), unmappable(), false),
        (vec!["failed", "sync"], None)
    );
    assert_eq!(
        import_file(check(), unmappable(), true),
        (
            vec![],
            Some(zwp_linux_buffer_params_v1::Error::InvalidWlBuffer as u32)
        )
    );
}

#[test]
fn dmabuf_feedback_names_the_renderer_device_like_mutter() {
    // Mutter 51 (meta-wayland-dma-buf.c): with the EGL device's node the
    // global is version 5 and the default feedback names that device
    // with one tranche of the renderer's formats.
    let mut comp = TestCompositor::new();
    let formats = [
        (Fourcc::Argb8888, Modifier::Linear),
        (Fourcc::Xrgb8888, Modifier::Invalid),
    ];
    comp.state.enable_dmabuf(
        formats
            .iter()
            .map(|&(code, modifier)| smithay::backend::allocator::Format { code, modifier })
            .collect(),
        Some(RENDER_NODE),
    );
    let (server, stream) = UnixStream::pair().unwrap();
    comp.add_client(server);
    let conn = Connection::from_socket(stream).unwrap();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let registry = conn.display().get_registry(&qh, ());
    let mut client = DmabufClient::default();
    let mut pump = |client: &mut DmabufClient, comp: &mut TestCompositor| {
        for _ in 0..10 {
            queue.flush().unwrap();
            comp.pump();
            if let Some(guard) = queue.prepare_read() {
                let _ = guard.read();
            }
            queue.dispatch_pending(client).unwrap();
        }
    };
    pump(&mut client, &mut comp);
    let (name, version) = client.globals["zwp_linux_dmabuf_v1"];
    assert_eq!(version, 5);
    let dmabuf: ZwpLinuxDmabufV1 = registry.bind(name, 5, &qh, ());
    let _feedback = dmabuf.get_default_feedback(&qh, ());
    pump(&mut client, &mut comp);

    let feedback = &client.feedback;
    assert!(feedback.done);
    let device = RENDER_NODE.to_ne_bytes().to_vec();
    assert_eq!(feedback.main_device.as_ref(), Some(&device));
    assert_eq!(feedback.target_device.as_ref(), Some(&device));
    assert_eq!(feedback.tranches, 1);
    assert_eq!(feedback.tranche_flags, Some(0), "no scanout tranche");

    let mut offered = feedback.formats(&feedback.indices);
    offered.sort();
    let mut expected: Vec<(u32, u64)> = formats
        .iter()
        .map(|&(code, modifier)| (code as u32, u64::from(modifier)))
        .collect();
    expected.sort();
    assert_eq!(offered, expected);
}

/// A client of a compositor whose renderer reads `formats`, with one surface.
struct SurfacePeer {
    comp: TestCompositor,
    queue: EventQueue<DmabufClient>,
    client: DmabufClient,
    dmabuf: ZwpLinuxDmabufV1,
    surface: WlSurface,
    /// The compositor's side of `surface`.
    server: smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
}

impl SurfacePeer {
    fn new(
        formats: &[smithay::backend::allocator::Format],
        device: Option<u64>,
        version: u32,
    ) -> Self {
        let mut comp = TestCompositor::new();
        comp.state.enable_dmabuf(formats.to_vec(), device);
        let (server, stream) = UnixStream::pair().unwrap();
        let peer = comp.add_client(server);
        let conn = Connection::from_socket(stream).unwrap();
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let registry = conn.display().get_registry(&qh, ());
        let mut client = DmabufClient::default();
        pump_dmabuf(&mut comp, &mut queue, &mut client);
        let (name, offered) = client.globals["zwp_linux_dmabuf_v1"];
        assert_eq!(offered, version);
        let dmabuf = registry.bind(name, version, &qh, ());
        let compositor: WlCompositor = registry.bind(client.globals["wl_compositor"].0, 4, &qh, ());
        let surface = compositor.create_surface(&qh, ());
        pump_dmabuf(&mut comp, &mut queue, &mut client);
        let id = wayland_client::Proxy::id(&surface).protocol_id();
        let server = peer
            .object_from_protocol_id(&comp.display.handle(), id)
            .unwrap();
        Self {
            comp,
            queue,
            client,
            dmabuf,
            surface,
            server,
        }
    }

    fn ask(&mut self) -> ZwpLinuxDmabufFeedbackV1 {
        let feedback = self
            .dmabuf
            .get_surface_feedback(&self.surface, &self.queue.handle(), ());
        self.pump();
        feedback
    }

    fn pump(&mut self) {
        pump_dmabuf(&mut self.comp, &mut self.queue, &mut self.client);
    }

    /// Give the surface a scanout tranche of `formats`, or none.
    fn hint(&mut self, formats: Option<&[smithay::backend::allocator::Format]>) {
        let hinted: Vec<_> = formats
            .map(|formats| (self.server.clone(), formats))
            .into_iter()
            .collect();
        self.comp.state.set_scanout_feedback(&hinted);
        self.pump();
    }
}

fn pump_dmabuf(
    comp: &mut TestCompositor,
    queue: &mut EventQueue<DmabufClient>,
    client: &mut DmabufClient,
) {
    for _ in 0..10 {
        queue.flush().unwrap();
        comp.pump();
        if let Some(guard) = queue.prepare_read() {
            let _ = guard.read();
        }
        queue.dispatch_pending(client).unwrap();
    }
}

const SCANOUT: u32 = zwp_linux_dmabuf_feedback_v1::TrancheFlags::Scanout.bits();

/// What the renderer of the scanout feedback tests reads, and the part of it
/// their output's plane reads too.
fn scanout_formats() -> (
    [smithay::backend::allocator::Format; 2],
    [smithay::backend::allocator::Format; 1],
) {
    let linear = smithay::backend::allocator::Format {
        code: Fourcc::Xrgb8888,
        modifier: Modifier::Linear,
    };
    let tiled = smithay::backend::allocator::Format {
        modifier: Modifier::I915_y_tiled_ccs,
        ..linear
    };
    ([tiled, linear], [linear])
}

fn format_pairs(formats: &[smithay::backend::allocator::Format]) -> Vec<(u32, u64)> {
    formats
        .iter()
        .map(|f| (f.code as u32, u64::from(f.modifier)))
        .collect()
}

/// Mutter's `meta_wayland_dma_buf_surface_feedback`: a scanout candidate's
/// feedback has the plane's formats, flagged, ahead of the renderer's (#1045).
#[test]
fn a_scanout_candidates_feedback_gains_a_scanout_tranche_and_loses_it_again() {
    let (renderer, plane) = scanout_formats();
    let mut peer = SurfacePeer::new(&renderer, Some(RENDER_NODE), 5);
    assert!(peer.comp.state.offers_dmabuf_feedback());
    let _surface_feedback = peer.ask();
    let default = vec![(0, format_pairs(&renderer))];
    assert_eq!(peer.client.received, std::slice::from_ref(&default));

    let tranches = vec![
        (SCANOUT, format_pairs(&plane)),
        (0, format_pairs(&renderer)),
    ];
    peer.hint(Some(&plane));
    assert_eq!(peer.client.received, [default.clone(), tranches.clone()]);
    let device = RENDER_NODE.to_ne_bytes().to_vec();
    assert_eq!(peer.client.feedback.main_device.as_ref(), Some(&device));
    assert_eq!(peer.client.feedback.target_device.as_ref(), Some(&device));
    // Every frame repeats the hint; the client hears it once.
    peer.hint(Some(&plane));
    assert_eq!(peer.client.received.len(), 2);

    // The default feedback stays as it was.
    let _default_feedback = peer.dmabuf.get_default_feedback(&peer.queue.handle(), ());
    peer.pump();
    assert_eq!(
        peer.client.received,
        [default.clone(), tranches, default.clone()]
    );

    peer.hint(None);
    assert_eq!(peer.client.received.len(), 4);
    assert_eq!(peer.client.received[3], default);
    // An output whose plane shares nothing with the renderer gives none.
    peer.hint(Some(&[]));
    assert_eq!(peer.client.received.len(), 4);
}

#[test]
fn a_surface_asking_while_a_scanout_candidate_gets_the_tranche_at_once() {
    let (renderer, plane) = scanout_formats();
    let mut peer = SurfacePeer::new(&renderer, Some(RENDER_NODE), 5);
    peer.hint(Some(&plane));
    assert!(peer.client.received.is_empty(), "it has not asked yet");
    let feedback = peer.ask();
    let tranches = vec![
        (SCANOUT, format_pairs(&plane)),
        (0, format_pairs(&renderer)),
    ];
    assert_eq!(peer.client.received, [tranches]);
    feedback.destroy();
    peer.hint(None);
    let _again = peer.ask();
    assert_eq!(peer.client.received.len(), 2);
    assert_eq!(peer.client.received[1], [(0, format_pairs(&renderer))]);

    // A candidate that went away is forgotten.
    peer.hint(Some(&plane));
    peer.surface.destroy();
    peer.pump();
    peer.hint(None);
}

#[test]
fn a_version_3_dmabuf_global_sends_no_scanout_feedback() {
    let (renderer, plane) = scanout_formats();
    let mut peer = SurfacePeer::new(&renderer, None, 3);
    assert!(!peer.comp.state.offers_dmabuf_feedback());
    peer.hint(Some(&plane));
    peer.hint(None);
    assert!(peer.client.received.is_empty());
    assert!(!peer.client.feedback.done);
}

#[test]
fn wl_fixes_destroys_a_registry_and_its_announcements_stop() {
    // Mutter 51 (meta-wayland-fixes.c): destroy_registry destroys the
    // registry resource; later globals are announced to live registries
    // only.
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let mut peer = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let qh = peer.queue.handle();
    let (name, version) = peer.client.globals["wl_fixes"];
    assert_eq!(version, 1);
    let kept = peer._conn.display().get_registry(&qh, 1u32);
    let dropped = peer._conn.display().get_registry(&qh, 2u32);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let fixes: wayland_client::protocol::wl_fixes::WlFixes = kept.bind(name, 1, &qh, ());
    assert!(peer.client.tagged[&2].iter().any(|i| i == "wl_compositor"));
    fixes.destroy_registry(&dropped);
    pump(&mut comp, &mut manager, &mut [&mut peer]);

    // A new global: the renderer reports dmabuf formats.
    let dmabuf = "zwp_linux_dmabuf_v1";
    assert!(!peer.client.tagged[&1].iter().any(|i| i == dmabuf));
    comp.state.enable_dmabuf(
        vec![smithay::backend::allocator::Format {
            code: Fourcc::Argb8888,
            modifier: Modifier::Linear,
        }],
        None,
    );
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(
        peer.client.tagged[&1].iter().any(|i| i == dmabuf),
        "a live registry hears the new global"
    );
    assert!(
        !peer.client.tagged[&2].iter().any(|i| i == dmabuf),
        "a destroyed registry hears nothing more"
    );
    fixes.destroy();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(peer.queue.dispatch_pending(&mut peer.client).is_ok());
}

fn mint(peer: &mut Peer, with_serial: bool) -> XdgActivationTokenV1 {
    let qh = peer.queue.handle();
    let token = peer
        .client
        .activation
        .as_ref()
        .unwrap()
        .get_activation_token(&qh, ());
    if with_serial {
        let serial = peer.client.keyboard_serial.expect("keyboard enter");
        token.set_serial(serial, peer.client.seat.as_ref().unwrap());
    }
    token.commit();
    token
}

#[test]
fn focused_client_can_hand_focus_with_a_token() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let mut peer = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let first = window(&mut peer, "first");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let _second = window(&mut peer, "second");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(focused_title(&manager).as_deref(), Some("second"));

    let _token = mint(&mut peer, true);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let token = peer.client.token.take().expect("token issued");
    peer.client
        .activation
        .as_ref()
        .unwrap()
        .activate(token.clone(), &first);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(focused_title(&manager).as_deref(), Some("first"));

    // One use: replaying the token after focus moves changes nothing.
    manager.focus(
        &mut comp.state,
        manager.model().windows().map(|w| w.id).max(),
    );
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    peer.client
        .activation
        .as_ref()
        .unwrap()
        .activate(token, &first);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(focused_title(&manager).as_deref(), Some("second"));
}

#[test]
fn token_activation_raises_only_with_raise_on_click() {
    // Mutter activates xdg-activation requests as META_CLIENT_TYPE_APPLICATION:
    // with raise-on-click off they focus without raising (window.c).
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    manager.set_focus_policy(tuna_compositor::focus_policy::FocusPolicy {
        raise_on_click: false,
        ..Default::default()
    });
    let mut peer = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let first = window(&mut peer, "first");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let _second = window(&mut peer, "second");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let second_id = manager.model().focused().unwrap();
    let _token = mint(&mut peer, true);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let token = peer.client.token.take().expect("token issued");
    peer.client
        .activation
        .as_ref()
        .unwrap()
        .activate(token, &first);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(focused_title(&manager).as_deref(), Some("first"));
    assert_eq!(
        manager.stacking_order().last(),
        Some(&second_id),
        "focused beneath the window that was on top"
    );
}

#[test]
fn background_clients_and_serial_less_tokens_cannot_steal_focus() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let mut back = connect(&mut comp);
    let mut front = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    let back_window = window(&mut back, "back");
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    let _front_window = window(&mut front, "front");
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    assert_eq!(focused_title(&manager).as_deref(), Some("front"));

    // The background client still has its old enter serial, but it no
    // longer holds keyboard focus.
    let _t = mint(&mut back, true);
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    let token = back
        .client
        .token
        .take()
        .expect("a token string is always sent");
    back.client
        .activation
        .as_ref()
        .unwrap()
        .activate(token, &back_window);
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    assert_eq!(focused_title(&manager).as_deref(), Some("front"));

    // The focused client without an input serial is refused too.
    let _t = mint(&mut front, false);
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    let token = front.client.token.take().expect("token string");
    front
        .client
        .activation
        .as_ref()
        .unwrap()
        .activate(token, &back_window);
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    assert_eq!(focused_title(&manager).as_deref(), Some("front"));
}

/// A launcher hands focus to another app's mapped window, as Files does
/// for an already-running app (GdkAppLaunchContext mints, the app's
/// `gtk_window_present` activates). Mutter's `token_can_activate` checks
/// the minting surface's focus and serial, never which client activates.
#[test]
fn launcher_token_activates_another_clients_mapped_window() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let mut app = connect(&mut comp);
    let mut launcher = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut launcher]);
    let app_window = window(&mut app, "app");
    pump(&mut comp, &mut manager, &mut [&mut app, &mut launcher]);
    let _launcher_window = window(&mut launcher, "launcher");
    pump(&mut comp, &mut manager, &mut [&mut app, &mut launcher]);
    assert_eq!(focused_title(&manager).as_deref(), Some("launcher"));

    let _t = mint(&mut launcher, true);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut launcher]);
    let token = launcher.client.token.take().expect("token issued");
    app.client
        .activation
        .as_ref()
        .unwrap()
        .activate(token, &app_window);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut launcher]);
    assert_eq!(focused_title(&manager).as_deref(), Some("app"));
}

fn window_id(manager: &WindowManager, title: &str) -> u64 {
    manager
        .model()
        .windows()
        .find(|w| w.title == title)
        .map(|w| w.id)
        .expect("window mapped")
}

/// mutter 51 `meta-wayland-activation.c` `maybe_activate`: a token the
/// compositor committed but `token_can_activate` refuses ends in
/// `meta_window_set_demands_attention` (only on an obscured window), and
/// one it never issued is ignored; focus clears the flag (`meta_window_focus`).
#[test]
fn refused_activation_demands_attention_until_the_window_takes_focus() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let mut back = connect(&mut comp);
    let mut front = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    let back_window = window(&mut back, "back");
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    let front_window = window(&mut front, "front");
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    let (back_id, front_id) = (window_id(&manager, "back"), window_id(&manager, "front"));

    // Never issued: no startup sequence, nothing happens.
    back.client
        .activation
        .as_ref()
        .unwrap()
        .activate("not-a-token".into(), &back_window);
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    assert!(!manager.demands_attention(back_id));

    // The background client's token is refused: the window it names,
    // under the focused one, demands attention instead of taking focus.
    let _t = mint(&mut back, true);
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    let token = back.client.token.take().expect("token string");
    back.client
        .activation
        .as_ref()
        .unwrap()
        .activate(token, &back_window);
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    assert_eq!(focused_title(&manager).as_deref(), Some("front"));
    assert!(manager.demands_attention(back_id));
    assert!(!manager.is_urgent(back_id));
    assert_eq!(
        manager.attention().into_iter().collect::<Vec<_>>(),
        [(back_id, (true, false))]
    );

    // A refused token for the window on top, in full view: "there's no
    // point setting the flag".
    let _t = mint(&mut front, false);
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    let token = front.client.token.take().expect("token string");
    front
        .client
        .activation
        .as_ref()
        .unwrap()
        .activate(token, &front_window);
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    assert!(!manager.demands_attention(front_id));

    // Focus clears it.
    manager.focus(&mut comp.state, Some(back_id));
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    assert!(!manager.demands_attention(back_id));
    assert!(manager.attention().is_empty());
}

/// A window minimized or on another workspace is obscured by definition
/// (`meta_window_set_demands_attention`), and one that closes takes its
/// flag with it.
#[test]
fn a_hidden_window_demands_attention_and_closing_clears_it() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let mut back = connect(&mut comp);
    let mut front = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    let back_window = window(&mut back, "back");
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    let _front_window = window(&mut front, "front");
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    let back_id = window_id(&manager, "back");
    manager.minimize(&mut comp.state, back_id);
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);

    let _t = mint(&mut back, false);
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    let token = back.client.token.take().expect("token string");
    back.client
        .activation
        .as_ref()
        .unwrap()
        .activate(token, &back_window);
    pump(&mut comp, &mut manager, &mut [&mut back, &mut front]);
    assert!(manager.demands_attention(back_id));
    assert!(manager.is_minimized(back_id), "still hidden");

    // The client goes, and its window with it (`unmanaged`).
    drop((back_window, back));
    pump(&mut comp, &mut manager, &mut [&mut front]);
    assert!(manager.model().windows().all(|w| w.id != back_id));
    assert!(!manager.demands_attention(back_id));
    assert!(manager.attention().is_empty());
}

#[test]
fn toplevel_icon_assignment_is_double_buffered_and_survives_resource_destroy() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let mut peer = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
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
    let top = xdg.get_toplevel(&qh, ());
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let icons = peer.client.icons.as_ref().unwrap();
    let icon = icons.create_icon(&qh, ());
    icon.set_name("utilities-terminal".into());
    use std::io::Write;
    use std::os::fd::AsFd;
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&0xff123456u32.to_ne_bytes()).unwrap();
    let pool = peer
        .client
        .shm
        .as_ref()
        .unwrap()
        .create_pool(file.as_fd(), 4, &qh, ());
    let buffer = pool.create_buffer(
        0,
        1,
        1,
        4,
        wayland_client::protocol::wl_shm::Format::Argb8888,
        &qh,
        (),
    );
    icon.add_buffer(&buffer, 1);
    icons.set_icon(&top, Some(&icon));
    icon.destroy();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(manager.model().windows().next().unwrap().icon.is_none());
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let path = manager
        .model()
        .windows()
        .next()
        .unwrap()
        .icon
        .clone()
        .unwrap();
    assert!(path.starts_with('/'));
    assert_eq!(
        image::open(path).unwrap().to_rgba8().as_raw(),
        &[0x12, 0x34, 0x56, 255]
    );
    buffer.destroy();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    peer.client.icons.as_ref().unwrap().set_icon(&top, None);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(manager.model().windows().next().unwrap().icon.is_some());
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(manager.model().windows().next().unwrap().icon.is_none());
}

#[test]
fn security_context_clients_see_no_privileged_global() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let mut engine = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut engine]);

    // A sandbox engine (Flatpak) commits a context on a listener of its
    // own; the context lives until the engine closes its end of close_fd.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wayland-sandbox");
    let listener = UnixListener::bind(&path).unwrap();
    let (close_fd, _engine_end) = UnixStream::pair().unwrap();
    let qh = engine.queue.handle();
    let (name, _) = engine.client.globals["wp_security_context_manager_v1"];
    let contexts: WpSecurityContextManagerV1 = engine.registry.bind(name, 1, &qh, ());
    let context = contexts.create_listener(listener.as_fd(), close_fd.as_fd(), &qh, ());
    context.set_sandbox_engine("org.flatpak".into());
    context.set_app_id("org.example.Sandboxed".into());
    context.set_instance_id("42".into());
    context.commit();
    pump(&mut comp, &mut manager, &mut [&mut engine]);

    let mut sandboxed = peer(UnixStream::connect(&path).unwrap());
    pump(&mut comp, &mut manager, &mut [&mut engine, &mut sandboxed]);
    let admitted = comp.security_context_clients();
    assert_eq!(admitted.len(), 1, "the listener admits its client");
    assert_eq!(admitted[0].sandbox_engine.as_deref(), Some("org.flatpak"));
    assert_eq!(admitted[0].app_id.as_deref(), Some("org.example.Sandboxed"));
    assert_eq!(admitted[0].instance_id.as_deref(), Some("42"));

    // Ordinary globals only: no session lock, no nested context, and
    // nothing the shell alone is offered.
    let expected: Vec<(String, u32)> = EXPECTED
        .iter()
        .filter(|(interface, _)| !SANDBOX_HIDDEN.contains(interface))
        .map(|(k, v)| ((*k).to_owned(), *v))
        .collect();
    assert_eq!(seen_globals(&sandboxed), expected);
    for (interface, _) in SHELL_ONLY.iter().chain(IME_BRIDGE_ONLY) {
        assert!(
            !sandboxed.client.globals.contains_key(*interface),
            "{interface} must stay out of a sandboxed client's registry"
        );
    }

    // Knowing the manager's name does not let it nest a context.
    let _nested: WpSecurityContextManagerV1 =
        sandboxed
            .registry
            .bind(name, 1, &sandboxed.queue.handle(), ());
    assert!(
        refused(&mut comp, &mut sandboxed),
        "a client inside a security context must not bind the manager"
    );
}

/// Tags of the two ext-idle-notify notifications the tests create.
const PLAIN: u32 = 1;
const INPUT_ONLY: u32 = 2;

/// Bind ext_idle_notifier_v1 at the version the compositor offers (v2).
fn idle_notifier(peer: &Peer) -> ExtIdleNotifierV1 {
    let (name, version) = peer.client.globals["ext_idle_notifier_v1"];
    assert_eq!(version, 2, "get_input_idle_notification needs v2");
    peer.registry.bind(name, 2, &peer.queue.handle(), ())
}

#[test]
fn idle_notifications_fire_after_their_timeout_and_resume_on_input() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let mut peer = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let qh = peer.queue.handle();
    let notifier = idle_notifier(&peer);
    let seat = peer.client.seat.clone().unwrap();
    let start = Instant::now();
    let at = |secs| start + Duration::from_secs(secs);
    let _plain = notifier.get_idle_notification(10_000, &seat, &qh, PLAIN);
    let _input = notifier.get_input_idle_notification(10_000, &seat, &qh, INPUT_ONLY);
    pump(&mut comp, &mut manager, &mut [&mut peer]);

    comp.idle_tick(&manager, at(5));
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(peer.client.idle_events.is_empty(), "not idle yet");

    comp.idle_tick(&manager, at(60));
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        std::mem::take(&mut peer.client.idle_events),
        [(PLAIN, true), (INPUT_ONLY, true)]
    );
    comp.idle_tick(&manager, at(61));
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(peer.client.idle_events.is_empty(), "idled once per stretch");

    // Input resumes both and restarts their timeouts.
    comp.idle_activity(at(62));
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        std::mem::take(&mut peer.client.idle_events),
        [(PLAIN, false), (INPUT_ONLY, false)]
    );
    comp.idle_tick(&manager, at(70));
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(peer.client.idle_events.is_empty(), "the timeout restarted");
    comp.idle_tick(&manager, at(72));
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        std::mem::take(&mut peer.client.idle_events),
        [(PLAIN, true), (INPUT_ONLY, true)]
    );
}

/// Give `surface` a 1×1 buffer: a toplevel's window shows.
fn attach_pixel(peer: &mut Peer, surface: &WlSurface) {
    use std::io::Write;
    use std::os::fd::AsFd;
    let qh = peer.queue.handle();
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&0xff123456u32.to_ne_bytes()).unwrap();
    let pool = peer
        .client
        .shm
        .as_ref()
        .unwrap()
        .create_pool(file.as_fd(), 4, &qh, ());
    let buffer = pool.create_buffer(
        0,
        1,
        1,
        4,
        wayland_client::protocol::wl_shm::Format::Argb8888,
        &qh,
        (),
    );
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
}

#[test]
fn idle_inhibitors_hold_back_only_ordinary_idle_notifications() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    comp.state.set_output_size(800, 600);
    let mut peer = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let qh = peer.queue.handle();
    let notifier = idle_notifier(&peer);
    let seat = peer.client.seat.clone().unwrap();
    let (name, _) = peer.client.globals["zwp_idle_inhibit_manager_v1"];
    let inhibit: ZwpIdleInhibitManagerV1 = peer.registry.bind(name, 1, &qh, ());
    let surface = window(&mut peer, "Player");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    attach_pixel(&mut peer, &surface);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let inhibitor = inhibit.create_inhibitor(&surface, &qh, ());
    let start = Instant::now();
    let at = |secs| start + Duration::from_secs(secs);
    let _plain = notifier.get_idle_notification(10_000, &seat, &qh, PLAIN);
    let _input = notifier.get_input_idle_notification(10_000, &seat, &qh, INPUT_ONLY);
    pump(&mut comp, &mut manager, &mut [&mut peer]);

    // get_input_idle_notification ignores the inhibitor; the other waits.
    comp.idle_tick(&manager, at(60));
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        std::mem::take(&mut peer.client.idle_events),
        [(INPUT_ONLY, true)]
    );

    // Once the inhibitor goes, the held notification's timeout starts.
    inhibitor.destroy();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    comp.idle_tick(&manager, at(65));
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(peer.client.idle_events.is_empty());
    comp.idle_tick(&manager, at(76));
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        std::mem::take(&mut peer.client.idle_events),
        [(PLAIN, true)]
    );

    // A new inhibitor ends the ordinary notification's idleness only.
    let _again = inhibit.create_inhibitor(&surface, &qh, ());
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    comp.idle_tick(&manager, at(77));
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        std::mem::take(&mut peer.client.idle_events),
        [(PLAIN, false)]
    );
}

#[test]
fn an_inhibitor_on_a_surface_nobody_sees_holds_back_no_idleness() {
    // A background client's never-mapped surface, or a window that never
    // drew, must not keep the session from idling and locking:
    // zwp_idle_inhibit_v1 inhibitors lapse while their surface is
    // unmapped or not visible.
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    comp.state.set_output_size(800, 600);
    let mut peer = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let qh = peer.queue.handle();
    let notifier = idle_notifier(&peer);
    let seat = peer.client.seat.clone().unwrap();
    let (name, _) = peer.client.globals["zwp_idle_inhibit_manager_v1"];
    let inhibit: ZwpIdleInhibitManagerV1 = peer.registry.bind(name, 1, &qh, ());
    let unmapped = peer
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let _unmapped = inhibit.create_inhibitor(&unmapped, &qh, ());
    let undrawn = window(&mut peer, "Undrawn");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let _undrawn = inhibit.create_inhibitor(&undrawn, &qh, ());
    let start = Instant::now();
    let at = |secs| start + Duration::from_secs(secs);
    let _plain = notifier.get_idle_notification(10_000, &seat, &qh, PLAIN);
    let _input = notifier.get_input_idle_notification(10_000, &seat, &qh, INPUT_ONLY);
    pump(&mut comp, &mut manager, &mut [&mut peer]);

    comp.idle_tick(&manager, at(60));
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        std::mem::take(&mut peer.client.idle_events),
        [(PLAIN, true), (INPUT_ONLY, true)],
        "the idle lock's notification fires through both inhibitors"
    );

    // Once the window draws, the user sees it and its inhibitor holds.
    attach_pixel(&mut peer, &undrawn);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    comp.idle_tick(&manager, at(61));
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        std::mem::take(&mut peer.client.idle_events),
        [(PLAIN, false)]
    );
}

fn listed(peer: &Peer) -> Vec<Listed> {
    peer.client
        .listed
        .iter()
        .map(|(_, listed)| listed.clone())
        .collect()
}

#[test]
fn the_shell_lists_toplevels_until_they_close_and_apps_cannot_bind_the_list() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let mut app = connect(&mut comp);
    let mut shell = connect_with(&mut comp, TestCompositor::add_shell_client);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut shell]);
    let (name, version) = shell.client.globals["ext_foreign_toplevel_list_v1"];
    assert_eq!(version, 1);
    let _list: ExtForeignToplevelListV1 = shell.registry.bind(name, 1, &shell.queue.handle(), ());
    pump(&mut comp, &mut manager, &mut [&mut app, &mut shell]);
    assert!(listed(&shell).is_empty());

    let qh = app.queue.handle();
    let surface = app
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let xdg = app
        .client
        .wm
        .as_ref()
        .unwrap()
        .get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_title("Notes".into());
    toplevel.set_app_id("org.example.Notes".into());
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut app, &mut shell]);
    let mut notes = Listed {
        title: "Notes".into(),
        app_id: "org.example.Notes".into(),
        closed: false,
    };
    assert_eq!(listed(&shell), [notes.clone()]);

    // A retitle reaches the same handle.
    toplevel.set_title("Notes - draft".into());
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut app, &mut shell]);
    notes.title = "Notes - draft".into();
    assert_eq!(listed(&shell), [notes.clone()]);

    // Unmapping the window closes its handle.
    toplevel.destroy();
    pump(&mut comp, &mut manager, &mut [&mut app, &mut shell]);
    notes.closed = true;
    assert_eq!(listed(&shell), [notes]);

    // Titles and app ids are the shell's alone: an ordinary client that
    // learned the global's name still cannot bind it.
    let _forced: ExtForeignToplevelListV1 = app.registry.bind(name, 1, &app.queue.handle(), ());
    assert!(
        refused(&mut comp, &mut app),
        "a blind bind of the foreign toplevel list must fail"
    );
}

#[test]
fn content_type_hint_is_recorded_per_surface_on_commit() {
    use smithay::reexports::wayland_protocols::wp::content_type::v1::server::wp_content_type_v1::Type;
    use tuna_compositor::protocols::surface_content_type;

    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let mut peer = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let surface = window(&mut peer, "film");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let id = manager.model().windows().next().unwrap().id;
    let mapped = manager.surface_of(id).unwrap();
    assert_eq!(surface_content_type(&mapped), Type::None);

    let qh = peer.queue.handle();
    let (name, _) = peer.client.globals["wp_content_type_manager_v1"];
    let types: WpContentTypeManagerV1 = peer.registry.bind(name, 1, &qh, ());
    let hint = types.get_surface_content_type(&surface, &qh, ());
    hint.set_content_type(wp_content_type_v1::Type::Video);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(surface_content_type(&mapped), Type::None, "double-buffered");
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(surface_content_type(&mapped), Type::Video);
}

/// #2660: opt-in, and only for a device that flips async. The golden list
/// (`EXPECTED`) is what clients see without both.
#[test]
fn tearing_control_is_advertised_only_with_the_flag_and_async_page_flips() {
    use tuna_compositor::tearing_control::TearingSupport;
    for (enabled, async_flips) in [(false, false), (false, true), (true, false), (true, true)] {
        let offered = enabled && async_flips;
        let mut comp = TestCompositor::new();
        let mut manager = comp.window_manager();
        let support = TearingSupport {
            enabled,
            async_flips,
        };
        assert_eq!(comp.state.enable_tearing_control(support), offered);
        let mut peer = connect(&mut comp);
        pump(&mut comp, &mut manager, &mut [&mut peer]);
        assert_eq!(
            peer.client
                .globals
                .get("wp_tearing_control_manager_v1")
                .map(|g| g.1),
            offered.then_some(1),
            "flag {enabled}, async page flips {async_flips}"
        );
    }
}

/// A client with a mapped window, its mapped surface in the compositor and
/// the bound tearing control manager.
fn tearing_client(
    comp: &mut TestCompositor,
    manager: &mut WindowManager,
) -> (
    Peer,
    WlSurface,
    wayland_server::protocol::wl_surface::WlSurface,
    WpTearingControlManagerV1,
) {
    use tuna_compositor::tearing_control::TearingSupport;
    assert!(comp.state.enable_tearing_control(TearingSupport {
        enabled: true,
        async_flips: true,
    }));
    let mut peer = connect(comp);
    pump(comp, manager, &mut [&mut peer]);
    let surface = window(&mut peer, "game");
    pump(comp, manager, &mut [&mut peer]);
    let id = manager.model().windows().next().unwrap().id;
    let mapped = manager.surface_of(id).unwrap();
    let (name, _) = peer.client.globals["wp_tearing_control_manager_v1"];
    let tearing = peer.registry.bind(name, 1, &peer.queue.handle(), ());
    (peer, surface, mapped, tearing)
}

#[test]
fn tearing_hint_is_double_buffered_and_reverts_when_its_object_goes() {
    use smithay::reexports::wayland_protocols::wp::tearing_control::v1::server::wp_tearing_control_v1::PresentationHint as Hint;
    use smithay::backend::renderer::element::Id;
    use tuna_compositor::tearing_control::{hint_of_element, presentation_hint};

    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let (mut peer, surface, mapped, tearing) = tearing_client(&mut comp, &mut manager);
    let qh = peer.queue.handle();
    assert_eq!(presentation_hint(&mapped), Hint::Vsync, "the default");

    let control = tearing.get_tearing_control(&surface, &qh, ());
    control.set_presentation_hint(PresentationHint::Async);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(presentation_hint(&mapped), Hint::Vsync, "not committed");
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(presentation_hint(&mapped), Hint::Async);
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(presentation_hint(&mapped), Hint::Async, "kept");
    let roots = [mapped.clone()];
    let element = Id::from_wayland_resource(&mapped);
    assert_eq!(hint_of_element(&roots, &element), Hint::Async);
    assert_eq!(hint_of_element(&roots, &Id::new()), Hint::Vsync, "another");

    control.destroy();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(presentation_hint(&mapped), Hint::Async, "not committed");
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(presentation_hint(&mapped), Hint::Vsync);

    // The surface may take a new object, which outlives it harmlessly.
    let control = tearing.get_tearing_control(&surface, &qh, ());
    let bare = peer
        .client
        .compositor
        .as_ref()
        .unwrap()
        .create_surface(&qh, ());
    let inert = tearing.get_tearing_control(&bare, &qh, ());
    bare.destroy();
    inert.set_presentation_hint(PresentationHint::Async);
    inert.destroy();
    control.set_presentation_hint(PresentationHint::Async);
    control.set_presentation_hint(PresentationHint::Vsync);
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(presentation_hint(&mapped), Hint::Vsync);
    assert!(peer._conn.protocol_error().is_none());
}

#[test]
fn a_second_tearing_control_for_a_surface_is_a_protocol_error() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let (mut peer, surface, _, tearing) = tearing_client(&mut comp, &mut manager);
    let qh = peer.queue.handle();
    let _first = tearing.get_tearing_control(&surface, &qh, ());
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let _second = tearing.get_tearing_control(&surface, &qh, ());
    assert!(refused(&mut comp, &mut peer));
    let error = peer._conn.protocol_error().unwrap();
    assert_eq!(
        error.code,
        wp_tearing_control_manager_v1::Error::TearingControlExists as u32
    );
    assert_eq!(error.object_interface, "wp_tearing_control_manager_v1");
}

/// #1193, mutter 51 `token_commit` / `maybe_activate`: a minted
/// activation token is a pending startup sequence (the busy cursor) until
/// a window activates with it; one that never does times out after
/// `STARTUP_TIMEOUT_MS`. A refused mint starts nothing.
#[test]
fn activation_tokens_are_startup_sequences_until_used() {
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let mut peer = connect(&mut comp);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let first = window(&mut peer, "first");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let _second = window(&mut peer, "second");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let _refused = mint(&mut peer, false);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(
        !comp.state.startup.pending(Instant::now()),
        "no serial, no sequence"
    );
    peer.client.token = None;
    let _token = mint(&mut peer, true);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let token = peer.client.token.take().expect("token issued");
    assert!(
        comp.state.startup.pending(Instant::now()),
        "busy while pending"
    );
    assert!(
        !comp.state.startup.pending(
            Instant::now() + tuna_compositor::startup::STARTUP_TIMEOUT + Duration::from_millis(1)
        ),
        "a sequence never used times out"
    );
    peer.client
        .activation
        .as_ref()
        .unwrap()
        .activate(token, &first);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(
        !comp.state.startup.pending(Instant::now()),
        "used: complete"
    );
}
