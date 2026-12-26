//! Task 3 hotplug window-migration tests.
//!
//! Removing an output migrates its windows onto a live one before the
//! inventory entry drops, so no window is lost on hotplug. Virtual
//! outputs stand in for hotplugged displays (no restart between
//! add/remove); one test goes through a real `wl_output` global to
//! prove clients see the removal live.
//!
//! Conventions follow `windows.rs`: socketpair clients, a bounded pump
//! budget, plain asserts, no sleeps. All code here is original.

use std::os::unix::net::UnixStream;

use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use tuna_compositor::windows::{TileSide, WindowLayout, WindowManager};
use tuna_compositor::{State, TestCompositor};
use wayland_client::{
    protocol::{
        wl_callback::WlCallback, wl_compositor::WlCompositor, wl_output::WlOutput,
        wl_registry::WlRegistry, wl_seat::WlSeat, wl_surface::WlSurface,
    },
    Connection, Dispatch, EventQueue, QueueHandle,
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel, xdg_wm_base::XdgWmBase,
};

const PUMP_ROUNDS: usize = 200;

/// One protocol client: bound globals plus every observation the
/// migration tests assert on (wl_output advertisements and removals
/// for the real-global test).
#[derive(Default)]
struct Client {
    compositor: Option<WlCompositor>,
    seat: Option<WlSeat>,
    xdg_base: Option<XdgWmBase>,
    surface: Option<WlSurface>,
    xdg_surface: Option<XdgSurface>,
    toplevel: Option<XdgToplevel>,
    /// Bound `wl_output` globals, in registry order.
    outputs: Vec<WlOutput>,
    /// Registry names advertised as `wl_output`.
    output_names: Vec<u32>,
    /// Registry names withdrawn via `global_remove`.
    removed_names: Vec<u32>,
    synced: bool,
    configured: bool,
}

impl Client {
    fn ready(&self) -> bool {
        self.compositor.is_some() && self.seat.is_some() && self.xdg_base.is_some()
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
        match event {
            wayland_client::protocol::wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_compositor" => {
                    state.compositor =
                        Some(registry.bind::<WlCompositor, _, _>(name, version.min(6), qh, ()));
                }
                "wl_seat" => {
                    state.seat = Some(registry.bind::<WlSeat, _, _>(name, version, qh, ()));
                }
                "xdg_wm_base" => {
                    state.xdg_base =
                        Some(registry.bind::<XdgWmBase, _, _>(name, version.min(7), qh, ()));
                }
                "wl_output" => {
                    state.output_names.push(name);
                    state.outputs.push(registry.bind::<WlOutput, _, _>(
                        name,
                        version.min(4),
                        qh,
                        (),
                    ));
                }
                _ => {}
            },
            wayland_client::protocol::wl_registry::Event::GlobalRemove { name } => {
                state.removed_names.push(name);
            }
            _ => {}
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
        _: &mut Self,
        base: &XdgWmBase,
        event: <XdgWmBase as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_protocols::xdg::shell::client::xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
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

impl Dispatch<XdgToplevel, ()> for Client {
    fn event(
        _: &mut Self,
        _: &XdgToplevel,
        _: <XdgToplevel as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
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
empty_dispatch!(WlSeat);
empty_dispatch!(WlOutput);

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

/// Connect one client and bind globals (compositor, seat, xdg shell,
/// plus any advertised `wl_output`s).
fn connect(comp: &mut TestCompositor) -> (Connection, EventQueue<Client>, Client) {
    let (server_stream, client_stream) = UnixStream::pair().unwrap();
    comp.add_client(server_stream);
    let conn = Connection::from_socket(client_stream).unwrap();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut client = Client::default();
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
    // surface, so waiting for it now would deadlock.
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

/// Two mapped windows ("alpha" from client A, "beta" from client B) on
/// two virtual outputs: "left" 1280x800 at (0,0, primary) and "right"
/// 1920x1080 at (1280,0). Geometry: alpha at (0,0), beta cascaded to
/// (32,32), both 800x600 floating.
struct Fixture {
    comp: TestCompositor,
    manager: WindowManager,
    _conn_a: Connection,
    _queue_a: EventQueue<Client>,
    _client_a: Client,
    _conn_b: Connection,
    _queue_b: EventQueue<Client>,
    _client_b: Client,
    id_a: u64,
    id_b: u64,
}

fn two_windows_dual() -> Fixture {
    let mut comp = TestCompositor::new();
    comp.state.add_output("left", None, 1280, 800);
    comp.state.add_output("right", None, 1920, 1080);
    // The manager first: its seat capabilities must exist before any
    // client request arrives, mirroring `Runtime::launch`.
    let mut manager = comp.window_manager();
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
        _conn_a: conn_a,
        _queue_a: queue_a,
        _client_a: client_a,
        _conn_b: conn_b,
        _queue_b: queue_b,
        _client_b: client_b,
        id_a,
        id_b,
    }
}

/// Unplug `name` as the runtime does: snapshot the layout, drop the
/// inventory entry, then re-home the windows against the old layout.
/// `None` when no such output was registered.
fn unplug(manager: &mut WindowManager, state: &mut State, name: &str) -> Option<usize> {
    let before = state.output_slices();
    state
        .remove_output(name)
        .then(|| manager.relocate_for_monitors_changed(state, &before))
}

/// Plug `name` (back) in at `width`x`height` to the right of the row,
/// re-homing the windows as the runtime does.
fn replug(manager: &mut WindowManager, state: &mut State, name: &str, width: i32, height: i32) {
    let before = state.output_slices();
    state.add_output(name, None, width, height);
    manager.relocate_for_monitors_changed(state, &before);
}

/// Right slice bounds: location (1280,0), size 1920x1080.
fn assert_inside_right(geo: smithay::utils::Rectangle<i32, smithay::utils::Logical>) {
    assert!(
        geo.loc.x >= 1280 && geo.loc.x + geo.size.w <= 1280 + 1920,
        "window x-range inside the right slice, got {geo:?}"
    );
    assert!(
        geo.loc.y >= 0 && geo.loc.y + geo.size.h <= 1080,
        "window y-range inside the right slice, got {geo:?}"
    );
}

#[test]
fn removed_output_shifts_floating_windows_into_survivor() {
    let mut f = two_windows_dual();
    assert_eq!(
        f.manager.window_layout(f.id_a),
        Some(WindowLayout::Floating)
    );
    // Park beta on the right slice; alpha stays on the removed slice.
    let beta_placed = f.manager.geometry(f.id_b).unwrap();
    assert!(f.manager.move_window(f.id_b, 1280, 0));
    let beta_before = f.manager.geometry(f.id_b).unwrap();
    assert_eq!(
        beta_before.loc,
        beta_placed.loc + smithay::utils::Point::from((1280, 0))
    );
    let focus_before = f.manager.model().focused();
    let ws_a = f.manager.model().window(f.id_a).unwrap().workspace;
    let ws_b = f.manager.model().window(f.id_b).unwrap().workspace;

    // Alpha 240 of the 480 and 100 of the 200 free pixels into "left".
    let alpha_placed = f.manager.geometry(f.id_a).unwrap();
    assert!(f
        .manager
        .move_window(f.id_a, 240 - alpha_placed.loc.x, 100 - alpha_placed.loc.y));
    let alpha_before = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((alpha_before.size.w, alpha_before.size.h), (800, 600));
    // Drop the entry, then re-home against the layout before it.
    let moved = unplug(&mut f.manager, &mut f.comp.state, "left");
    assert_eq!(moved, Some(1), "only alpha sat on the removed output");

    // No window is lost: both stay in the model with focus and
    // workspace membership untouched.
    assert_eq!(f.manager.model().windows().count(), 2);
    assert_eq!(f.manager.model().focused(), focus_before);
    assert_eq!(f.manager.model().window(f.id_a).unwrap().workspace, ws_a);
    assert_eq!(f.manager.model().window(f.id_b).unwrap().workspace, ws_b);

    // Alpha keeps its relative place in the free space of the survivor
    // (Mutter's move_rect_between_rects): halfway across the 1120 and
    // 480 free pixels of "right"; beta is byte-identical.
    let alpha = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((alpha.loc.x, alpha.loc.y), (1280 + 560, 240));
    assert_eq!(alpha.size, alpha_before.size);
    assert_inside_right(alpha);
    assert_eq!(f.manager.geometry(f.id_b).unwrap(), beta_before);
    assert_inside_right(f.manager.geometry(f.id_b).unwrap());
}

#[test]
fn non_primary_removal_moves_a_window_maximized_there_to_the_survivor() {
    let mut f = two_windows_dual();
    // The second output is primary; alpha sits on the first and
    // maximizes on its own monitor there, as mutter does
    // (`meta_window_get_work_area_current_monitor`).
    assert!(f.comp.state.set_primary("right"));
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, true));
    let maxed = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((maxed.loc.x, maxed.loc.y), (0, 32));
    assert_eq!((maxed.size.w, maxed.size.h), (1280, 768));
    // Beta parks on the survivor so the floating path moves nothing.
    assert!(f.manager.move_window(f.id_b, 1280, 0));

