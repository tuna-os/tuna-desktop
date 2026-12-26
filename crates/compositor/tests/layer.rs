//! T4 layer-shell panel bring-up tests.
//!
//! Protocol-level proof that the compositor serves `zwlr_layer_shell_v1`
//! for the supervised panel: a raw client attaches a top-anchored layer
//! surface with an exclusive zone, the server records it and sends the
//! initial configure, ack marks it configured, server close reaches the
//! client, and destroy clears the record. No fallback surface roles
//! exist anywhere in this flow.
//!
//! Conventions follow `windows.rs`: socketpair clients, a bounded pump
//! budget, plain asserts, no sleeps. All code here is original.

use std::os::unix::net::UnixStream;

use smithay::wayland::{
    compositor::with_states,
    shell::wlr_layer::{
        Anchor, ExclusiveZone, KeyboardInteractivity, Layer, LayerSurfaceCachedState,
    },
};
use tuna_compositor::TestCompositor;
use tuna_shell_control::{OVERVIEW_NAMESPACE, PANEL_HEIGHT, PANEL_NAMESPACE};
use wayland_client::{
    protocol::{
        wl_callback::WlCallback, wl_compositor::WlCompositor, wl_output::WlOutput,
        wl_registry::WlRegistry, wl_surface::WlSurface,
    },
    Connection, Dispatch, EventQueue, QueueHandle,
};
use wayland_protocols::xdg::shell::client::{
    xdg_popup::{Event as PopupEvent, XdgPopup},
    xdg_positioner::{Anchor as PopupAnchor, ConstraintAdjustment, Gravity, XdgPositioner},
    xdg_surface::{Event as XdgSurfaceEvent, XdgSurface},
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

/// One panel-shaped protocol client.
#[derive(Default)]
struct Client {
    compositor: Option<WlCompositor>,
    layer_shell: Option<ZwlrLayerShellV1>,
    xdg_base: Option<XdgWmBase>,
    /// The last popup configure: x, y, width, height.
    popup_configure: Option<(i32, i32, i32, i32)>,
    surface: Option<WlSurface>,
    layer_surface: Option<ZwlrLayerSurfaceV1>,
    /// Bound `wl_output` globals, in registry order.
    outputs: Vec<WlOutput>,
    synced: bool,
    configured: bool,
    configured_size: Option<(u32, u32)>,
    last_serial: u32,
    closed: bool,
}

impl Client {
    fn ready(&self) -> bool {
        self.compositor.is_some() && self.layer_shell.is_some()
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

empty_dispatch!(WlCompositor);
empty_dispatch!(WlSurface);
empty_dispatch!(ZwlrLayerShellV1);
empty_dispatch!(XdgWmBase);
empty_dispatch!(XdgPositioner);

impl Dispatch<XdgSurface, ()> for Client {
    fn event(
        _: &mut Self,
        proxy: &XdgSurface,
        event: <XdgSurface as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let XdgSurfaceEvent::Configure { serial } = event {
            proxy.ack_configure(serial);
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
        if let PopupEvent::Configure {
            x,
            y,
            width,
            height,
        } = event
        {
            state.popup_configure = Some((x, y, width, height));
        }
    }
}

impl Dispatch<WlOutput, ()> for Client {
    fn event(
        _: &mut Self,
        _: &WlOutput,
        _: <WlOutput as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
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
                "zwlr_layer_shell_v1" => {
                    state.layer_shell =
                        Some(registry.bind::<ZwlrLayerShellV1, _, _>(name, version.min(5), qh, ()));
                }
                "xdg_wm_base" => {
                    state.xdg_base =
                        Some(registry.bind::<XdgWmBase, _, _>(name, version.min(3), qh, ()));
                }
                "wl_output" => {
                    state.outputs.push(registry.bind::<WlOutput, _, _>(
                        name,
                        version.min(4),
                        qh,
                        (),
                    ));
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

impl Dispatch<ZwlrLayerSurfaceV1, ()> for Client {
    fn event(
        state: &mut Self,
        proxy: &ZwlrLayerSurfaceV1,
        event: <ZwlrLayerSurfaceV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            LayerEvent::Configure {
                serial,
                width,
                height,
            } => {
                proxy.ack_configure(serial);
                state.configured = true;
                state.configured_size = Some((width, height));
                state.last_serial = serial;
                if let Some(surface) = &state.surface {
                    surface.commit();
                }
            }
            LayerEvent::Closed => {
                state.closed = true;
            }
            _ => {}
        }
    }
}

/// Pump the server and drain one client queue until `done` or the round
/// budget runs out. The predicate sees both sides after each round.
fn pump(
    comp: &mut TestCompositor,
    queue: &mut EventQueue<Client>,
    client: &mut Client,
    done: impl Fn(&TestCompositor, &Client) -> bool,
) {
    for _ in 0..PUMP_ROUNDS {
        queue.flush().unwrap();
        comp.pump();
        if let Some(guard) = queue.prepare_read() {
            guard.read().unwrap();
        }
        queue.dispatch_pending(client).unwrap();
        if done(comp, client) {
            return;
        }
    }
    panic!("pump budget exhausted");
}

/// Connect the supervised shell (the only client offered layer-shell,
/// #1048) and bind compositor plus layer shell.
fn connect(comp: &mut TestCompositor) -> (Connection, EventQueue<Client>, Client) {
    let (server_stream, client_stream) = UnixStream::pair().unwrap();
    comp.add_shell_client(server_stream);
    let conn = Connection::from_socket(client_stream).unwrap();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut client = Client::default();
    conn.display().get_registry(&qh, ());
    pump(comp, &mut queue, &mut client, |_, c| c.ready());
    (conn, queue, client)
}

/// Attach the panel-shaped layer surface: top-anchored full-width strip
/// with an exclusive zone, mirroring `ShellHost::create_panel_surface`.
fn attach_panel(queue: &EventQueue<Client>, client: &mut Client) {
    attach_panel_on(queue, client, None);
}

/// Attach the panel-shaped layer surface bound to `output` (`None`
/// leaves placement to the compositor), mirroring the shell's
/// per-output reconcile.
fn attach_panel_on(queue: &EventQueue<Client>, client: &mut Client, output: Option<&WlOutput>) {
    let qh = queue.handle();
    let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
    let layer_surface = client.layer_shell.as_ref().unwrap().get_layer_surface(
        &surface,
        output,
        ClientLayer::Top,
        PANEL_NAMESPACE.to_owned(),
        &qh,
        (),
    );
    layer_surface.set_size(0, PANEL_HEIGHT);
    layer_surface.set_anchor(ClientAnchor::Top | ClientAnchor::Left | ClientAnchor::Right);
    layer_surface.set_exclusive_zone(PANEL_HEIGHT as i32);
    layer_surface.set_keyboard_interactivity(ClientKeyboard::OnDemand);
    surface.commit();
    client.surface = Some(surface);
    client.layer_surface = Some(layer_surface);
}

/// Attach a fullscreen overlay surface on all anchors with no requested
/// size, mirroring the shell overview surface.
fn attach_fullscreen(queue: &EventQueue<Client>, client: &mut Client) {
    let qh = queue.handle();
    let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
    let layer_surface = client.layer_shell.as_ref().unwrap().get_layer_surface(
        &surface,
        None,
        ClientLayer::Overlay,
        OVERVIEW_NAMESPACE.to_owned(),
        &qh,
        (),
    );
    layer_surface.set_anchor(
        ClientAnchor::Top | ClientAnchor::Bottom | ClientAnchor::Left | ClientAnchor::Right,
    );
    layer_surface.set_exclusive_zone(0);
    layer_surface.set_keyboard_interactivity(ClientKeyboard::None);
    surface.commit();
    client.surface = Some(surface);
    client.layer_surface = Some(layer_surface);
}

#[test]
fn arrange_gives_stretched_axes_output_size() {
    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);

    // Panel strip: stretched horizontally, client height kept. The
    // bare initial configure is 0x0; arranged geometry follows the
    // first commit, so wait for a nonzero size.
    let (_conn, mut queue, mut client) = connect(&mut comp);
    attach_panel(&queue, &mut client);
    pump(&mut comp, &mut queue, &mut client, |_, c| {
        c.configured_size.is_some_and(|(w, h)| w > 0 && h > 0)
    });
    assert_eq!(client.configured_size, Some((1280, PANEL_HEIGHT)));

    // Overview: stretched on both axes, no requested size, exclusive
    // zone 0 (neutral): it avoids the panel's exclusive zone, so it gets
    // the output minus the strip (layer-shell semantics).
    let (_conn2, mut queue2, mut client2) = connect(&mut comp);
    attach_fullscreen(&queue2, &mut client2);
    pump(&mut comp, &mut queue2, &mut client2, |_, c| {
        c.configured_size.is_some_and(|(w, h)| w > 0 && h > 0)
    });
    assert_eq!(client2.configured_size, Some((1280, 800 - PANEL_HEIGHT)));
}

/// A fullscreen window's output drops its top bar from the layout, so it
/// is neither drawn nor hit there (#1894); other layer surfaces stay,
/// and the bar's exclusive zone still arranges them.
#[test]
fn top_bar_leaves_the_layout_on_a_fullscreen_output() {
    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let (_conn, mut queue, mut client) = connect(&mut comp);
    attach_panel(&queue, &mut client);
    pump(&mut comp, &mut queue, &mut client, |_, c| {
        c.configured_size.is_some_and(|(w, h)| w > 0 && h > 0)
    });
    let (_conn2, mut queue2, mut client2) = connect(&mut comp);
    attach_fullscreen(&queue2, &mut client2);
    pump(&mut comp, &mut queue2, &mut client2, |_, c| {
        c.configured_size.is_some_and(|(w, h)| w > 0 && h > 0)
    });
    // Both clients' acks reach the server: one round each at a time.
    for _ in 0..8 {
        pump(&mut comp, &mut queue, &mut client, |_, _| true);
        pump(&mut comp, &mut queue2, &mut client2, |_, _| true);
    }
    // The panel is the Top-layer surface, the overview stand-in Overlay.
    let panel = Layer::Top;
    let layers = |comp: &TestCompositor| -> Vec<Layer> {
        tuna_compositor::layer::layer_layout(&comp.state)
            .into_iter()
            .map(|(_, _, layer)| layer)
            .collect()
    };
    let panel_hit = |comp: &TestCompositor| {
        tuna_compositor::layer::topmost_layer_at(&comp.state, 10, 5).is_some()
    };
    assert_eq!(layers(&comp).len(), 2);
    assert!(layers(&comp).contains(&panel));
    assert!(panel_hit(&comp));

    // Another output in fullscreen leaves this one's bar alone.
    assert!(comp
        .state
        .set_fullscreen_outputs(vec!["elsewhere".to_owned()]));
    assert!(layers(&comp).contains(&panel));

    assert!(comp.state.set_fullscreen_outputs(vec!["tuna-0".to_owned()]));
    assert!(!comp.state.set_fullscreen_outputs(vec!["tuna-0".to_owned()]));
    assert_eq!(layers(&comp).len(), 1, "only the overview surface stays");
    assert!(!layers(&comp).contains(&panel));
    assert!(!panel_hit(&comp), "the strip passes input to the window");
    assert_eq!(
        client2.configured_size,
        Some((1280, 800 - PANEL_HEIGHT)),
        "nothing re-arranges"
    );

    // Un-fullscreening restores the bar.
    assert!(comp.state.set_fullscreen_outputs(Vec::new()));
    assert!(layers(&comp).contains(&panel));
    assert!(panel_hit(&comp));
}

/// Scroll mode's Super+Ctrl+B takes the top bar out of the layout on
/// every output: neither drawn nor hit, and its Activities button takes
/// no press, while its exclusive zone still arranges the other surfaces.
/// A bar that holds the keyboard stays up.
#[test]
fn a_hidden_top_bar_leaves_the_layout_until_shown_or_in_use() {
    use tuna_compositor::windows::{ManagerInput, TriggerAction, TriggerState};

    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let (_conn, mut queue, mut client) = connect(&mut comp);
    attach_panel(&queue, &mut client);
    pump(&mut comp, &mut queue, &mut client, |_, c| {
        c.configured_size.is_some_and(|(w, h)| w > 0 && h > 0)
    });
    for _ in 0..8 {
        pump(&mut comp, &mut queue, &mut client, |_, _| true);
    }
    let shown = |comp: &TestCompositor| {
        let placed = tuna_compositor::layer::layer_layout(&comp.state).len() == 1;
        let hit = tuna_compositor::layer::topmost_layer_at(&comp.state, 10, 5).is_some();
        assert_eq!(placed, hit);
        placed
    };
    let press = |comp: &TestCompositor| {
        let input = ManagerInput::Button {
            button: 0x110,
            pressed: true,
            time: 0,
        };
        comp.state.overview_trigger_action(
            &mut TriggerState::default(),
            &input,
            false,
            (10.0, 5.0).into(),
        )
    };
    let resting = |comp: &TestCompositor| {
        comp.state
            .overview_activities_at(&TriggerState::default(), (30.0, 20.0).into())
    };
    assert!(shown(&comp));
    assert_eq!(press(&comp), TriggerAction::Toggle);
    assert!(resting(&comp));

    comp.state.set_top_bar_hidden(true);
    assert!(!shown(&comp));
    assert_eq!(press(&comp), TriggerAction::None);
    assert!(!resting(&comp));
    assert_eq!(client.configured_size, Some((1280, PANEL_HEIGHT)));

    // Ctrl+Alt+Tab gives the bar the keyboard: it shows meanwhile.
    let interactivity = |client: &Client, value| {
        client
            .layer_surface
            .as_ref()
            .unwrap()
            .set_keyboard_interactivity(value);
        client.surface.as_ref().unwrap().commit();
    };
    interactivity(&client, ClientKeyboard::Exclusive);
    for _ in 0..8 {
        pump(&mut comp, &mut queue, &mut client, |_, _| true);
    }
    // At once: the keyboard is handed over before the runtime next says
    // whether the bar is hidden, and may not be looked at again.
    assert!(shown(&comp));
    assert!(tuna_compositor::layer::exclusive_keyboard_layer(&comp.state).is_some());
    assert_eq!(press(&comp), TriggerAction::Toggle);
    assert!(resting(&comp));
    comp.state.set_top_bar_hidden(true);
    assert!(shown(&comp));
    interactivity(&client, ClientKeyboard::OnDemand);
    for _ in 0..8 {
        pump(&mut comp, &mut queue, &mut client, |_, _| true);
    }
    assert!(!shown(&comp));
    assert_eq!(press(&comp), TriggerAction::None);

    comp.state.set_top_bar_hidden(false);
    assert!(shown(&comp));
    assert_eq!(press(&comp), TriggerAction::Toggle);
}

/// Open a 400x300 menu under a button at the bar's right end, as quick
/// settings: only sliding keeps it on a 1280px wide output. Returns once
/// it is configured, with what destroys it.
fn open_menu(
    comp: &mut TestCompositor,
    queue: &mut EventQueue<Client>,
    client: &mut Client,
) -> (XdgPopup, XdgSurface, WlSurface) {
    let qh = queue.handle();
    let base = client.xdg_base.clone().unwrap();
    let positioner = base.create_positioner(&qh, ());
    positioner.set_size(400, 300);
    positioner.set_anchor_rect(1200, 0, 60, PANEL_HEIGHT as i32);
    positioner.set_anchor(PopupAnchor::Bottom);
    positioner.set_gravity(Gravity::Bottom);
    positioner.set_constraint_adjustment(ConstraintAdjustment::SlideX);
    let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
    let xdg = base.get_xdg_surface(&surface, &qh, ());
    let popup = xdg.get_popup(None, &positioner, &qh, ());
    client.layer_surface.as_ref().unwrap().get_popup(&popup);
    client.popup_configure = None;
    surface.commit();
    pump(comp, queue, client, |_, c| c.popup_configure.is_some());
    (popup, xdg, surface)
}

/// A menu opened from the keyboard (Super+S) is configured before the bar
/// it hangs off is back up: it is fitted to the output all the same,
/// whether Super+Ctrl+B or a fullscreen window hid the bar. A bar
/// Super+Ctrl+B hid shows while the menu is open.
#[test]
fn a_menu_of_a_hidden_top_bar_fits_the_output_and_shows_the_bar() {
    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let (_conn, mut queue, mut client) = connect(&mut comp);
    attach_panel(&queue, &mut client);
    pump(&mut comp, &mut queue, &mut client, |_, c| {
        c.configured_size.is_some_and(|(w, h)| w > 0 && h > 0) && c.xdg_base.is_some()
    });
    for _ in 0..8 {
        pump(&mut comp, &mut queue, &mut client, |_, _| true);
    }
    let shown =
        |comp: &TestCompositor| !tuna_compositor::layer::layer_layout(&comp.state).is_empty();
    let close = |comp: &mut TestCompositor,
                 queue: &mut EventQueue<Client>,
                 client: &mut Client,
                 (popup, xdg, surface): (XdgPopup, XdgSurface, WlSurface)| {
        popup.destroy();
        xdg.destroy();
        surface.destroy();
        for _ in 0..8 {
            pump(comp, queue, client, |_, _| true);
        }
    };
    let fitted = Some((1280 - 400, PANEL_HEIGHT as i32, 400, 300));

    comp.state.set_top_bar_hidden(true);
    assert!(!shown(&comp));
    let menu = open_menu(&mut comp, &mut queue, &mut client);
    assert_eq!(client.popup_configure, fitted, "Super+Ctrl+B's hidden bar");
    comp.state.set_top_bar_hidden(true);
    assert!(shown(&comp), "the bar is up while its menu is open");
    close(&mut comp, &mut queue, &mut client, menu);
    comp.state.set_top_bar_hidden(true);
    assert!(!shown(&comp), "the bar goes again with its menu");

    comp.state.set_top_bar_hidden(false);
    comp.state.set_fullscreen_outputs(vec!["tuna-0".to_owned()]);
    assert!(!shown(&comp));
    let menu = open_menu(&mut comp, &mut queue, &mut client);
    assert_eq!(client.popup_configure, fitted, "a fullscreen output's bar");
    close(&mut comp, &mut queue, &mut client, menu);

    comp.state.set_fullscreen_outputs(Vec::new());
    assert!(shown(&comp));
    open_menu(&mut comp, &mut queue, &mut client);
    assert_eq!(client.popup_configure, fitted, "a bar in view");
}

#[test]
fn panel_attaches_top_with_exclusive_zone_and_configures() {
    let mut comp = TestCompositor::new();
    let (_conn, mut queue, mut client) = connect(&mut comp);
    attach_panel(&queue, &mut client);

    // The server records the panel with its namespace and layer, and the
    // client receives the initial configure.
    pump(&mut comp, &mut queue, &mut client, |comp, c| {
        c.configured && comp.state.panel_surfaces().len() == 1
    });
    let panels = comp.state.panel_surfaces();
    assert_eq!(panels.len(), 1);
    assert_eq!(panels[0].namespace, PANEL_NAMESPACE);
    assert_eq!(panels[0].layer, Layer::Top);

    // The client's ack plus commit marks the panel configured, and the
    // committed zone/anchor match the panel contract.
    pump(&mut comp, &mut queue, &mut client, |comp, _| {
        comp.state
            .panel_surfaces()
            .first()
            .is_some_and(|panel| panel.configured)
    });
    let servers = comp.state.layer_surfaces();
    assert_eq!(servers.len(), 1);
    let (zone, anchor, keyboard) = with_states(servers[0].wl_surface(), |states| {
        let current = *states
            .cached_state
            .get::<LayerSurfaceCachedState>()
            .current();
        (
            current.exclusive_zone,
            current.anchor,
            current.keyboard_interactivity,
        )
    });
    assert_eq!(zone, ExclusiveZone::Exclusive(PANEL_HEIGHT));
    assert!(anchor.contains(Anchor::TOP), "panel anchors to top");
    assert_eq!(keyboard, KeyboardInteractivity::OnDemand);
}

#[test]
fn server_close_reaches_panel() {
    let mut comp = TestCompositor::new();
    let (_conn, mut queue, mut client) = connect(&mut comp);
    attach_panel(&queue, &mut client);
    pump(&mut comp, &mut queue, &mut client, |comp, c| {
        c.configured && comp.state.panel_surfaces().len() == 1
    });

    comp.state.layer_surfaces()[0].send_close();
    pump(&mut comp, &mut queue, &mut client, |_, c| c.closed);
    assert!(client.closed, "panel observes server close");
}

#[test]
fn destroyed_panel_leaves_no_record() {
    let mut comp = TestCompositor::new();
    let (_conn, mut queue, mut client) = connect(&mut comp);
    attach_panel(&queue, &mut client);
    pump(&mut comp, &mut queue, &mut client, |comp, c| {
        c.configured && comp.state.panel_surfaces().len() == 1
    });

    client.layer_surface.as_ref().unwrap().destroy();
    client.surface.as_ref().unwrap().destroy();
    client.layer_surface = None;
    client.surface = None;
    pump(&mut comp, &mut queue, &mut client, |comp, _| {
        comp.state.panel_surfaces().is_empty()
    });
    assert!(comp.state.panel_surfaces().is_empty());
}

#[test]
fn bound_panel_arranges_at_its_output_size_and_offset() {
    use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
    use tuna_compositor::State;

    let mut comp = TestCompositor::new();
    // Virtual primary on the left; the bound output tiles right of it.
    comp.state.add_output("left", None, 1280, 800);

    // One real output global: the client's `wl_output` resolves to it
    // server-side through its protocol handle.
    let dh = comp.display.handle();
    let right = Output::new(
        "right".to_owned(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Tuna Desktop".to_owned(),
            model: "Test".to_owned(),
        },
    );
    let mode = Mode {
        size: (1920, 1080).into(),
        refresh: 60_000,
    };
    right.change_current_state(
        Some(mode),
        None,
        Some(Scale::Integer(1)),
        Some((0, 0).into()),
    );
    right.set_preferred(mode);
    right.create_global::<State>(&dh);
    comp.state.add_output("right", Some(right), 1920, 1080);

    let (_conn, mut queue, mut client) = connect(&mut comp);
    let output = client.outputs.first().cloned().expect("one wl_output");
    attach_panel_on(&queue, &mut client, Some(&output));
    pump(&mut comp, &mut queue, &mut client, |_, c| {
        c.configured_size.is_some_and(|(w, h)| w > 0 && h > 0)
    });
    assert_eq!(
        client.configured_size,
        Some((1920, PANEL_HEIGHT)),
        "bound surface arranges at its own output width"
    );

    // The server bound the surface to the named output; layout places
    // the strip at that output's slice of the global space.
    pump(&mut comp, &mut queue, &mut client, |comp, _| {
        comp.state
            .panel_surfaces()
            .first()
            .is_some_and(|panel| panel.configured)
    });
    let panels = comp.state.panel_surfaces();
    assert_eq!(panels.len(), 1);
    assert_eq!(panels[0].output_name.as_deref(), Some("right"));
    let placed = tuna_compositor::layer::layer_layout(&comp.state);
    assert_eq!(placed.len(), 1);
    assert_eq!(
        placed[0].1,
        (1280, 0),
        "strip sits at the tiled second-output origin"
    );
}

/// The state report names the layer surface the pointer is on, so a
/// proof can tell a motion the compositor never delivered from one the
/// client dropped (#3083).
#[test]
fn the_pointer_focus_names_the_layer_surface_under_the_pointer() {
    use tuna_compositor::layer::pointer_focus_namespace;

    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let mut manager = comp.window_manager();
    let (_conn, mut queue, mut client) = connect(&mut comp);
    attach_panel(&queue, &mut client);
    pump(&mut comp, &mut queue, &mut client, |_, c| {
        c.configured_size.is_some_and(|(w, h)| w > 0 && h > 0)
    });
    for _ in 0..8 {
        pump(&mut comp, &mut queue, &mut client, |_, _| true);
    }
    assert_eq!(pointer_focus_namespace(&comp.state), None);

    manager.pointer_motion(&mut comp.state, (10.0, 5.0).into(), 1);
    assert_eq!(
        pointer_focus_namespace(&comp.state).as_deref(),
        Some(PANEL_NAMESPACE)
    );

    manager.pointer_motion(&mut comp.state, (10.0, 400.0).into(), 2);
    assert_eq!(pointer_focus_namespace(&comp.state), None);

    // A popup of the layer counts as the layer.
    pump(&mut comp, &mut queue, &mut client, |_, c| {
        c.xdg_base.is_some()
    });
    let (_popup, _xdg, menu) = open_menu(&mut comp, &mut queue, &mut client);
    // The configured rectangle counts once the client commits it.
    menu.commit();
    for _ in 0..8 {
        pump(&mut comp, &mut queue, &mut client, |_, _| true);
    }
    manager.pointer_motion(&mut comp.state, (900.0, 200.0).into(), 3);
    assert_eq!(
        pointer_focus_namespace(&comp.state).as_deref(),
        Some(PANEL_NAMESPACE)
    );
}

/// Attach a full-screen overlay surface of `namespace`.
fn attach_overlay(
    comp: &mut TestCompositor,
    queue: &mut EventQueue<Client>,
    client: &mut Client,
    namespace: &str,
    keyboard: ClientKeyboard,
) {
    let qh = queue.handle();
    let surface = client.compositor.as_ref().unwrap().create_surface(&qh, ());
    let layer_surface = client.layer_shell.as_ref().unwrap().get_layer_surface(
        &surface,
        None,
        ClientLayer::Overlay,
        namespace.to_owned(),
        &qh,
        (),
    );
    layer_surface.set_anchor(
        ClientAnchor::Top | ClientAnchor::Bottom | ClientAnchor::Left | ClientAnchor::Right,
    );
    layer_surface.set_exclusive_zone(-1);
    layer_surface.set_keyboard_interactivity(keyboard);
    client.configured_size = None;
    surface.commit();
    client.surface = Some(surface);
    client.layer_surface = Some(layer_surface);
    pump(comp, queue, client, |_, c| {
        c.configured_size.is_some_and(|(w, h)| w > 0 && h > 0)
    });
    for _ in 0..8 {
        pump(comp, queue, client, |_, _| true);
    }
}

/// ADR 0020: the share confirmation restarts its delay when covered, so
/// nothing that leaves it the keyboard may be drawn over it. A notification
/// banner, which any app can fill, stays under it though mapped later; a
/// later dialog that takes the keyboard goes over it, and the prompt
/// notices.
#[test]
fn only_what_takes_the_keyboard_covers_the_share_prompt() {
    use tuna_compositor::layer::exclusive_keyboard_layer;
    use tuna_compositor::layer::pointer_focus_namespace;
    use tuna_shell_control::{
        GTK_BANNERS_NAMESPACE, IBUS_CANDIDATES_NAMESPACE, OSK_NAMESPACE, SHARE_PROMPT_NAMESPACE,
    };

    let mut comp = TestCompositor::new();
    comp.state.set_output_size(1280, 800);
    let mut manager = comp.window_manager();
    let (_conn, mut queue, mut client) = connect(&mut comp);
    let mut attach = |comp: &mut TestCompositor, namespace: &str, keyboard| {
        attach_overlay(comp, &mut queue, &mut client, namespace, keyboard);
        (client.layer_surface.clone(), client.surface.clone())
    };
    let mut time = 0;
    let mut on_top = |comp: &mut TestCompositor| {
        time += 1;
        let at = (600.0 + f64::from(time), 400.0);
        manager.pointer_motion(&mut comp.state, at.into(), time);
        pointer_focus_namespace(&comp.state)
    };

    attach(&mut comp, "tuna-run-dialog", ClientKeyboard::Exclusive);
    attach(&mut comp, SHARE_PROMPT_NAMESPACE, ClientKeyboard::Exclusive);
    let prompt = exclusive_keyboard_layer(&comp.state);
    // A banner asks for the keyboard while hovered, focused or replied to.
    attach(&mut comp, GTK_BANNERS_NAMESPACE, ClientKeyboard::Exclusive);
    attach(&mut comp, "tuna-osd", ClientKeyboard::None);
    assert_eq!(on_top(&mut comp).as_deref(), Some(SHARE_PROMPT_NAMESPACE));
    assert_eq!(exclusive_keyboard_layer(&comp.state), prompt);

    let (polkit_layer, polkit) = attach(&mut comp, "tuna-polkit", ClientKeyboard::Exclusive);
    assert_eq!(on_top(&mut comp).as_deref(), Some("tuna-polkit"));

    // The prompt has lost the keyboard, so what types into the dialog
    // above it goes over that dialog.
    for typing in [OSK_NAMESPACE, IBUS_CANDIDATES_NAMESPACE] {
        attach(&mut comp, typing, ClientKeyboard::None);
        assert_eq!(on_top(&mut comp).as_deref(), Some(typing));
    }

    // And back under the prompt once it has the keyboard again.
    polkit_layer.unwrap().destroy();
    polkit.unwrap().destroy();
    for _ in 0..8 {
        pump(&mut comp, &mut queue, &mut client, |_, _| true);
    }
    assert_eq!(on_top(&mut comp).as_deref(), Some(SHARE_PROMPT_NAMESPACE));
    assert_eq!(exclusive_keyboard_layer(&comp.state), prompt);
}