    // Alpha's unmaximized rectangle follows to the survivor; the
    // maximized geometry waits for the failover step, then fills the
    // survivor's work area.
    let moved = unplug(&mut f.manager, &mut f.comp.state, "left");
    assert_eq!(moved, Some(1), "the restore rectangle follows");
    assert_eq!(f.manager.model().windows().count(), 2);
    assert_eq!(
        f.manager.window_layout(f.id_a),
        Some(WindowLayout::Maximized)
    );
    assert_eq!(f.manager.reapply_derived_layouts(&mut f.comp.state), 1);
    let survivor = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((survivor.loc.x, survivor.loc.y), (1280, 32));
    assert_eq!((survivor.size.w, survivor.size.h), (1920, 1048));
}

#[test]
fn primary_removal_reapplies_maximized_against_new_primary() {
    let mut f = two_windows_dual();
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, true));
    let maxed = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((maxed.size.w, maxed.size.h), (1280, 768));
    // Beta parks on the survivor so the floating path moves nothing.
    assert!(f.manager.move_window(f.id_b, 1280, 0));

    // Relocation alone must NOT re-apply the maximized geometry: that
    // waits for the failover step. Only the restore rectangle moves.
    let moved = unplug(&mut f.manager, &mut f.comp.state, "left");
    assert_eq!(moved, Some(1), "maximized windows wait for failover");
    // Stale without the re-apply step: still the dead primary's area.
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), maxed);

    let applied = f.manager.reapply_derived_layouts(&mut f.comp.state);
    assert_eq!(applied, 1, "maximized window re-resolved");
    let maxed_new = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((maxed_new.size.w, maxed_new.size.h), (1920, 1048));
    assert_eq!(f.manager.model().windows().count(), 2);
}

/// A new mode resizes an output in place (GNOME Settings' resolution
/// change): maximized windows re-fit the new size, as the DRM backend
/// re-applies derived layouts when an output's size changes.
#[test]
fn mode_change_refits_maximized_to_the_new_size() {
    let mut f = two_windows_dual();
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, true));
    let maxed = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((maxed.size.w, maxed.size.h), (1280, 768));

    f.comp.state.add_output("left", None, 800, 600);
    // Stale until re-applied: still the old mode's work area.
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), maxed);

    let applied = f.manager.reapply_derived_layouts(&mut f.comp.state);
    assert_eq!(applied, 1, "maximized window re-resolved");
    let refit = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((refit.size.w, refit.size.h), (800, 568));
}

#[test]
fn migrate_unknown_output_moves_nothing() {
    let mut f = two_windows_dual();
    let geo_a = f.manager.geometry(f.id_a).unwrap();
    let geo_b = f.manager.geometry(f.id_b).unwrap();

    assert_eq!(unplug(&mut f.manager, &mut f.comp.state, "nope"), None);

    // The inventory and every window are untouched.
    assert_eq!(f.manager.model().windows().count(), 2);
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), geo_a);
    assert_eq!(f.manager.geometry(f.id_b).unwrap(), geo_b);
    assert!(f.comp.state.set_primary("left"));
    assert!(f.comp.state.set_primary("right"));
}

#[test]
fn migrate_last_output_moves_nothing_and_drops_entry() {
    let mut comp = TestCompositor::new();
    comp.state.add_output("only", None, 800, 600);
    let mut manager = comp.window_manager();
    let (conn_a, mut queue_a, mut client_a) = connect(&mut comp);
    map_toplevel(&mut comp, &conn_a, &mut queue_a, &mut client_a, "solo");
    manager.reconcile(&mut comp.state);
    sync_client(&mut comp, &conn_a, &mut queue_a, &mut client_a);
    assert_eq!(manager.model().windows().count(), 1);

    // No survivor exists, so migration moves nothing — and dropping the
    // last entry still succeeds.
    assert_eq!(unplug(&mut manager, &mut comp.state, "only"), Some(0));
    assert!(
        comp.state.output_infos().is_empty(),
        "last entry drops cleanly"
    );
    // Windows are never dropped by output removal, only repositioned.
    assert_eq!(manager.model().windows().count(), 1);
}

/// Mutter's `meta_window_update_for_monitors_changed`: a window waits on
/// the primary while its monitor is unplugged and returns to it, in the
/// same relative place, when it is plugged back in.
#[test]
fn hotplug_remove_and_readd_returns_windows_to_their_output() {
    let mut f = two_windows_dual();
    // Beta rides the hotplugged output, at (1312, 32); removing it must
    // carry beta to the survivor with no session restart.
    let placed = f.manager.geometry(f.id_b).unwrap();
    assert!(f
        .manager
        .move_window(f.id_b, 1312 - placed.loc.x, 32 - placed.loc.y));
    let focus_before = f.manager.model().focused();
    let geo_a = f.manager.geometry(f.id_a).unwrap();
    assert_eq!(unplug(&mut f.manager, &mut f.comp.state, "right"), Some(1));

    let infos = f.comp.state.output_infos();
    assert_eq!(infos.len(), 1, "removal shrinks the inventory live");
    assert_eq!(infos[0].name, "left");
    assert_eq!(f.manager.model().windows().count(), 2);
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), geo_a);
    // move_rect_between_rects: (1312, 32) is 32/1120 and 32/480 into the
    // free space of the 1920x1080 output, so 13 and 13 of the 480x200
    // left over on the 1280x800 one. Beta was wholly below the 32px panel,
    // so the constraints keep it there (constrain_fully_onscreen): y 32.
    let waiting = f.manager.geometry(f.id_b).unwrap();
    assert_eq!((waiting.loc.x, waiting.loc.y), (13, 32));
    assert_eq!((waiting.size.w, waiting.size.h), (800, 600));
    assert_eq!(f.manager.preferred_output(f.id_b), Some("right"));

    // Plugged back in: the inventory grows back and beta goes home.
    replug(&mut f.manager, &mut f.comp.state, "right", 1920, 1080);
    let infos = f.comp.state.output_infos();
    assert_eq!(infos.len(), 2, "re-add restores the inventory live");
    let right = infos.iter().find(|info| info.name == "right").unwrap();
    assert_eq!((right.width, right.height), (1920, 1080));
    assert!(!right.primary, "re-added entry does not steal primary");

    assert_eq!(f.manager.model().windows().count(), 2);
    assert_eq!(f.manager.model().focused(), focus_before);
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), geo_a);
    let home = f.manager.geometry(f.id_b).unwrap();
    assert_inside_right(home);
    // From where the unplug would have put it unconstrained, (13, 13):
    // 13/480 and 13/200 of the free space again, truncated as Mutter's
    // integer conversion does, is (1310, 31), and the panel constraint
    // takes it to y 32. From (13, 32) it would land at y 76.
    assert_eq!((home.loc.x, home.loc.y), (1280 + 30, 32));
}

/// An output moving in the layout (GNOME Settings' arrangement or a
/// stored configuration) carries its windows along.
#[test]
fn moved_output_carries_its_windows() {
    let mut f = two_windows_dual();
    assert!(f.manager.move_window(f.id_b, 1280, 0));
    let geo_a = f.manager.geometry(f.id_a).unwrap();
    let geo_b = f.manager.geometry(f.id_b).unwrap();
    let before = f.comp.state.output_slices();
    // Right goes to the left of the primary.
    f.comp.state.set_output_location("right", (-1920, 0));
    assert_eq!(
        f.manager
            .relocate_for_monitors_changed(&f.comp.state, &before),
        1
    );
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), geo_a);
    let moved = f.manager.geometry(f.id_b).unwrap();
    assert_eq!(
        moved.loc,
        geo_b.loc - smithay::utils::Point::from((3200, 0))
    );
    assert_eq!(moved.size, geo_b.size);
}

/// The hotplug storm's arrangement step (#203): three 1024x768 outputs in
/// a row, then GNOME Settings scales the middle one to 768x576 and moves
/// it to the end, its neighbour taking its place. Each window follows its
/// own output (`move_rect_between_rects`) and the next tick's workarea
/// pass leaves it there: it must not clamp a re-homed window into
/// whichever output held its new place in the old layout.
#[test]
fn rearranged_and_scaled_outputs_carry_their_windows_past_the_next_tick() {
    let mut comp = TestCompositor::new();
    for name in ["Virtual-2", "Virtual-3", "Virtual-4"] {
        comp.state.add_output(name, None, 1024, 768);
    }
    let mut manager = comp.window_manager();
    let (conn_b, mut queue_b, mut client_b) = connect(&mut comp);
    map_toplevel(&mut comp, &conn_b, &mut queue_b, &mut client_b, "B");
    let (conn_c, mut queue_c, mut client_c) = connect(&mut comp);
    map_toplevel(&mut comp, &conn_c, &mut queue_c, &mut client_c, "C");
    manager.reconcile(&mut comp.state);
    sync_client(&mut comp, &conn_b, &mut queue_b, &mut client_b);
    sync_client(&mut comp, &conn_c, &mut queue_c, &mut client_c);
    let id = |manager: &WindowManager, title: &str| {
        manager
            .model()
            .windows()
            .find(|w| w.title == title)
            .unwrap()
            .id
    };
    let (id_b, id_c) = (id(&manager, "B"), id(&manager, "C"));
    // B centred-ish on Virtual-3 and C on Virtual-4, as the storm's GTK
    // clients are placed: 272 of 544 and 240 of 448 free pixels in.
    for (window, x) in [(id_b, 1024 + 272), (id_c, 2048 + 272)] {
        assert!(manager.resize_window(window, 480, 320));
        let geo = manager.geometry(window).unwrap();
        assert!(manager.move_window(window, x - geo.loc.x, 240 - geo.loc.y));
    }
    manager.reconcile(&mut comp.state);
    assert_eq!(
        manager.geometry(id_b).unwrap(),
        smithay::utils::Rectangle::new((1296, 240).into(), (480, 320).into())
    );

    // ApplyMonitorsConfig: Virtual-2, then Virtual-4, then Virtual-3 at
    // scale 4/3.
    let before = comp.state.output_slices();
    comp.state.add_output("Virtual-3", None, 768, 576);
    comp.state.set_output_location("Virtual-3", (2048, 0));
    comp.state.set_output_location("Virtual-4", (1024, 0));
    assert_eq!(
        manager.relocate_for_monitors_changed(&comp.state, &before),
        2
    );
    // B: 272/544 and 240/448 of the free space of 768x576 at (2048,0);
    // C: the same place on Virtual-4, now at (1024,0).
    let b = smithay::utils::Rectangle::new((2048 + 144, 137).into(), (480, 320).into());
    let c = smithay::utils::Rectangle::new((1024 + 272, 240).into(), (480, 320).into());
    assert_eq!(manager.geometry(id_b).unwrap(), b);
    assert_eq!(manager.geometry(id_c).unwrap(), c);
    assert_eq!(manager.preferred_output(id_b), Some("Virtual-3"));
    assert_eq!(manager.preferred_output(id_c), Some("Virtual-4"));

    // The next tick sees the new workareas and keeps both where they are.
    manager.reconcile(&mut comp.state);
    assert_eq!(manager.geometry(id_b).unwrap(), b, "B stays on Virtual-3");
    assert_eq!(manager.geometry(id_c).unwrap(), c, "C stays on Virtual-4");
}

/// A window just below the panel on an output that shrinks keeps its
/// relative place, but never ends under the panel strip: Mutter's move
/// between monitors runs the constraints (`constrain_fully_onscreen`).
#[test]
fn scaled_output_keeps_a_rehomed_window_below_the_panel() {
    let mut f = two_windows_dual();
    let geo = f.manager.geometry(f.id_a).unwrap();
    // 800x600 at (0, 40) on the 1280x800 "left": 40 of the 200 free
    // pixels down, wholly inside the workarea below the 32px panel.
    assert!(f.manager.move_window(f.id_a, -geo.loc.x, 40 - geo.loc.y));
    assert!(f.manager.move_window(f.id_b, 1280, 0));
    let before = f.comp.state.output_slices();
    // Scale 1.25: "left" is 1024x640 logical, "right" follows it.
    f.comp.state.add_output("left", None, 1024, 640);
    f.comp.state.set_output_location("right", (1024, 0));
    f.manager
        .relocate_for_monitors_changed(&f.comp.state, &before);
    // move_rect_between_rects alone: 40/200 of 40 free pixels, y=8.
    let alpha = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((alpha.loc.x, alpha.loc.y), (0, 32));
    assert_eq!((alpha.size.w, alpha.size.h), (800, 600));
    f.manager.reconcile(&mut f.comp.state);
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), alpha);
}

/// Scale "left" to `width`x`height` logical as the runtime does, "right"
/// following it.
fn scale_left(f: &mut Fixture, width: i32, height: i32) {
    let before = f.comp.state.output_slices();
    f.comp.state.add_output("left", None, width, height);
    f.comp.state.set_output_location("right", (width, 0));
    f.manager
        .relocate_for_monitors_changed(&f.comp.state, &before);
    f.manager.reconcile(&mut f.comp.state);
}

/// Alpha as System Monitor floated in run 51628235206: 800x720 at
/// (240, 56) on the 1280x800 "left", beta out of the way on "right".
fn tall_window() -> Fixture {
    let mut f = two_windows_dual();
    assert!(f.manager.resize_window(f.id_a, 800, 720));
    let geo = f.manager.geometry(f.id_a).unwrap();
    assert!(f
        .manager
        .move_window(f.id_a, 240 - geo.loc.x, 56 - geo.loc.y));
    assert!(f.manager.move_window(f.id_b, 1280, 0));
    f
}

/// Run 51881180048, `01586-guest-desktop-state.json`: Logs, 1200x600, was
/// centred at (-88, 32) on the 1024x640 output, its category list off
/// screen. Mutter's monitors-changed move also resizes, so a window that was
/// wholly visible shrinks to the workarea, and gets its width back after.
#[test]
fn scaled_output_shrinks_a_window_too_wide_for_it_and_restores_it() {
    let mut f = two_windows_dual();
    assert!(f.manager.resize_window(f.id_a, 1200, 600));
    let geo = f.manager.geometry(f.id_a).unwrap();
    assert!(f
        .manager
        .move_window(f.id_a, 40 - geo.loc.x, 116 - geo.loc.y));
    assert!(f.manager.move_window(f.id_b, 1280, 0));
    scale_left(&mut f, 1024, 640);
    let alpha = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((alpha.loc.x, alpha.loc.y), (0, 32));
    assert_eq!((alpha.size.w, alpha.size.h), (1024, 600));
    scale_left(&mut f, 1280, 800);
    let alpha = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((alpha.size.w, alpha.size.h), (1200, 600));
    assert_eq!(alpha.loc.x, 40);
}

/// Alpha's client declares a minimum size.
fn set_min_size(f: &mut Fixture, width: i32, height: i32) {
    let toplevel = f._client_a.toplevel.as_ref().unwrap();
    toplevel.set_min_size(width, height);
    f._client_a.surface.as_ref().unwrap().commit();
    sync_client(&mut f.comp, &f._conn_a, &mut f._queue_a, &mut f._client_a);
}

/// Run 51628235206, `01292-guest-desktop-state.json`: an 800x720 window
/// at (240, 56) on a 1280x800 output scaled to 1024x640 was centred at
/// (112, -28), its header bar above the output. A client that cannot shrink
/// into the workarea keeps its size and its title bar.
#[test]
fn scaled_output_keeps_the_title_bar_of_a_window_too_tall_for_it() {
    let mut f = tall_window();
    set_min_size(&mut f, 800, 720);
    scale_left(&mut f, 1024, 640);
    let alpha = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((alpha.loc.x, alpha.loc.y), (112, 32));
    assert_eq!((alpha.size.w, alpha.size.h), (800, 720));
}

/// The window the first scale change clamped is taller than its workarea,
/// so never wholly visible again; the next change still keeps its header.
#[test]
fn a_second_scale_change_keeps_the_title_bar_on_screen() {
    let mut f = tall_window();
    set_min_size(&mut f, 800, 720);
    scale_left(&mut f, 1024, 640);
    scale_left(&mut f, 853, 533);
    let alpha = f.manager.geometry(f.id_a).unwrap();
    assert_eq!(alpha.loc.y, 32);
    assert!(
        alpha.loc.x >= 0 && alpha.loc.x + alpha.size.w <= 853,
        "still horizontally inside, got {alpha:?}"
    );
    assert_eq!((alpha.size.w, alpha.size.h), (800, 720));
}

/// The restore rectangle of a maximized window follows the same rule
/// across two changes.
#[test]
fn two_scale_changes_keep_a_maximized_windows_restored_title_bar_on_screen() {
    let mut f = tall_window();
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, true));
    scale_left(&mut f, 1024, 640);
    scale_left(&mut f, 853, 533);
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, false));
    let alpha = f.manager.geometry(f.id_a).unwrap();
    assert_eq!((alpha.size.w, alpha.size.h), (800, 720));
    assert_eq!(alpha.loc.y, 32);
}

/// A window larger than the output it lands on keeps its centre's
/// relative place (the second branch of `move_rect_between_rects`).
#[test]
fn window_larger_than_the_survivor_keeps_its_centre_relative() {
    let mut f = two_windows_dual();
    // 1600x1000 at (1600, 40) on the 1920x1080 output: its centre is
    // 1120/1920 and 540/1080 in, and it does not fit the 1280x800 one.
    assert!(f.manager.resize_window(f.id_b, 1600, 1000));
    let geo = f.manager.geometry(f.id_b).unwrap();
    assert!(f
        .manager
        .move_window(f.id_b, 1600 - geo.loc.x, 40 - geo.loc.y));
    let geo = f.manager.geometry(f.id_b).unwrap();
    assert_eq!(
        (geo.loc.x, geo.loc.y, geo.size.w, geo.size.h),
        (1600, 40, 1600, 1000)
    );
    assert_eq!(unplug(&mut f.manager, &mut f.comp.state, "right"), Some(1));
    let moved = f.manager.geometry(f.id_b).unwrap();
    // The centre lands 1120/1920 of 1280 (746) and 540/1080 of 800
    // (400) into the survivor.
    assert_eq!((moved.loc.x, moved.loc.y), (746 - 800, 400 - 500));
    assert_eq!(moved.size, geo.size);
}

/// Every connector unplugged in one hotplug, as the runtime's output
/// sync handles it: the layout before, every entry dropped, windows
/// re-homed once and derived layouts re-applied.
fn unplug_all(manager: &mut WindowManager, state: &mut State) {
    let before = state.output_slices();
    for (name, _) in &before {
        assert!(state.remove_output(name));
    }
    manager.relocate_for_monitors_changed(state, &before);
    manager.reapply_derived_layouts(state);
}

/// Outputs `(name, x, width, height)` plugged back in one hotplug, the
/// first primary, as the runtime's output sync does.
fn replug_all(manager: &mut WindowManager, state: &mut State, outputs: &[(&str, i32, i32, i32)]) {
    let before = state.output_slices();
    for (name, x, width, height) in outputs {
        state.add_output(name, None, *width, *height);
        state.set_output_location(name, (*x, 0));
    }
    assert!(state.set_primary(outputs[0].0));
    manager.relocate_for_monitors_changed(state, &before);
    manager.reapply_derived_layouts(state);
}

/// Mutter's `meta_window_update_for_monitors_changed` with no logical
/// monitor left does nothing destructive: floating, maximized and tiled
/// windows keep their geometry, layout and monitor while every output is
/// unplugged (never 0x0), and each is back on its output with the same
/// geometry once the outputs return.
#[test]
fn all_outputs_unplugged_then_replugged_restores_every_window() {
    let mut comp = TestCompositor::new();
    comp.state.add_output("left", None, 1280, 800);
    comp.state.add_output("right", None, 1920, 1080);
    let mut manager = comp.window_manager();
    let mut clients = Vec::new();
    for title in ["floating-left", "floating-right", "maximized", "tiled"] {
        let (conn, mut queue, mut client) = connect(&mut comp);
        map_toplevel(&mut comp, &conn, &mut queue, &mut client, title);
        clients.push((conn, queue, client));
    }
    manager.reconcile(&mut comp.state);
    for (conn, queue, client) in &mut clients {
        sync_client(&mut comp, conn, queue, client);
    }
    let id = |manager: &WindowManager, title: &str| {
        manager
            .model()
            .windows()
            .find(|w| w.title == title)
            .unwrap()
            .id
    };
    let ids = [
        id(&manager, "floating-left"),
        id(&manager, "floating-right"),
        id(&manager, "maximized"),
        id(&manager, "tiled"),
    ];
    // Floating on the primary at (40, 60), on the second output at
    // (1480, 100); one maximized and one tiled on the primary.
    for (window, (x, y)) in [(ids[0], (40, 60)), (ids[1], (1480, 100))] {
        let geo = manager.geometry(window).unwrap();
        assert!(manager.move_window(window, x - geo.loc.x, y - geo.loc.y));
    }
    let floating_maximized = manager.geometry(ids[2]).unwrap();
    assert!(manager.set_maximized(&mut comp.state, ids[2], true));
    assert!(manager.set_tiled(&mut comp.state, ids[3], TileSide::Right));
    manager.reconcile(&mut comp.state);
    let layouts = [
        WindowLayout::Floating,
        WindowLayout::Floating,
        WindowLayout::Maximized,
        WindowLayout::Tiled(TileSide::Right),
    ];
    // The output each window is on, which it keeps while unplugged.
    let homes = ["left", "right", "left", "left"];
    let before: Vec<_> = ids
        .iter()
        .map(|&window| manager.geometry(window).unwrap())
        .collect();
    assert_eq!(
        before[2],
        smithay::utils::Rectangle::new((0, 32).into(), (1280, 768).into())
    );
    assert_eq!(
        before[3],
        smithay::utils::Rectangle::new((640, 32).into(), (640, 768).into())
    );
    let assert_kept = |manager: &WindowManager, when: &str| {
        for (index, &window) in ids.iter().enumerate() {
            let geo = manager.geometry(window).unwrap();
            assert!(
                geo.size.w > 0 && geo.size.h > 0,
                "{when}: window {index} is {geo:?}"
            );
            assert_eq!(geo, before[index], "{when}: window {index} geometry");
            assert_eq!(
                manager.window_layout(window),
                Some(layouts[index]),
                "{when}: window {index} layout"
            );
            assert_eq!(
                manager.preferred_output(window),
                Some(homes[index]),
                "{when}: window {index} output"
            );
        }
        assert_eq!(
            manager.model().windows().count(),
            4,
            "{when}: no window lost"
        );
    };

    unplug_all(&mut manager, &mut comp.state);
    assert!(comp.state.output_slices().is_empty());
    assert_kept(&manager, "unplugged");
    // The next tick's workarea pass keeps them too.
    manager.reconcile(&mut comp.state);
    assert_kept(&manager, "unplugged, next tick");

    replug_all(
        &mut manager,
        &mut comp.state,
        &[("left", 0, 1280, 800), ("right", 1280, 1920, 1080)],
    );
    assert_kept(&manager, "replugged");
    manager.reconcile(&mut comp.state);
    assert_kept(&manager, "replugged, next tick");
    // The maximized window still unmaximizes to where it was floating.
    assert!(manager.set_maximized(&mut comp.state, ids[2], false));
    assert_eq!(manager.geometry(ids[2]).unwrap(), floating_maximized);
}

/// Outputs returning in another arrangement after a full unplug: each
/// floating window goes home to its own output
/// (`meta_window_find_monitor_from_id`: the preferred monitor) from the
/// one it was on when the last output went away, keeping its relative
/// place (`meta_window_move_between_rects`).
#[test]
fn outputs_returning_rearranged_after_a_full_unplug_take_their_windows_home() {
    let mut f = two_windows_dual();
    for (window, (x, y)) in [(f.id_a, (100, 60)), (f.id_b, (1280 + 300, 90))] {
        let geo = f.manager.geometry(window).unwrap();
        assert!(f.manager.move_window(window, x - geo.loc.x, y - geo.loc.y));
    }
    unplug_all(&mut f.manager, &mut f.comp.state);
    // "right" comes back first and primary, "left" after it.
    replug_all(
        &mut f.manager,
        &mut f.comp.state,
        &[("right", 0, 1920, 1080), ("left", 1920, 1280, 800)],
    );
    let alpha = f.manager.geometry(f.id_a).unwrap();
    let beta = f.manager.geometry(f.id_b).unwrap();
    assert_eq!(
        (alpha.loc.x, alpha.loc.y),
        (1920 + 100, 60),
        "alpha back on left"
    );
    assert_eq!((beta.loc.x, beta.loc.y), (300, 90), "beta back on right");
    assert_eq!((alpha.size.w, alpha.size.h), (800, 600));
    assert_eq!(f.manager.preferred_output(f.id_a), Some("left"));
    assert_eq!(f.manager.preferred_output(f.id_b), Some("right"));
}

/// A window maximized while no output is connected keeps its geometry
/// (there is no work area to fill) and fills the work area once an
/// output returns.
#[test]
fn maximizing_without_outputs_waits_for_an_output() {
    let mut f = two_windows_dual();
    let floating = f.manager.geometry(f.id_a).unwrap();
    unplug_all(&mut f.manager, &mut f.comp.state);
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, true));
    assert_eq!(
        f.manager.window_layout(f.id_a),
        Some(WindowLayout::Maximized)
    );
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), floating);
    replug_all(
        &mut f.manager,
        &mut f.comp.state,
        &[("left", 0, 1280, 800), ("right", 1280, 1920, 1080)],
    );
    assert_eq!(
        f.manager.geometry(f.id_a).unwrap(),
        smithay::utils::Rectangle::new((0, 32).into(), (1280, 768).into())
    );
    assert!(f.manager.set_maximized(&mut f.comp.state, f.id_a, false));
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), floating);
}

#[test]
fn real_output_global_removal_reaches_clients() {
    let mut comp = TestCompositor::new();
    // A real protocol output, mirroring `Runtime::launch`: Output plus
    // a registry global tracked in the inventory.
    let output = Output::new(
        "hot-0".to_owned(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Tuna Desktop".to_owned(),
            model: "Test".to_owned(),
        },
    );
    let mode = Mode {
        size: (1280, 800).into(),
        refresh: 60_000,
    };
    output.change_current_state(
        Some(mode),
        None,
        Some(Scale::Integer(1)),
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
    let global = output.create_global::<State>(&comp.display.handle());
    comp.state.add_output("hot-0", Some(output), 1280, 800);
    comp.state.note_output_global("hot-0", global);

    // The client binds the advertised wl_output global.
    let (conn, mut queue, mut client) = connect(&mut comp);
    assert_eq!(
        client.output_names.len(),
        1,
        "client sees the hotplugged wl_output"
    );
    let advertised = client.output_names[0];
    // Barrier first: the bind above must reach the server before the
    // global goes away, or it races the removal and the server kills
    // the client (see `DisplayHandle::remove_global` docs — disable,
    // wait, then remove).
    sync_client(&mut comp, &conn, &mut queue, &mut client);

    // Removal un-advertises the global: the bound client observes the
    // withdrawal live, with no restart.
    assert!(comp.state.remove_output("hot-0"));
    pump(&mut comp, &mut queue, &mut client, |c| {
        c.removed_names.contains(&advertised)
    });
    assert!(
        client.removed_names.contains(&advertised),
        "client saw global_remove for the hotplugged output"
    );
    assert!(
        comp.state.output_infos().is_empty(),
        "real entry drops from the inventory"
    );
}

/// A real hotplugged output: a protocol `Output` with its registry
/// global, registered in the inventory as `Runtime` does.
fn plug_real_output(comp: &mut TestCompositor, name: &str) {
    plug_real_output_sized(comp, name, 1280, 800);
}

/// [`plug_real_output`] at `width`x`height`, right of the row.
fn plug_real_output_sized(comp: &mut TestCompositor, name: &str, width: i32, height: i32) {
    let output = Output::new(
        name.to_owned(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Tuna Desktop".to_owned(),
            model: "Test".to_owned(),
        },
    );
    let mode = Mode {
        size: (width, height).into(),
        refresh: 60_000,
    };
    output.change_current_state(Some(mode), None, Some(Scale::Integer(1)), None);
    output.set_preferred(mode);
    let global = output.create_global::<State>(&comp.display.handle());
    comp.state.add_output(name, Some(output), width, height);
    comp.state.note_output_global(name, global);
}

/// The runtime's reaction to an output change (`sync_drm_outputs`): re-home
/// the floating windows against the layout before it, then re-resolve
/// the derived layouts.
fn outputs_changed(
    manager: &mut WindowManager,
    state: &mut State,
    before: &[(
        String,
        smithay::utils::Rectangle<i32, smithay::utils::Logical>,
    )],
) {
    manager.relocate_for_monitors_changed(state, before);
    manager.reapply_derived_layouts(state);
}

/// Two real outputs, the VM lane's: "Virtual-1" 1280x800 (primary) and
/// "Virtual-2" 1024x768 right of it; one client bound to both with one
/// mapped toplevel.
fn real_dual_with_window() -> (
    TestCompositor,
    WindowManager,
    Connection,
    EventQueue<Client>,
    Client,
    u64,
) {
    let mut comp = TestCompositor::new();
    plug_real_output_sized(&mut comp, "Virtual-1", 1280, 800);
    plug_real_output_sized(&mut comp, "Virtual-2", 1024, 768);
    let mut manager = comp.window_manager();
    let (conn, mut queue, mut client) = connect(&mut comp);
    assert_eq!(client.outputs.len(), 2, "the client binds both outputs");
    map_toplevel(&mut comp, &conn, &mut queue, &mut client, "placed");
    manager.reconcile(&mut comp.state);
    sync_client(&mut comp, &conn, &mut queue, &mut client);
    let id = manager.model().windows().next().unwrap().id;
    (comp, manager, conn, queue, client, id)
}

/// GTK's `fullscreen_on_monitor` (`xdg_toplevel.set_fullscreen` with a
/// wl_output) covers that output, not the primary, as Mutter moves the
/// window to the monitor first; the window keeps it across an unplug
/// (the remaining output) and a replug (back on the one it asked for).
#[test]
fn fullscreen_request_covers_the_named_output() {
    let (mut comp, mut manager, conn, mut queue, mut client, id) = real_dual_with_window();
    let second = smithay::utils::Rectangle::new((1280, 0).into(), (1024, 768).into());
    let primary = smithay::utils::Rectangle::new((0, 0).into(), (1280, 800).into());
    assert!(
        primary.contains_rect(manager.geometry(id).unwrap()),
        "the window maps on the primary output"
    );

    let named = client.outputs[1].clone();
    client
        .toplevel
        .as_ref()
        .unwrap()
        .set_fullscreen(Some(&named));
    sync_client(&mut comp, &conn, &mut queue, &mut client);
    manager.reconcile(&mut comp.state);
    assert_eq!(manager.window_layout(id), Some(WindowLayout::Fullscreen));
    assert_eq!(manager.geometry(id).unwrap(), second);
    assert_eq!(manager.preferred_output(id), Some("Virtual-2"));

    // Unplugged: the fullscreen window survives on the remaining output.
    let before = comp.state.output_slices();
    assert!(comp.state.remove_output("Virtual-2"));
    outputs_changed(&mut manager, &mut comp.state, &before);
    assert_eq!(manager.window_layout(id), Some(WindowLayout::Fullscreen));
    assert_eq!(manager.geometry(id).unwrap(), primary);

    // Plugged back: it returns to the output it asked for.
    let before = comp.state.output_slices();
    plug_real_output_sized(&mut comp, "Virtual-2", 1024, 768);
    outputs_changed(&mut manager, &mut comp.state, &before);
    assert_eq!(manager.window_layout(id), Some(WindowLayout::Fullscreen));
    assert_eq!(manager.geometry(id).unwrap(), second);

    // Leaving fullscreen floats it on that output.
    client.toplevel.as_ref().unwrap().unset_fullscreen();
    sync_client(&mut comp, &conn, &mut queue, &mut client);
    manager.reconcile(&mut comp.state);
    assert_eq!(manager.window_layout(id), Some(WindowLayout::Floating));
    assert!(
        second.contains_rect(manager.geometry(id).unwrap()),
        "unfullscreened at {:?}, off {second:?}",
        manager.geometry(id)
    );
}

/// `xdg_toplevel.set_fullscreen` without an output covers the output the
/// window is on (Mutter's `window->monitor`), not always the primary.
#[test]
fn fullscreen_request_without_output_covers_the_window_s_output() {
    let (mut comp, mut manager, conn, mut queue, mut client, id) = real_dual_with_window();
    assert!(manager.move_window(id, 1280, 0));
    client
        .toplevel
        .as_ref()
        .unwrap()
        .set_fullscreen(None::<&WlOutput>);
    sync_client(&mut comp, &conn, &mut queue, &mut client);
    manager.reconcile(&mut comp.state);
    assert_eq!(manager.window_layout(id), Some(WindowLayout::Fullscreen));
    assert_eq!(
        manager.geometry(id).unwrap(),
        smithay::utils::Rectangle::new((1280, 0).into(), (1024, 768).into())
    );
}

/// A monitor unplugged right after it was plugged in: GTK binds every
/// wl_output the moment it is announced, so the bind can reach the
/// compositor after the output is gone. The client must survive it, as
/// under Mutter (`wl_global_remove` now, `wl_global_destroy` later) and
/// niri (the global is destroyed 10 s after it is disabled); destroying
/// the global at once makes the bind a protocol error that kills the
/// client (the hotplug storm's GTK clients and shell).
#[test]
fn unplug_racing_a_wl_output_bind_keeps_the_client() {
    let mut comp = TestCompositor::new();
    comp.state.add_output("left", None, 1280, 800);
    let (conn, mut queue, mut client) = connect(&mut comp);
    // Plugged in: the announcement reaches the client, which binds.
    plug_real_output(&mut comp, "hot-0");
    comp.display.flush_clients().unwrap();
    while client.output_names.is_empty() {
        queue.blocking_dispatch(&mut client).unwrap();
    }
    queue.flush().unwrap();
    let advertised = client.output_names[0];
    // Unplugged before the compositor reads the bind.
    assert!(comp.state.remove_output("hot-0"));
    // The bind is read now; the client stays connected and hears the
    // removal.
    sync_client(&mut comp, &conn, &mut queue, &mut client);
    pump(&mut comp, &mut queue, &mut client, |c| {
        c.removed_names.contains(&advertised)
    });
    // The disabled global waits for the runtime to destroy it later.
    assert_eq!(comp.state.take_retired_output_globals().len(), 1);
}

/// A laptop panel ("left") and a projector ("right") as GetCurrentState
/// reports them: the panel is built in and primary.
fn laptop_and_projector() -> tuna_compositor::display_config::DisplayState {
    use tuna_compositor::display_config::{
        ColorMode, DisplayState, LogicalState, ModeSpec, MonitorState,
    };
    use tuna_compositor::monitors::MonitorSpec;
    let mode = |width, height| ModeSpec {
        width,
        height,
        refresh: 60.0,
        interlaced: false,
    };
    let monitor = |connector: &str, builtin, modes: Vec<ModeSpec>| MonitorState {
        spec: MonitorSpec::connector(connector),
        display_name: connector.into(),
        builtin,
        width_mm: 0,
        height_mm: 0,
        modes,
        preferred: 0,
        current: Some(0),
        color_mode: ColorMode::Default,
        supported_color_modes: vec![ColorMode::Default],
        privacy_screen: None,
        for_lease: false,
    };
    let logical = |connector: &str, x, primary| LogicalState {
        x,
        y: 0,
        scale: 1.0,
        transform: 0,
        primary,
        monitors: vec![connector.into()],
    };
    DisplayState {
        serial: 1,
        monitors: vec![
            monitor("left", true, vec![mode(1280, 800), mode(1024, 768)]),
            monitor("right", false, vec![mode(1920, 1080), mode(1280, 800)]),
        ],
        logical: vec![logical("left", 0, true), logical("right", 1280, false)],
    }
}

/// What the runtime does after the backend applied a configuration
/// (`sync_drm_outputs`): lit leaders are the outputs, at their position;
/// clones and switched-off monitors are not; windows follow.
fn apply_switch(
    f: &mut Fixture,
    display: &tuna_compositor::display_config::DisplayState,
    kind: tuna_compositor::display_config::SwitchConfig,
) {
    let config = tuna_compositor::display_config::switch_config(display, kind)
        .expect("the laptop and projector can be switched");
    let layouts = tuna_compositor::display_config::output_layouts(&config);
    let state = &mut f.comp.state;
    let before = state.output_slices();
    let lit: Vec<_> = layouts
        .iter()
        .filter_map(|l| {
            l.enabled
                .as_ref()
                .filter(|e| e.mirror_of.is_none())
                .map(|e| (l.connector.as_str(), e))
        })
        .collect();
    for info in state.output_infos() {
        if !lit.iter().any(|(name, _)| *name == info.name) {
            assert!(state.remove_output(&info.name));
        }
    }
    for (name, enabled) in &lit {
        let mode = enabled.mode.expect("a switch layout names every mode");
        state.add_output(
            name,
            None,
            (f64::from(mode.width) / enabled.scale).round() as i32,
            (f64::from(mode.height) / enabled.scale).round() as i32,
        );
        state.set_output_location(name, enabled.loc);
        if enabled.primary {
            assert!(state.set_primary(name));
        }
    }
    f.manager.relocate_for_monitors_changed(state, &before);
}

/// GNOME's switch-monitor popup on a laptop and a projector (#1195),
/// like the hotplug proofs above: each choice's layout is applied to the
/// two outputs and the windows follow it. External Only switches the
/// panel off (its windows move to the projector), Join Displays puts it
/// back beside it, Mirror shows one picture at the common resolution,
/// Built-in Only switches the projector off.
#[test]
fn switch_monitor_choices_rearrange_two_outputs_and_carry_their_windows() {
    use tuna_compositor::display_config::SwitchConfig;
    let display = laptop_and_projector();
    let mut f = two_windows_dual();
    let placed = f.manager.geometry(f.id_b).unwrap();
    assert!(f
        .manager
        .move_window(f.id_b, 1312 - placed.loc.x, 32 - placed.loc.y));
    let geo_a = f.manager.geometry(f.id_a).unwrap();
    let names = |f: &Fixture| -> Vec<(String, i32, i32, bool)> {
        f.comp
            .state
            .output_infos()
            .into_iter()
            .map(|o| (o.name, o.width, o.height, o.primary))
            .collect()
    };
    let on_output = |f: &Fixture, id, width: i32, height: i32, x: i32| {
        let geo = f.manager.geometry(id).unwrap();
        geo.loc.x >= x
            && geo.loc.x + geo.size.w <= x + width
            && geo.loc.y >= 0
            && geo.loc.y + geo.size.h <= height
    };

    // Join Displays: the layout the session already has; nothing moves.
    apply_switch(&mut f, &display, SwitchConfig::AllLinear);
    assert_eq!(
        names(&f),
        [
            ("left".to_owned(), 1280, 800, true),
            ("right".to_owned(), 1920, 1080, false)
        ]
    );
    assert_eq!(f.manager.geometry(f.id_a).unwrap(), geo_a);
    assert!(on_output(&f, f.id_b, 1920, 1080, 1280));

    // External Only: the panel is switched off, the projector leads, and
    // the panel's window joins beta on it.
    apply_switch(&mut f, &display, SwitchConfig::External);
    assert_eq!(names(&f), [("right".to_owned(), 1920, 1080, true)]);
    assert!(on_output(&f, f.id_a, 1920, 1080, 0));
    assert!(on_output(&f, f.id_b, 1920, 1080, 0));

    // Join Displays again: both outputs, the primary first at x 0.
    apply_switch(&mut f, &display, SwitchConfig::AllLinear);
    let joined = names(&f);
    assert_eq!(joined.len(), 2);
    assert_eq!(joined.iter().filter(|o| o.3).count(), 1, "one primary");

    // Mirror: one picture at the largest resolution both offer, so the
    // clone is no output of its own and every window is on the one.
    let mut state = display.clone();
    state.logical[0].primary = true;
    state.logical[1].primary = false;
    apply_switch(&mut f, &state, SwitchConfig::AllMirror);
    assert_eq!(names(&f), [("left".to_owned(), 1280, 800, true)]);
    assert!(on_output(&f, f.id_a, 1280, 800, 0));
    assert!(on_output(&f, f.id_b, 1280, 800, 0));

    // Built-in Only on a session that has the projector joined again.
    apply_switch(&mut f, &state, SwitchConfig::AllLinear);
    apply_switch(&mut f, &state, SwitchConfig::Builtin);
    assert_eq!(names(&f), [("left".to_owned(), 1280, 800, true)]);
    assert!(on_output(&f, f.id_a, 1280, 800, 0));
    assert!(on_output(&f, f.id_b, 1280, 800, 0));
    assert_eq!(f.manager.model().windows().count(), 2, "no window is lost");
}
