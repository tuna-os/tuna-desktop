//! `wl_data_device_manager` advertisement and dispatch: toolkit
//! clients (GTK, Chromium) refuse a display without this global, so a
//! socketpair client binds the manager, creates a data device and a
//! data source, and offers a mime type. A sync barrier afterwards
//! proves the connection survived (a protocol error would kill the
//! client and exhaust the pump budget).

use std::os::unix::net::UnixStream;

use tuna_compositor::TestCompositor;
use wayland_client::{
    protocol::{
        wl_callback::WlCallback, wl_data_device::WlDataDevice,
        wl_data_device_manager::WlDataDeviceManager, wl_data_source::WlDataSource,
        wl_registry::WlRegistry, wl_seat::WlSeat,
    },
    Connection, Dispatch, EventQueue, QueueHandle,
};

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

const PUMP_ROUNDS: usize = 200;

/// One protocol client: bound globals plus the observations the
/// tests assert on.
#[derive(Default)]
struct Client {
    seat: Option<WlSeat>,
    manager: Option<WlDataDeviceManager>,
    device: Option<WlDataDevice>,
    source: Option<WlDataSource>,
    synced: bool,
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
                "wl_seat" => {
                    state.seat = Some(registry.bind::<WlSeat, _, _>(name, version, qh, ()));
                }
                "wl_data_device_manager" => {
                    state.manager = Some(registry.bind::<WlDataDeviceManager, _, _>(
                        name,
                        version.min(3),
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

empty_dispatch!(WlSeat);
empty_dispatch!(WlDataDeviceManager);
empty_dispatch!(WlDataSource);

impl Dispatch<WlDataDevice, ()> for Client {
    fn event(
        _: &mut Self,
        _: &WlDataDevice,
        _event: <WlDataDevice as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Devices only emit offers/selection on real input focus;
        // startup binds quietly.
    }
}

/// Pump the server and drain one client queue until `done` or the
/// round budget runs out.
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

/// The manager is advertised, a device and source dispatch cleanly,
/// and the connection survives a barrier afterwards.
#[test]
fn data_device_manager_binds_and_source_offers() {
    let mut comp = TestCompositor::new();
    let (server_stream, client_stream) = UnixStream::pair().unwrap();
    comp.add_client(server_stream);
    let conn = Connection::from_socket(client_stream).unwrap();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut client = Client::default();
    conn.display().get_registry(&qh, ());
    pump(&mut comp, &mut queue, &mut client, |c| {
        c.seat.is_some() && c.manager.is_some()
    });

    let device =
        client
            .manager
            .as_ref()
            .unwrap()
            .get_data_device(client.seat.as_ref().unwrap(), &qh, ());
    let source = client.manager.as_ref().unwrap().create_data_source(&qh, ());
    source.offer("text/plain".to_owned());
    client.device = Some(device);
    client.source = Some(source);

    client.synced = false;
    conn.display().sync(&qh, ());
    pump(&mut comp, &mut queue, &mut client, |c| c.synced);
    assert!(client.device.is_some());
    assert!(client.source.is_some());
}

// --- Copy/paste round-trip between two focused clients ---

use tuna_compositor::windows::{ManagerInput, WindowManager};
use wayland_client::protocol::{
    wl_compositor::WlCompositor,
    wl_data_offer::WlDataOffer,
    wl_display::WlDisplay,
    wl_keyboard::{Event as KeyEvent, WlKeyboard},
    wl_surface::WlSurface,
};
use wayland_protocols::wp::primary_selection::zv1::client::{
    zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1,
    zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1,
    zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1,
    zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1,
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel, xdg_wm_base::XdgWmBase,
};

/// Bytes the copy side serves; small enough to fit any pipe buffer so
/// the source can write without a concurrent reader.
const PASTE_BYTES: &[u8] = b"tuna-clipboard-round-trip";
/// Same for the primary selection side (distinct so a crossed wire
/// between the two selections fails loudly).
const PRIMARY_BYTES: &[u8] = b"tuna-primary-round-trip";
/// Evdev `a`: a bare key whose press hands the copy side an honest
/// serial for `set_selection`.
const KEY_A: u32 = 30;

/// One clipboard client: a mapped toplevel plus the data-device ends
/// and every observation the round-trip asserts on.
#[derive(Default)]
struct ClipClient {
    compositor: Option<WlCompositor>,
    layer_shell: Option<ZwlrLayerShellV1>,
    seat: Option<WlSeat>,
    keyboard: Option<WlKeyboard>,
    pointer: Option<wayland_client::protocol::wl_pointer::WlPointer>,
    buttons: Vec<u32>,
    pointer_enters: usize,
    touch: Option<wayland_client::protocol::wl_touch::WlTouch>,
    touch_downs: Vec<u32>,
    cancelled: usize,
    drops: usize,
    drop_performed: usize,
    finished: usize,
    leaves: usize,
    drag_enter_serial: Option<u32>,
    drag_enters: Vec<(WlSurface, f64, f64, Option<WlDataOffer>)>,
    drag_motions: Vec<(f64, f64)>,
    drag_events: Vec<&'static str>,
    source_actions: Vec<wayland_client::protocol::wl_data_device_manager::DndAction>,
    offer_actions: Vec<wayland_client::protocol::wl_data_device_manager::DndAction>,
    chosen_actions: Vec<wayland_client::protocol::wl_data_device_manager::DndAction>,
    xdg_base: Option<XdgWmBase>,
    manager: Option<WlDataDeviceManager>,
    device: Option<WlDataDevice>,
    source: Option<WlDataSource>,
    primary_manager: Option<ZwpPrimarySelectionDeviceManagerV1>,
    primary_device: Option<ZwpPrimarySelectionDeviceV1>,
    primary_source: Option<ZwpPrimarySelectionSourceV1>,
    surface: Option<WlSurface>,
    synced: bool,
    configured: bool,
    /// (keycode, serial) in arrival order.
    keys: Vec<(u32, u32)>,
    /// Offers announced to this client, in arrival order.
    offers: Vec<WlDataOffer>,
    /// Mime types offered across all offers.
    offered_mimes: Vec<String>,
    /// Current selection offer, if the server sent one.
    selection: Option<WlDataOffer>,
    /// Mime types the peer requested from our source.
    sent_mimes: Vec<String>,
    /// Bytes our clipboard source serves; `PASTE_BYTES` when unset.
    payload: Option<Vec<u8>>,
    /// Primary offers announced to this client, in arrival order.
    primary_offers: Vec<ZwpPrimarySelectionOfferV1>,
    /// Mime types offered across all primary offers.
    primary_offered_mimes: Vec<String>,
    /// Current primary offer, if the server sent one.
    primary_selection: Option<ZwpPrimarySelectionOfferV1>,
    /// Mime types the peer requested from our primary source.
    primary_sent_mimes: Vec<String>,
}

impl ClipClient {
    fn ready(&self) -> bool {
        self.compositor.is_some()
            && self.seat.is_some()
            && self.keyboard.is_some()
            && self.pointer.is_some()
            && self.touch.is_some()
            && self.xdg_base.is_some()
            && self.manager.is_some()
            && self.primary_manager.is_some()
    }
}

use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::ZwlrLayerShellV1, zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
};

macro_rules! clip_empty {
    ($iface:ty) => {
        impl Dispatch<$iface, ()> for ClipClient {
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

clip_empty!(ZwlrLayerShellV1);
clip_empty!(ZwlrLayerSurfaceV1);
clip_empty!(WlDisplay);
clip_empty!(WlCompositor);
clip_empty!(WlSurface);
clip_empty!(WlSeat);
clip_empty!(WlDataDeviceManager);
clip_empty!(XdgToplevel);

impl Dispatch<WlRegistry, ()> for ClipClient {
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
                    state.layer_shell = Some(registry.bind(name, 1, qh, ()));
                }
                "wl_seat" => {
                    let seat = registry.bind::<WlSeat, _, _>(name, version, qh, ());
                    state.keyboard = Some(seat.get_keyboard(qh, ()));
                    state.pointer = Some(seat.get_pointer(qh, ()));
                    state.touch = Some(seat.get_touch(qh, ()));
                    state.seat = Some(seat);
                }
                "xdg_wm_base" => {
                    state.xdg_base =
                        Some(registry.bind::<XdgWmBase, _, _>(name, version.min(7), qh, ()));
                }
                "wl_data_device_manager" => {
                    state.manager = Some(registry.bind::<WlDataDeviceManager, _, _>(
                        name,
                        version.min(3),
                        qh,
                        (),
                    ));
                }
                "zwp_primary_selection_device_manager_v1" => {
                    state.primary_manager =
                        Some(registry.bind::<ZwpPrimarySelectionDeviceManagerV1, _, _>(
                            name,
                            version,
                            qh,
                            (),
                        ));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<WlCallback, ()> for ClipClient {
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

impl Dispatch<XdgWmBase, ()> for ClipClient {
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

impl Dispatch<XdgSurface, ()> for ClipClient {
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
        }
    }
}

impl Dispatch<WlKeyboard, ()> for ClipClient {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: <WlKeyboard as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let KeyEvent::Key { key, serial, .. } = event {
            state.keys.push((key, serial));
        }
    }
}

impl Dispatch<WlDataDevice, ()> for ClipClient {
    fn event(
        state: &mut Self,
        _: &WlDataDevice,
        event: <WlDataDevice as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wayland_client::protocol::wl_data_device::Event as DeviceEvent;
        match event {
            DeviceEvent::DataOffer { id } => {
                state.offers.push(id);
                state.drag_events.push("offer");
            }
            DeviceEvent::Selection { id } => state.selection = id,
            DeviceEvent::Drop => state.drops += 1,
            DeviceEvent::Leave => state.leaves += 1,
            DeviceEvent::Enter {
                serial,
                surface,
                x,
                y,
                id,
            } => {
                state.drag_enter_serial = Some(serial);
                state.drag_enters.push((surface, x, y, id));
                state.drag_events.push("enter");
            }
            DeviceEvent::Motion { x, y, .. } => {
                state.drag_motions.push((x, y));
                state.drag_events.push("motion");
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(ClipClient, WlDataDevice, [
        wayland_client::protocol::wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl Dispatch<WlDataOffer, ()> for ClipClient {
    fn event(
        state: &mut Self,
        _: &WlDataOffer,
        event: <WlDataOffer as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wayland_client::protocol::wl_data_offer::Event as OfferEvent;
        match event {
            OfferEvent::Offer { mime_type } => state.offered_mimes.push(mime_type),
            OfferEvent::SourceActions { source_actions } => {
                state
                    .source_actions
                    .push(source_actions.into_result().unwrap());
            }
            OfferEvent::Action { dnd_action } => {
                state.offer_actions.push(dnd_action.into_result().unwrap());
            }
            _ => {}
        }
    }
}

impl Dispatch<WlDataSource, ()> for ClipClient {
    fn event(
        state: &mut Self,
        _: &WlDataSource,
        event: <WlDataSource as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use std::io::Write;
        use wayland_client::protocol::wl_data_source::Event as SourceEvent;
        match &event {
            SourceEvent::Cancelled => state.cancelled += 1,
            SourceEvent::DndDropPerformed => state.drop_performed += 1,
            SourceEvent::DndFinished => state.finished += 1,
            SourceEvent::Action { dnd_action } => {
                state
                    .chosen_actions
                    .push((*dnd_action).into_result().unwrap());
            }
            _ => {}
        }
        if let SourceEvent::Send { mime_type, fd } = event {
            state.sent_mimes.push(mime_type);
            // Small payload: one write, then drop the fd so the
            // reader sees EOF.
            let mut file = std::fs::File::from(fd);
            file.write_all(state.payload.as_deref().unwrap_or(PASTE_BYTES))
                .unwrap();
        }
    }
}

impl Dispatch<ZwpPrimarySelectionDeviceManagerV1, ()> for ClipClient {
    fn event(
        _: &mut Self,
        _: &ZwpPrimarySelectionDeviceManagerV1,
        _: <ZwpPrimarySelectionDeviceManagerV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpPrimarySelectionDeviceV1, ()> for ClipClient {
    fn event(
        state: &mut Self,
        _: &ZwpPrimarySelectionDeviceV1,
        event: <ZwpPrimarySelectionDeviceV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wayland_protocols::wp::primary_selection::zv1::client::zwp_primary_selection_device_v1::Event as PrimaryDeviceEvent;
        match event {
            PrimaryDeviceEvent::DataOffer { offer } => state.primary_offers.push(offer),
            PrimaryDeviceEvent::Selection { id } => state.primary_selection = id,
            _ => {}
        }
    }

    wayland_client::event_created_child!(ClipClient, ZwpPrimarySelectionDeviceV1, [
        wayland_protocols::wp::primary_selection::zv1::client::zwp_primary_selection_device_v1::EVT_DATA_OFFER_OPCODE => (ZwpPrimarySelectionOfferV1, ()),
    ]);
}

impl Dispatch<ZwpPrimarySelectionOfferV1, ()> for ClipClient {
    fn event(
        state: &mut Self,
        _: &ZwpPrimarySelectionOfferV1,
        event: <ZwpPrimarySelectionOfferV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wayland_protocols::wp::primary_selection::zv1::client::zwp_primary_selection_offer_v1::Event as PrimaryOfferEvent;
        if let PrimaryOfferEvent::Offer { mime_type } = event {
            state.primary_offered_mimes.push(mime_type);
        }
    }
}

impl Dispatch<ZwpPrimarySelectionSourceV1, ()> for ClipClient {
    fn event(
        state: &mut Self,
        _: &ZwpPrimarySelectionSourceV1,
        event: <ZwpPrimarySelectionSourceV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use std::io::Write;
        use wayland_protocols::wp::primary_selection::zv1::client::zwp_primary_selection_source_v1::Event as PrimarySourceEvent;
        if let PrimarySourceEvent::Send { mime_type, fd } = event {
            state.primary_sent_mimes.push(mime_type);
            let mut file = std::fs::File::from(fd);
            file.write_all(PRIMARY_BYTES).unwrap();
        }
    }
}

/// Pump the server and drain one clipboard client's queue until
/// `done` or the round budget runs out.
fn pump_one(
    comp: &mut TestCompositor,
    queue: &mut EventQueue<ClipClient>,
    client: &mut ClipClient,
    done: impl Fn(&ClipClient) -> bool,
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

/// Pump the server and drain both client queues until `done` or the
/// round budget runs out.
fn pump_both(
    comp: &mut TestCompositor,
    queue_a: &mut EventQueue<ClipClient>,
    client_a: &mut ClipClient,
    queue_b: &mut EventQueue<ClipClient>,
    client_b: &mut ClipClient,
    done: impl Fn(&ClipClient, &ClipClient) -> bool,
) {
    for _ in 0..PUMP_ROUNDS {
        queue_a.flush().unwrap();
        queue_b.flush().unwrap();
        comp.pump();
        if let Some(guard) = queue_a.prepare_read() {
            guard.read().unwrap();
        }
        if let Some(guard) = queue_b.prepare_read() {
            guard.read().unwrap();
        }
        queue_a.dispatch_pending(client_a).unwrap();
        queue_b.dispatch_pending(client_b).unwrap();
        if done(client_a, client_b) {
            return;
        }
    }
    panic!("pump budget exhausted");
}

/// Connect one clipboard client and bind its globals.
fn clip_connect(comp: &mut TestCompositor) -> (Connection, EventQueue<ClipClient>, ClipClient) {
    let (server_stream, client_stream) = UnixStream::pair().unwrap();
    comp.add_client(server_stream);
    let conn = Connection::from_socket(client_stream).unwrap();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut client = ClipClient::default();
    conn.display().get_registry(&qh, ());
    pump_one(comp, &mut queue, &mut client, |c| c.ready());
    (conn, queue, client)
}

/// Map one titled toplevel with both selection devices attached,
/// then drain behind a sync barrier.
fn map_selection_client(
    comp: &mut TestCompositor,
    conn: &Connection,
    queue: &mut EventQueue<ClipClient>,
    client: &mut ClipClient,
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
    let seat = client.seat.as_ref().unwrap();
    client.device = Some(
        client
            .manager
            .as_ref()
            .unwrap()
            .get_data_device(seat, &qh, ()),
    );
    client.primary_device = Some(client.primary_manager.as_ref().unwrap().get_device(
        seat,
        &qh,
        (),
    ));
    client.synced = false;
    conn.display().sync(&qh, ());
    pump_one(comp, queue, client, |c| c.synced);
}

/// Drain the configure round-trip behind a barrier per client;
/// mapping is only real once both sides acked.
#[allow(clippy::too_many_arguments)]
fn sync_mapped(
    comp: &mut TestCompositor,
    conn_a: &Connection,
    queue_a: &mut EventQueue<ClipClient>,
    client_a: &mut ClipClient,
    conn_b: &Connection,
    queue_b: &mut EventQueue<ClipClient>,
    client_b: &mut ClipClient,
) {
    for (conn, queue, client) in [(conn_a, queue_a, client_a), (conn_b, queue_b, client_b)] {
        let qh = queue.handle();
        client.synced = false;
        conn.display().sync(&qh, ());
        pump_one(comp, queue, client, |c| c.synced);
        assert!(client.configured, "toplevel never configured");
        assert!(client.surface.is_some(), "surface dropped");
    }
}

/// Copy in the focused client pastes in the next-focused one: the
/// offer, mime, and bytes all cross through the compositor.
#[test]
fn clipboard_copy_paste_round_trips_between_focused_clients() {
    use std::io::Read;

    let mut comp = TestCompositor::new();
    // Manager first so seat capabilities exist before the clients'
    // `get_keyboard` requests arrive (mirrors `Runtime::launch`).
    let mut manager: WindowManager = comp.window_manager();

    let (conn_a, mut queue_a, mut client_a) = clip_connect(&mut comp);
    let (conn_b, mut queue_b, mut client_b) = clip_connect(&mut comp);

    map_selection_client(&mut comp, &conn_a, &mut queue_a, &mut client_a, "copy");
    map_selection_client(&mut comp, &conn_b, &mut queue_b, &mut client_b, "paste");
    manager.reconcile(&mut comp.state);
    sync_mapped(
        &mut comp,
        &conn_a,
        &mut queue_a,
        &mut client_a,
        &conn_b,
        &mut queue_b,
        &mut client_b,
    );
    let id_a = manager
        .model()
        .windows()
        .find(|w| w.title == "copy")
        .unwrap()
        .id;
    let id_b = manager
        .model()
        .windows()
        .find(|w| w.title == "paste")
        .unwrap()
        .id;

    // Focus the copy side and press a key so `set_selection` carries
    // an honest serial from a real key event.
    assert!(manager.focus(&mut comp.state, Some(id_a)));
    manager.on_input(
        &mut comp.state,
        ManagerInput::Key {
            keycode: KEY_A,
            pressed: true,
            time: 5000,
        },
    );
    pump_both(
        &mut comp,
        &mut queue_a,
        &mut client_a,
        &mut queue_b,
        &mut client_b,
        |a, _| !a.keys.is_empty(),
    );
    let serial = client_a.keys[0].1;

    // Copy: offer text and take the selection while focused.
    let qh_a = queue_a.handle();
    let source = client_a
        .manager
        .as_ref()
        .unwrap()
        .create_data_source(&qh_a, ());
    source.offer("text/plain".to_owned());
    client_a
        .device
        .as_ref()
        .unwrap()
        .set_selection(Some(&source), serial);
    client_a.source = Some(source);

    // Paste side gets nothing before it holds focus.
    manager.on_input(
        &mut comp.state,
        ManagerInput::Key {
            keycode: KEY_A,
            pressed: false,
            time: 5001,
        },
    );
    pump_both(
        &mut comp,
        &mut queue_a,
        &mut client_a,
        &mut queue_b,
        &mut client_b,
        |_, _| true,
    );
    assert!(
        client_b.selection.is_none(),
        "unfocused client must see no selection"
    );

    // Focusing the paste side delivers the offer plus selection.
    assert!(manager.focus(&mut comp.state, Some(id_b)));
    pump_both(
        &mut comp,
        &mut queue_a,
        &mut client_a,
        &mut queue_b,
        &mut client_b,
        |_, b| b.selection.is_some(),
    );
    assert_eq!(
        client_b.offers.len(),
        1,
        "one offer per selection, got {}",
        client_b.offers.len()
    );
    assert!(
        client_b.offered_mimes.contains(&"text/plain".to_owned()),
        "offered mimes: {:?}",
        client_b.offered_mimes
    );

    // Paste: receive into a socketpair; the copy side's `send` writes
    // the bytes, dropping its fd marks EOF for the reader below.
    use std::os::fd::AsFd;
    let (read_end, write_end) = UnixStream::pair().unwrap();
    client_b
        .selection
        .as_ref()
        .unwrap()
        .receive("text/plain".to_owned(), write_end.as_fd());
    pump_both(
        &mut comp,
        &mut queue_a,
        &mut client_a,
        &mut queue_b,
        &mut client_b,
        |a, _| a.sent_mimes.len() == 2,
    );
    // The first send was the clipboard manager's copy, requested when
    // the selection was set (mutter's MetaClipboardManager); the second
    // is the paste.
    assert_eq!(
        client_a.sent_mimes,
        vec!["text/plain".to_owned(), "text/plain".to_owned()]
    );
    // The request fd went over SCM at flush time; dropping our copy
    // leaves the source's write as the last writer, so EOF follows it.
    drop(write_end);
    assert!(
        client_a.source.is_some(),
        "source must stay alive until the peer receives"
    );
    let mut pasted = Vec::new();
    std::io::BufReader::new(read_end)
        .read_to_end(&mut pasted)
        .unwrap();
    assert_eq!(pasted, PASTE_BYTES);
}

/// A client without keyboard focus cannot take the clipboard, and is told
/// so: its source is cancelled, as Mutter does. Without the cancel a GTK
/// client keeps pasting its own copy (copied while the screen was locked,
/// it outlived "Clear clipboard", G-CLIPBOARD-CLEAR).
#[test]
fn an_unfocused_clients_selection_is_cancelled() {
    let mut comp = TestCompositor::new();
    let mut manager: WindowManager = comp.window_manager();

    let (conn_a, mut queue_a, mut client_a) = clip_connect(&mut comp);
    let (conn_b, mut queue_b, mut client_b) = clip_connect(&mut comp);

    map_selection_client(&mut comp, &conn_a, &mut queue_a, &mut client_a, "focused");
    map_selection_client(
        &mut comp,
        &conn_b,
        &mut queue_b,
        &mut client_b,
        "background",
    );
    manager.reconcile(&mut comp.state);
    sync_mapped(
        &mut comp,
        &conn_a,
        &mut queue_a,
        &mut client_a,
        &conn_b,
        &mut queue_b,
        &mut client_b,
    );
    let id_a = manager
        .model()
        .windows()
        .find(|w| w.title == "focused")
        .unwrap()
        .id;
    assert!(manager.focus(&mut comp.state, Some(id_a)));

    // The background client offers text and asks for the clipboard.
    let qh_b = queue_b.handle();
    let source = client_b
        .manager
        .as_ref()
        .unwrap()
        .create_data_source(&qh_b, ());
    source.offer("text/plain".to_owned());
    client_b
        .device
        .as_ref()
        .unwrap()
        .set_selection(Some(&source), 0);
    client_b.source = Some(source);
    pump_both(
        &mut comp,
        &mut queue_a,
        &mut client_a,
        &mut queue_b,
        &mut client_b,
        |_, b| b.cancelled > 0,
    );
    assert_eq!(
        client_b.cancelled, 1,
        "the refused source must be cancelled"
    );
    assert!(
        client_a.selection.is_none(),
        "the focused client must not be offered the refused selection"
    );
}

/// Middle-click select in the focused client pastes in the
/// next-focused one, on the primary selection beside the clipboard.
#[test]
fn primary_selection_round_trips_between_focused_clients() {
    use std::io::Read;
    use std::os::fd::AsFd;

    let mut comp = TestCompositor::new();
    let mut manager: WindowManager = comp.window_manager();

    let (conn_a, mut queue_a, mut client_a) = clip_connect(&mut comp);
    let (conn_b, mut queue_b, mut client_b) = clip_connect(&mut comp);

    map_selection_client(&mut comp, &conn_a, &mut queue_a, &mut client_a, "select");
    map_selection_client(
        &mut comp,
        &conn_b,
        &mut queue_b,
        &mut client_b,
        "middle-paste",
    );
    manager.reconcile(&mut comp.state);
    sync_mapped(
        &mut comp,
        &conn_a,
        &mut queue_a,
        &mut client_a,
        &conn_b,
        &mut queue_b,
        &mut client_b,
    );
    let id_a = manager
        .model()
        .windows()
        .find(|w| w.title == "select")
        .unwrap()
        .id;
    let id_b = manager
        .model()
        .windows()
        .find(|w| w.title == "middle-paste")
        .unwrap()
        .id;

    assert!(manager.focus(&mut comp.state, Some(id_a)));
    manager.on_input(
        &mut comp.state,
        ManagerInput::Key {
            keycode: KEY_A,
            pressed: true,
            time: 5000,
        },
    );
    pump_both(
        &mut comp,
        &mut queue_a,
        &mut client_a,
        &mut queue_b,
        &mut client_b,
        |a, _| !a.keys.is_empty(),
    );
    let serial = client_a.keys[0].1;

    // Select: offer text and take the primary selection while focused.
    let qh_a = queue_a.handle();
    let source = client_a
        .primary_manager
        .as_ref()
        .unwrap()
        .create_source(&qh_a, ());
    source.offer("text/plain".to_owned());
    client_a
        .primary_device
        .as_ref()
        .unwrap()
        .set_selection(Some(&source), serial);
    client_a.primary_source = Some(source);

    manager.on_input(
        &mut comp.state,
        ManagerInput::Key {
            keycode: KEY_A,
            pressed: false,
            time: 5001,
        },
    );
    pump_both(
        &mut comp,
        &mut queue_a,
        &mut client_a,
        &mut queue_b,
        &mut client_b,
        |_, _| true,
    );
    assert!(
        client_b.primary_selection.is_none(),
        "unfocused client must see no primary selection"
    );

    assert!(manager.focus(&mut comp.state, Some(id_b)));
    pump_both(
        &mut comp,
        &mut queue_a,
        &mut client_a,
        &mut queue_b,
        &mut client_b,
        |_, b| b.primary_selection.is_some(),
    );
    assert_eq!(
        client_b.primary_offers.len(),
        1,
        "one primary offer per selection, got {}",
        client_b.primary_offers.len()
    );
    assert!(
        client_b
            .primary_offered_mimes
            .contains(&"text/plain".to_owned()),
        "offered mimes: {:?}",
        client_b.primary_offered_mimes
    );

    let (read_end, write_end) = UnixStream::pair().unwrap();
    client_b
        .primary_selection
        .as_ref()
        .unwrap()
        .receive("text/plain".to_owned(), write_end.as_fd());
    pump_both(
        &mut comp,
        &mut queue_a,
        &mut client_a,
        &mut queue_b,
        &mut client_b,
        |a, _| !a.primary_sent_mimes.is_empty(),
    );
    assert_eq!(client_a.primary_sent_mimes, vec!["text/plain".to_owned()]);
    drop(write_end);
    assert!(
        client_a.primary_source.is_some(),
        "primary source must stay alive until the peer receives"
    );
    let mut pasted = Vec::new();
    std::io::BufReader::new(read_end)
        .read_to_end(&mut pasted)
        .unwrap();
    assert_eq!(pasted, PRIMARY_BYTES);
}

impl Dispatch<wayland_client::protocol::wl_pointer::WlPointer, ()> for ClipClient {
    fn event(
        state: &mut Self,
        _: &wayland_client::protocol::wl_pointer::WlPointer,
        event: wayland_client::protocol::wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wayland_client::protocol::wl_pointer::Event::Enter { .. } => {
                state.pointer_enters += 1;
            }
            wayland_client::protocol::wl_pointer::Event::Button {
                serial,
                state:
                    wayland_client::WEnum::Value(
                        wayland_client::protocol::wl_pointer::ButtonState::Pressed,
                    ),
                ..
            } => state.buttons.push(serial),
            _ => {}
        }
    }
}

fn native_drag_case(
    cancel: bool,
    icon_present: bool,
    destroy_icon: bool,
    destroy_source: bool,
    touch_drag: bool,
    source_less: bool,
) {
    use wayland_client::protocol::wl_data_device_manager::DndAction;
    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let touch = touch_drag.then(|| comp.test_seat().add_touch());
    let (conn, mut queue, mut client) = clip_connect(&mut comp);
    map_selection_client(&mut comp, &conn, &mut queue, &mut client, "drag");
    manager.reconcile(&mut comp.state);
    client.synced = false;
    conn.display().sync(&queue.handle(), ());
    pump_one(&mut comp, &mut queue, &mut client, |c| c.synced);
    manager.reconcile(&mut comp.state);
    let rect = manager.visible_windows()[0].1;
    let serial = if let Some(touch) = &touch {
        let target = comp.state.first_toplevel_surface();
        touch.down(
            &mut comp.state,
            Some((target, rect.loc.to_f64())),
            &smithay::input::touch::DownEvent {
                slot: Some(0).into(),
                location: (f64::from(rect.loc.x + 20), f64::from(rect.loc.y + 20)).into(),
                serial: smithay::utils::SERIAL_COUNTER.next_serial(),
                time: 11,
            },
        );
        touch.frame(&mut comp.state);
        client.synced = false;
        conn.display().sync(&queue.handle(), ());
        pump_one(&mut comp, &mut queue, &mut client, |c| c.synced);
        assert!(!client.touch_downs.is_empty(), "real touch serial required");
        client.touch_downs[0]
    } else {
        manager.on_input(
            &mut comp.state,
            ManagerInput::Motion {
                pos: (f64::from(rect.loc.x + 20), f64::from(rect.loc.y + 20)).into(),
                time: 10,
            },
        );
        manager.on_input(
            &mut comp.state,
            ManagerInput::Button {
                button: 0x110,
                pressed: true,
                time: 11,
            },
        );
        client.synced = false;
        conn.display().sync(&queue.handle(), ());
        pump_one(&mut comp, &mut queue, &mut client, |c| c.synced);
        assert!(!client.buttons.is_empty(), "real pointer serial required");
        client.buttons[0]
    };
    assert!(
        !comp.client_dnd_active(),
        "implicit pointer/touch grab is not client DnD"
    );
    assert!(
        !comp.cancel_client_dnd(11),
        "cancellation preserves a non-DnD implicit grab"
    );
    let qh = queue.handle();
    let source = client.manager.as_ref().unwrap().create_data_source(&qh, ());
    source.offer("text/plain".into());
    source.set_actions(DndAction::Move);
    let icon = icon_present.then(|| client.compositor.as_ref().unwrap().create_surface(&qh, ()));
    client.device.as_ref().unwrap().start_drag(
        if source_less { None } else { Some(&source) },
        client.surface.as_ref().unwrap(),
        icon.as_ref(),
        serial,
    );
    client.source = Some(source.clone());
    client.synced = false;
    conn.display().sync(&qh, ());
    pump_one(&mut comp, &mut queue, &mut client, |c| c.synced);
    assert!(
        comp.client_dnd_active(),
        "native StartDrag must be accepted"
    );
    if destroy_icon {
        icon.as_ref().unwrap().destroy();
        client.synced = false;
        conn.display().sync(&qh, ());
        pump_one(&mut comp, &mut queue, &mut client, |c| c.synced);
        assert!(
            comp.client_dnd_active(),
            "icon lifetime does not own the drag"
        );
    }
    if let Some(touch) = &touch {
        let target = comp.state.first_toplevel_surface();
        touch.motion(
            &mut comp.state,
            Some((target, rect.loc.to_f64())),
            &smithay::input::touch::MotionEvent {
                slot: Some(0).into(),
                location: (f64::from(rect.loc.x + 40), f64::from(rect.loc.y + 40)).into(),
                time: 12,
            },
        );
        touch.frame(&mut comp.state);
    } else {
        manager.on_input(
            &mut comp.state,
            ManagerInput::Motion {
                pos: (f64::from(rect.loc.x + 40), f64::from(rect.loc.y + 40)).into(),
                time: 12,
            },
        );
    }
    // A source-less same-client drag has no offer but still owns the grab.
    let offer = if source_less {
        client.synced = false;
        conn.display().sync(&qh, ());
        pump_one(&mut comp, &mut queue, &mut client, |c| c.synced);
        assert!(client.offers.is_empty());
        None
    } else {
        client.synced = false;
        conn.display().sync(&qh, ());
        pump_one(&mut comp, &mut queue, &mut client, |c| c.synced);
        assert!(
            !client.offers.is_empty(),
            "real drag offer required after motion"
        );
        let offer = client.offers.last().unwrap().clone();
        offer.accept(
            client.drag_enter_serial.expect("real target Enter serial"),
            Some("text/plain".into()),
        );
        offer.set_actions(DndAction::Move, DndAction::Move);
        client.synced = false;
        conn.display().sync(&qh, ());
        pump_one(&mut comp, &mut queue, &mut client, |c| c.synced);
        Some(offer)
    };
    if destroy_source {
        source.destroy();
        client.synced = false;
        conn.display().sync(&qh, ());
        pump_one(&mut comp, &mut queue, &mut client, |c| c.synced);
    }
    if cancel {
        assert_eq!(
            comp.state.dnd_icon().is_some(),
            icon_present && !destroy_icon,
            "a live drag icon is drawn at the pointer"
        );
        if touch.is_none() {
            // A right press on the wallpaper is the drag's, not the
            // background menu's (#1184).
            let far = f64::from(rect.loc.x + rect.size.w + 100);
            for input in [
                ManagerInput::Motion {
                    pos: (far, f64::from(rect.loc.y + 40)).into(),
                    time: 12,
                },
                ManagerInput::Button {
                    button: 0x111,
                    pressed: true,
                    time: 12,
                },
            ] {
                manager.on_input(&mut comp.state, input);
            }
            assert!(comp.client_dnd_active());
            let menus =
                manager.take_background_menus(&comp.state, std::time::Instant::now(), false);
            assert!(menus.is_empty(), "{menus:?}");
        }
        assert!(comp.cancel_client_dnd(13));
        assert!(!comp.client_dnd_active());
        // The lock cancels a drag this way (`engage_lock`): no icon is
        // left to draw above the lock surface.
        assert!(
            comp.state.dnd_icon().is_none(),
            "the icon ends with the drag"
        );
        assert!(!comp.cancel_client_dnd(14));
        if let Some(offer) = &offer {
            // Requests already queued by the target cannot revive a cancelled offer.
            offer.accept(
                client.drag_enter_serial.expect("real target Enter serial"),
                Some("text/plain".into()),
            );
            offer.set_actions(DndAction::Move, DndAction::Move);
            let (_reader, writer) = UnixStream::pair().unwrap();
            use std::os::fd::AsFd;
            offer.receive("text/plain".into(), writer.as_fd());
            client.synced = false;
            conn.display().sync(&qh, ());
            pump_one(&mut comp, &mut queue, &mut client, |c| c.synced);
            assert!(
                client.sent_mimes.is_empty(),
                "cancelled offer must refuse Receive before release"
            );
        }
    }
    if let Some(touch) = &touch {
        touch.up(
            &mut comp.state,
            &smithay::input::touch::UpEvent {
                slot: Some(0).into(),
                serial: smithay::utils::SERIAL_COUNTER.next_serial(),
                time: 15,
            },
        );
        touch.frame(&mut comp.state);
    } else {
        manager.on_input(
            &mut comp.state,
            ManagerInput::Button {
                button: 0x110,
                pressed: false,
                time: 15,
            },
        );
    }
    client.synced = false;
    conn.display().sync(&qh, ());
    pump_one(&mut comp, &mut queue, &mut client, |c| c.synced);
    assert!(!comp.client_dnd_active());
    assert_eq!(
        client.drops,
        usize::from(!cancel && !destroy_source && !source_less)
    );
    assert_eq!(
        client.drop_performed,
        usize::from(!cancel && !destroy_source && !source_less)
    );
    assert_eq!(
        client.cancelled,
        usize::from(cancel && !destroy_source && !source_less)
    );
    assert!(client.leaves > 0);
    if !cancel && !destroy_source && !source_less {
        // Actual owned bytes must cross the successful dropped offer BEFORE Finish.
        use std::io::Read;
        use std::os::fd::AsFd;
        let (reader, writer) = UnixStream::pair().unwrap();
        reader
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        offer
            .as_ref()
            .unwrap()
            .receive("text/plain".into(), writer.as_fd());
        client.synced = false;
        conn.display().sync(&qh, ());
        pump_one(&mut comp, &mut queue, &mut client, |c| c.synced);
        assert_eq!(
            client.sent_mimes,
            vec!["text/plain".to_owned()],
            "real Send event required before reading"
        );
        drop(writer);
        let mut received = Vec::new();
        std::io::BufReader::new(reader)
            .read_to_end(&mut received)
            .unwrap();
        assert_eq!(
            received, PASTE_BYTES,
            "normal dropped offer delivers the owned payload"
        );
        assert_eq!(client.sent_mimes, vec!["text/plain".to_owned()]);
        offer.as_ref().unwrap().finish();
        client.synced = false;
        conn.display().sync(&qh, ());
        pump_one(&mut comp, &mut queue, &mut client, |c| c.synced);
        assert_eq!(
            client.finished, 1,
            "successful offer remains valid for Finish"
        );
        assert!(!comp.cancel_client_dnd(16));
        assert_eq!(client.cancelled, 0);
    }
    if let Some(offer) = offer {
        offer.destroy();
    }
    client.synced = false;
    conn.display().sync(&qh, ());
    pump_one(&mut comp, &mut queue, &mut client, |c| c.synced);
    assert_eq!(
        client.cancelled,
        usize::from(cancel && !destroy_source && !source_less),
        "destroying the retired offer cannot double-cancel"
    );
}

#[test]
fn native_drag_cancel_without_icon_is_terminal_and_idempotent() {
    native_drag_case(true, false, false, false, false, false);
}
#[test]
fn native_drag_cancel_with_destroyed_icon_keeps_real_ownership() {
    native_drag_case(true, true, true, false, false, false);
}
#[test]
fn native_drag_cancel_with_live_icon_leaves_no_icon_to_draw() {
    native_drag_case(true, true, false, false, false, false);
}
#[test]
fn native_drag_dead_source_cannot_commit() {
    native_drag_case(false, false, false, true, false, false);
}
#[test]
fn native_drag_normal_drop_offer_can_finish() {
    native_drag_case(false, true, false, false, false, false);
}

impl Dispatch<wayland_client::protocol::wl_touch::WlTouch, ()> for ClipClient {
    fn event(
        state: &mut Self,
        _: &wayland_client::protocol::wl_touch::WlTouch,
        event: wayland_client::protocol::wl_touch::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_client::protocol::wl_touch::Event::Down { serial, .. } = event {
            state.touch_downs.push(serial);
        }
    }
}

#[test]
fn native_touch_drag_cancel_without_icon_is_terminal() {
    native_drag_case(true, false, false, false, true, false);
}
#[test]
fn native_touch_drag_normal_drop_offer_can_finish() {
    native_drag_case(false, false, false, false, true, false);
}

#[test]
fn native_touch_drag_cancel_with_destroyed_icon_keeps_ownership() {
    native_drag_case(true, true, true, false, true, false);
}
#[test]
fn native_drag_cancel_after_source_destroy_never_double_notifies() {
    native_drag_case(true, false, false, true, false, false);
}

#[test]
fn native_source_less_same_client_drag_can_cancel_without_icon() {
    native_drag_case(true, false, false, false, false, true);
}
#[test]
fn native_touch_source_less_same_client_drag_can_cancel_without_icon() {
    native_drag_case(true, false, false, false, true, true);
}

/// StartDrag arrives after the press (and possibly after motion under its
/// implicit grab). Only protocol barriers follow: no input can manufacture the
/// target's initial Enter/Motion, offer, or successful drop.
fn stationary_native_drag_case(same_surface: bool, source_less: bool) {
    use wayland_client::protocol::wl_data_device_manager::DndAction;

    let mut comp = TestCompositor::new();
    let mut manager = comp.window_manager();
    let (conn_a, mut queue_a, mut client_a) = clip_connect(&mut comp);
    let (conn_b, mut queue_b, mut client_b) = clip_connect(&mut comp);
    map_selection_client(
        &mut comp,
        &conn_a,
        &mut queue_a,
        &mut client_a,
        "drag-origin",
    );
    map_selection_client(
        &mut comp,
        &conn_b,
        &mut queue_b,
        &mut client_b,
        "drag-target",
    );
    manager.reconcile(&mut comp.state);
    sync_mapped(
        &mut comp,
        &conn_a,
        &mut queue_a,
        &mut client_a,
        &conn_b,
        &mut queue_b,
        &mut client_b,
    );
    manager.reconcile(&mut comp.state);
    let origin_id = manager
        .model()
        .windows()
        .find(|w| w.title == "drag-origin")
        .unwrap()
        .id;
    let target_id = manager
        .model()
        .windows()
        .find(|w| w.title == "drag-target")
        .unwrap()
        .id;
    // Keep both hit-test regions exposed, independent of default placement.
    for (id, x) in [(origin_id, 50), (target_id, 400)] {
        assert!(manager.resize_window(id, 240, 180));
        let rect = manager.geometry(id).unwrap();
        assert!(manager.move_window(id, x - rect.loc.x, 80 - rect.loc.y));
    }
    let origin_rect = manager.geometry(origin_id).unwrap();
    let target_rect = if same_surface {
        origin_rect
    } else {
        manager.geometry(target_id).unwrap()
    };
    manager.on_input(
        &mut comp.state,
        ManagerInput::Motion {
            pos: (
                f64::from(origin_rect.loc.x + 20),
                f64::from(origin_rect.loc.y + 20),
            )
                .into(),
            time: 20,
        },
    );
    manager.on_input(
        &mut comp.state,
        ManagerInput::Button {
            button: 0x110,
            pressed: true,
            time: 21,
        },
    );
    sync_mapped(
        &mut comp,
        &conn_a,
        &mut queue_a,
        &mut client_a,
        &conn_b,
        &mut queue_b,
        &mut client_b,
    );
    let serial = *client_a
        .buttons
        .last()
        .expect("origin received the real press");
    assert_eq!(client_a.pointer_enters, 1);
    assert_eq!(client_b.pointer_enters, 0);

    // The implicit grab must retain pointer focus on A, while the compositor
    // hit-tests B. Even the same-surface case uses a position unlike the press.
    manager.on_input(
        &mut comp.state,
        ManagerInput::Motion {
            pos: (
                f64::from(target_rect.loc.x + 40),
                f64::from(target_rect.loc.y + 50),
            )
                .into(),
            time: 22,
        },
    );
    sync_mapped(
        &mut comp,
        &conn_a,
        &mut queue_a,
        &mut client_a,
        &conn_b,
        &mut queue_b,
        &mut client_b,
    );
    assert_eq!(
        client_a.pointer_enters, 1,
        "implicit focus stayed on origin"
    );
    assert_eq!(
        client_b.pointer_enters, 0,
        "implicit grab withheld target pointer focus"
    );

    let qh = queue_a.handle();
    let source = (!source_less).then(|| {
        let source = client_a
            .manager
            .as_ref()
            .unwrap()
            .create_data_source(&qh, ());
        source.offer("text/plain".into());
        source.set_actions(DndAction::Move);
        source
    });
    let device = client_a.device.as_ref().unwrap().clone();
    let origin = client_a.surface.as_ref().unwrap().clone();
    device.start_drag(source.as_ref(), &origin, None, serial.wrapping_add(1));
    sync_mapped(
        &mut comp,
        &conn_a,
        &mut queue_a,
        &mut client_a,
        &conn_b,
        &mut queue_b,
        &mut client_b,
    );
    assert!(!comp.client_dnd_active(), "invalid serial cannot start DnD");
    assert!(client_a.drag_enters.is_empty() && client_b.drag_enters.is_empty());
    assert!(client_a.offers.is_empty() && client_b.offers.is_empty());

    device.start_drag(source.as_ref(), &origin, None, serial);
    client_a.source = source;
    sync_mapped(
        &mut comp,
        &conn_a,
        &mut queue_a,
        &mut client_a,
        &conn_b,
        &mut queue_b,
        &mut client_b,
    );
    assert!(
        comp.client_dnd_active(),
        "valid implicit-grab serial starts DnD"
    );
    let offer = {
        let (target, other) = if same_surface {
            (&client_a, &client_b)
        } else {
            (&client_b, &client_a)
        };
        assert!(
            other.drag_enters.is_empty(),
            "no stale-origin or wrong-client Enter"
        );
        assert!(other.drag_motions.is_empty(), "no wrong-client Motion");
        assert!(other.offers.is_empty(), "no wrong-client offer");
        if source_less && !same_surface {
            assert!(
                target.drag_enters.is_empty(),
                "source-less drag is client-local"
            );
            assert!(target.drag_motions.is_empty());
            assert!(
                target.offers.is_empty(),
                "source-less drag cannot leak an offer"
            );
            None
        } else {
            assert_eq!(
                target.drag_enters.len(),
                1,
                "Enter before any subsequent input"
            );
            let (surface, x, y, offer) = &target.drag_enters[0];
            assert_eq!(surface, target.surface.as_ref().unwrap());
            assert_eq!(
                (*x, *y),
                (40.0, 50.0),
                "current surface-local position, not press"
            );
            assert_eq!(target.drag_motions, vec![(40.0, 50.0)]);
            if source_less {
                assert!(offer.is_none());
                assert!(target.offers.is_empty());
                assert_eq!(target.drag_events, vec!["enter", "motion"]);
                None
            } else {
                assert_eq!(target.offers.len(), 1);
                assert_eq!(offer.as_ref(), target.offers.first());
                assert_eq!(target.offered_mimes, vec!["text/plain"]);
                assert_eq!(target.source_actions, vec![DndAction::Move]);
                assert_eq!(target.drag_events, vec!["offer", "enter", "motion"]);
                let offer = offer.as_ref().unwrap().clone();
                offer.accept(target.drag_enter_serial.unwrap(), Some("text/plain".into()));
                offer.set_actions(DndAction::Move, DndAction::Move);
                Some(offer)
            }
        }
    };
    if offer.is_some() {
        // Flush the recipient's negotiation before the source's barrier:
        // cross-client Action is queued only when B's requests are handled.
        sync_mapped(
            &mut comp,
            &conn_b,
            &mut queue_b,
            &mut client_b,
            &conn_a,
            &mut queue_a,
            &mut client_a,
        );
        let target = if same_surface { &client_a } else { &client_b };
        assert_eq!(target.offer_actions, vec![DndAction::Move]);
        assert_eq!(client_a.chosen_actions, vec![DndAction::Move]);
    } else {
        assert!(comp.cancel_client_dnd(23));
        assert!(!comp.cancel_client_dnd(24), "cancellation stays idempotent");
    }
    manager.on_input(
        &mut comp.state,
        ManagerInput::Button {
            button: 0x110,
            pressed: false,
            time: 25,
        },
    );
    sync_mapped(
        &mut comp,
        &conn_a,
        &mut queue_a,
        &mut client_a,
        &conn_b,
        &mut queue_b,
        &mut client_b,
    );
    assert!(!comp.client_dnd_active());
    let target = if same_surface { &client_a } else { &client_b };
    assert_eq!(target.drops, usize::from(offer.is_some()));
    assert_eq!(client_a.drop_performed, usize::from(offer.is_some()));
    if source_less && !same_surface {
        assert_eq!(
            target.leaves, 0,
            "foreign client never entered, so receives no Leave"
        );
    } else {
        assert_eq!(
            target.leaves, 1,
            "initial target leaves once on termination"
        );
    }
    if let Some(offer) = offer {
        offer.finish();
        // Finish is a recipient request; drain B before observing A's reply.
        sync_mapped(
            &mut comp,
            &conn_b,
            &mut queue_b,
            &mut client_b,
            &conn_a,
            &mut queue_a,
            &mut client_a,
        );
        assert_eq!(
            client_a.finished, 1,
            "initial offer remains valid through Finish"
        );
        assert_eq!(client_a.cancelled, 0);
    }
}

#[test]
fn native_drag_enters_current_target_at_start_without_further_motion() {
    stationary_native_drag_case(false, false);
}

#[test]
fn native_drag_enters_same_surface_at_start_without_further_motion() {
    stationary_native_drag_case(true, false);
}

#[test]
fn native_source_less_drag_cannot_enter_other_client_at_start() {
    stationary_native_drag_case(false, true);
}

#[test]
fn native_source_less_drag_enters_same_surface_at_start_without_further_motion() {
    stationary_native_drag_case(true, true);
}

// --- Clipboard retention after the owner goes (#1033) ---

use std::time::{Duration, Instant};

/// What the first copying client serves (distinct from `PASTE_BYTES`).
const COPY_A: &[u8] = b"copied by the first client";
/// What the paste side serves once it copies too.
const COPY_B: &[u8] = b"copied by the second client";

/// One connected clipboard client.
type Side = (Connection, EventQueue<ClipClient>, ClipClient);

/// Dispatch whatever reached one client; an empty socket is fine.
fn drain(queue: &mut EventQueue<ClipClient>, client: &mut ClipClient) {
    if let Some(guard) = queue.prepare_read() {
        match guard.read() {
            Ok(_) => {}
            Err(wayland_client::backend::WaylandError::Io(error))
                if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(error) => panic!("client read failed: {error:?}"),
        }
    }
    queue.dispatch_pending(client).unwrap();
}

/// Two mapped clipboard clients: `copy` (A), which may disconnect, and
/// `paste` (B).
struct Retention {
    comp: TestCompositor,
    manager: WindowManager,
    a: Option<Side>,
    b: Side,
    id_a: u64,
    id_b: u64,
    time: u32,
}

impl Retention {
    fn new() -> Self {
        let mut comp = TestCompositor::new();
        let mut manager: WindowManager = comp.window_manager();
        let (conn_a, mut queue_a, mut a) = clip_connect(&mut comp);
        let (conn_b, mut queue_b, mut b) = clip_connect(&mut comp);
        map_selection_client(&mut comp, &conn_a, &mut queue_a, &mut a, "copy");
        map_selection_client(&mut comp, &conn_b, &mut queue_b, &mut b, "paste");
        manager.reconcile(&mut comp.state);
        sync_mapped(
            &mut comp,
            &conn_a,
            &mut queue_a,
            &mut a,
            &conn_b,
            &mut queue_b,
            &mut b,
        );
        let id = |title: &str| {
            manager
                .model()
                .windows()
                .find(|w| w.title == title)
                .unwrap()
                .id
        };
        let (id_a, id_b) = (id("copy"), id("paste"));
        Self {
            comp,
            manager,
            a: Some((conn_a, queue_a, a)),
            b: (conn_b, queue_b, b),
            id_a,
            id_b,
            time: 5000,
        }
    }

    fn side(&mut self, on_a: bool) -> &mut Side {
        if on_a {
            self.a.as_mut().expect("the copying client disconnected")
        } else {
            &mut self.b
        }
    }

    /// Pump the compositor and every connected client until `done`.
    fn pump(&mut self, done: impl Fn(Option<&ClipClient>, &ClipClient) -> bool) {
        for _ in 0..PUMP_ROUNDS {
            if let Some((_, queue, _)) = self.a.as_mut() {
                queue.flush().unwrap();
            }
            self.b.1.flush().unwrap();
            self.comp.pump();
            if let Some((_, queue, client)) = self.a.as_mut() {
                drain(queue, client);
            }
            drain(&mut self.b.1, &mut self.b.2);
            if done(self.a.as_ref().map(|side| &side.2), &self.b.2) {
                return;
            }
            // The clipboard manager copies and serves on its own threads.
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("pump budget exhausted");
    }

    fn focus(&mut self, on_a: bool) {
        let id = if on_a { self.id_a } else { self.id_b };
        assert!(self.manager.focus(&mut self.comp.state, Some(id)));
    }

    fn key(&mut self, pressed: bool) {
        self.time += 1;
        self.manager.on_input(
            &mut self.comp.state,
            ManagerInput::Key {
                keycode: KEY_A,
                pressed,
                time: self.time,
            },
        );
    }

    /// Focus one side and press a key there: an honest serial for
    /// `set_selection`.
    fn key_serial(&mut self, on_a: bool) -> u32 {
        self.focus(on_a);
        let keys = move |a: Option<&ClipClient>, b: &ClipClient| {
            if on_a {
                a.map_or(0, |a| a.keys.len())
            } else {
                b.keys.len()
            }
        };
        let before = keys(self.a.as_ref().map(|side| &side.2), &self.b.2);
        self.key(true);
        self.pump(|a, b| keys(a, b) > before);
        let serial = self.side(on_a).2.keys.last().unwrap().1;
        self.key(false);
        self.pump(|_, _| true);
        serial
    }

    /// One side takes the clipboard, offering `mime_types` and serving
    /// `payload` for each.
    fn copy(&mut self, on_a: bool, mime_types: &[&str], payload: &[u8]) {
        let serial = self.key_serial(on_a);
        let (_, queue, client) = self.side(on_a);
        let source = client
            .manager
            .as_ref()
            .unwrap()
            .create_data_source(&queue.handle(), ());
        for mime_type in mime_types {
            source.offer((*mime_type).to_owned());
        }
        client
            .device
            .as_ref()
            .unwrap()
            .set_selection(Some(&source), serial);
        client.source = Some(source);
        client.payload = Some(payload.to_vec());
        self.pump(|_, _| true);
    }

    /// Wait for the clipboard manager's copy of the current selection.
    fn wait_copy_saved(&mut self) {
        for _ in 0..PUMP_ROUNDS {
            self.pump(|_, _| true);
            if self.comp.clipboard_copy_saved() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the clipboard copy never finished");
    }

    /// B's current selection offer, read as `mime_type`.
    fn paste(&mut self, mime_type: &str) -> Vec<u8> {
        use std::io::Read;
        use std::os::fd::AsFd;
        let (read_end, write_end) = UnixStream::pair().unwrap();
        self.b
            .2
            .selection
            .as_ref()
            .expect("no selection offer")
            .receive(mime_type.to_owned(), write_end.as_fd());
        // One round carries the request to whoever serves it.
        self.pump(|_, _| true);
        // Our copy of the write end must go for end of file to follow
        // the server's.
        drop(write_end);
        read_end
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut pasted = Vec::new();
        std::io::BufReader::new(read_end)
            .read_to_end(&mut pasted)
            .unwrap();
        pasted
    }

    /// Wait until B's newest offer, the `count`th, is its selection.
    fn wait_offer(&mut self, count: usize) {
        self.pump(|_, b| b.offers.len() == count && b.selection.as_ref() == b.offers.last());
    }
}

/// The copying client quits: the focused client is offered the saved
/// copy, and pasting it returns the quit client's exact bytes.
#[test]
fn clipboard_survives_owner_disconnect() {
    let mut t = Retention::new();
    t.copy(true, &["text/plain;charset=utf-8"], COPY_A);
    t.wait_copy_saved();
    assert_eq!(
        t.side(true).2.sent_mimes,
        vec!["text/plain;charset=utf-8".to_owned()],
        "the compositor copies the selection when it is set"
    );
    t.focus(false);
    t.wait_offer(1);
    t.b.2.offered_mimes.clear();

    t.a = None;
    t.wait_offer(2);
    assert_eq!(
        t.b.2.offered_mimes,
        vec!["text/plain;charset=utf-8".to_owned()]
    );
    assert_eq!(t.paste("text/plain;charset=utf-8"), COPY_A);
    // The saved copy serves every paste, not just the first.
    assert_eq!(t.paste("text/plain;charset=utf-8"), COPY_A);
}

/// Clipboard history (#1556): copies are kept newest first, and picking
/// an older one makes it the clipboard again, still pasteable after the
/// client that copied it quits.
#[test]
fn clipboard_history_keeps_copies_and_activates_them() {
    use tuna_shell_control::{ClipKind, ClipboardHistoryAction};
    let mut t = Retention::new();
    t.comp.set_clipboard_history(true, 25, 3600);
    t.copy(true, &["text/plain;charset=utf-8"], COPY_A);
    t.wait_copy_saved();
    t.copy(true, &["text/plain;charset=utf-8"], COPY_B);
    t.wait_copy_saved();
    t.pump(|_, _| true);
    let (current, items) = t.comp.clipboard_history();
    let previews: Vec<_> = items.iter().map(|i| i.preview.as_bytes()).collect();
    assert_eq!(previews, [COPY_B, COPY_A]);
    assert_eq!(current.as_ref().map(|c| c.id), Some(items[0].id));
    assert!(items.iter().all(|i| i.kind == ClipKind::Text));

    t.comp
        .clipboard_history_action(ClipboardHistoryAction::Activate { id: items[1].id });
    t.a = None;
    t.focus(false);
    t.wait_offer(1);
    assert!(t
        .b
        .2
        .offered_mimes
        .contains(&"text/plain;charset=utf-8".to_owned()));
    assert_eq!(t.paste("text/plain;charset=utf-8"), COPY_A);
    assert_eq!(t.paste("text/plain"), COPY_A);
    let (current, items) = t.comp.clipboard_history();
    assert_eq!(
        items[0].preview.as_bytes(),
        COPY_A,
        "the pick moves to the top"
    );
    assert_eq!(current.map(|c| c.id), Some(items[0].id));

    t.comp
        .clipboard_history_action(ClipboardHistoryAction::ClearCurrent);
    t.pump(|_, b| b.selection.is_none());
    assert!(t.comp.clipboard_history().0.is_none());
    assert_eq!(t.comp.clipboard_history().1.len(), 2, "the history stays");
}

/// A password manager's hint keeps the copy masked: the history holds it
/// but the shell is never sent its text; with the history off nothing is
/// kept.
#[test]
fn clipboard_history_masks_sensitive_copies_and_is_off_by_default() {
    use tuna_shell_control::ClipKind;
    let mut t = Retention::new();
    t.copy(true, &["text/plain;charset=utf-8"], COPY_A);
    t.wait_copy_saved();
    t.pump(|_, _| true);
    assert!(t.comp.clipboard_history().1.is_empty(), "off by default");

    t.comp.set_clipboard_history(true, 25, 3600);
    t.copy(
        true,
        &["text/plain;charset=utf-8", "x-kde-passwordManagerHint"],
        COPY_B,
    );
    t.wait_copy_saved();
    t.pump(|_, _| true);
    let (current, items) = t.comp.clipboard_history();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind, ClipKind::Sensitive);
    assert!(items[0].preview.is_empty());
    let current = current.unwrap();
    assert_eq!(current.kind, ClipKind::Sensitive);
    assert!(current.preview.is_empty());
    // It is still retained for pasting, as GNOME 51 retains it.
    t.focus(false);
    t.wait_offer(1);
    assert_eq!(t.paste("text/plain;charset=utf-8"), COPY_B);
}

/// Editing the current clipboard entry replaces its bytes and makes a
/// pasting client receive the edited text (#1556).
#[test]
fn clipboard_history_edits_current_entry_and_updates_paste() {
    use tuna_shell_control::ClipboardHistoryAction;
    let mut t = Retention::new();
    t.comp.set_clipboard_history(true, 25, 3600);
    t.copy(true, &["text/plain;charset=utf-8"], COPY_A);
    t.wait_copy_saved();
    t.pump(|_, _| true);
    let id = t.comp.clipboard_history().1[0].id;
    t.comp
        .clipboard_history_action(ClipboardHistoryAction::PrepareEdit { id });
    assert_eq!(
        t.comp.clipboard_history_reveals(),
        [(id, String::from_utf8(COPY_A.to_vec()).unwrap())]
    );
    t.comp
        .clipboard_history_action(ClipboardHistoryAction::Edit {
            id,
            text: "edited-clipboard-text".into(),
        });
    t.a = None;
    t.focus(false);
    t.wait_offer(1);
    assert_eq!(
        t.paste("text/plain;charset=utf-8"),
        b"edited-clipboard-text"
    );
    assert_eq!(
        t.comp.clipboard_history().0.unwrap().preview,
        "edited-clipboard-text"
    );
}

/// Copying an image records it with a thumbnail, and activating it
/// serves the original encoded image bytes back to pasting clients (#1556).
#[test]
fn clipboard_history_keeps_images_with_thumbnails_and_serves_them() {
    use tuna_shell_control::{ClipKind, ClipboardHistoryAction};
    let mut png = Vec::new();
    let img = image::RgbaImage::from_pixel(40, 20, image::Rgba([0x35, 0x84, 0xe4, 0xff]));
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let mut t = Retention::new();
    t.comp.set_clipboard_history(true, 25, 3600);
    t.copy(true, &["image/png"], &png);
    t.wait_copy_saved();
    t.copy(true, &["text/plain;charset=utf-8"], COPY_A);
    t.wait_copy_saved();
    t.pump(|_, _| true);
    let items = t.comp.clipboard_history().1;
    assert_eq!(items.len(), 2);
    assert_eq!(items[1].kind, ClipKind::Image);
    let thumb = items[1].thumbnail.as_ref().unwrap();
    assert_eq!((thumb.width, thumb.height), (40, 20));

    t.comp
        .clipboard_history_action(ClipboardHistoryAction::Activate { id: items[1].id });
    t.a = None;
    t.focus(false);
    t.wait_offer(1);
    assert!(t.b.2.offered_mimes.contains(&"image/png".to_owned()));
    assert_eq!(t.paste("image/png"), png);
}

/// The copying client clears the clipboard: the saved copy takes over.
#[test]
fn clipboard_survives_owner_null_selection() {
    let mut t = Retention::new();
    t.copy(true, &["text/plain;charset=utf-8"], COPY_A);
    t.wait_copy_saved();
    let serial = t.key_serial(true);
    t.side(true)
        .2
        .device
        .as_ref()
        .unwrap()
        .set_selection(None, serial);
    t.pump(|_, _| true);

    t.focus(false);
    t.wait_offer(1);
    assert_eq!(
        t.b.2.offered_mimes,
        vec!["text/plain;charset=utf-8".to_owned()]
    );
    assert_eq!(t.paste("text/plain;charset=utf-8"), COPY_A);
}

/// Nothing supported is offered: nothing is copied, and the clipboard
/// empties when its owner quits.
#[test]
fn unsupported_clipboard_type_is_not_retained() {
    let mut t = Retention::new();
    t.copy(true, &["application/x-foo"], COPY_A);
    for _ in 0..10 {
        t.pump(|_, _| true);
    }
    assert!(t.side(true).2.sent_mimes.is_empty());
    assert!(!t.comp.clipboard_copy_saved());
    t.focus(false);
    t.wait_offer(1);

    t.a = None;
    t.pump(|_, b| b.selection.is_none());
    assert_eq!(t.b.2.offers.len(), 1, "no retained offer may follow");
}

/// Mutter's preference order picks the copied type; only that type is
/// offered afterwards.
#[test]
fn retained_clipboard_keeps_the_most_preferred_type() {
    let mut t = Retention::new();
    t.copy(true, &["image/jpeg", "image/png", "image/bmp"], COPY_A);
    t.wait_copy_saved();
    assert_eq!(t.side(true).2.sent_mimes, vec!["image/png".to_owned()]);
    t.focus(false);
    t.wait_offer(1);
    t.b.2.offered_mimes.clear();

    t.a = None;
    t.wait_offer(2);
    assert_eq!(t.b.2.offered_mimes, vec!["image/png".to_owned()]);
    assert_eq!(t.paste("image/png"), COPY_A);
    assert!(
        t.paste("image/jpeg").is_empty(),
        "only the saved type is served"
    );
}

/// A client selection after the take-over replaces the retained copy;
/// when that owner's source goes, its own copy is the one retained.
#[test]
fn new_client_selection_replaces_retained_copy() {
    let mut t = Retention::new();
    t.copy(true, &["text/plain;charset=utf-8"], COPY_A);
    t.wait_copy_saved();
    t.focus(false);
    t.wait_offer(1);
    t.a = None;
    t.wait_offer(2);
    // The runtime drops the quit client's window after its dispatch.
    t.manager.reconcile(&mut t.comp.state);
    t.pump(|_, _| true);
    let offers = t.b.2.offers.len();

    t.copy(false, &["text/plain"], COPY_B);
    t.wait_copy_saved();
    assert_eq!(t.b.2.sent_mimes, vec!["text/plain".to_owned()]);
    // B holds the focus, so it is offered its own selection.
    t.wait_offer(offers + 1);
    t.b.2.offered_mimes.clear();

    t.b.2.source.take().unwrap().destroy();
    t.wait_offer(offers + 2);
    assert_eq!(t.b.2.offered_mimes, vec!["text/plain".to_owned()]);
    assert_eq!(t.paste("text/plain"), COPY_B);
    assert!(
        t.paste("text/plain;charset=utf-8").is_empty(),
        "the first client's copy is gone"
    );
}

// A client's drag-and-drop through the overview (#1189): the hot corner and
// the Activities control answer the drag, a window preview it rests on is
// activated, and the end returns an overview still showing to where the drag
// began. A second client's window is the drop target; the overview itself is
// the compositor's own scene (the runtime's glue is mirrored by `apply`).

use tuna_compositor::dnd_overview::{
    DndAction, DndOverview, Hover, DND_ACTIVITIES_TIMEOUT, DND_WINDOW_SWITCH_TIMEOUT,
};
use tuna_compositor::overview::{layout_with_policy, OverviewLayout};
use tuna_compositor::windows::{TriggerAction, TriggerState, WORK_AREA_TOP};

const DRAG_OUTPUT: (i32, i32) = (1280, 800);

type Peer = (Connection, EventQueue<ClipClient>, ClipClient);

/// A native drag in flight between two windows of two clients, on a desktop
/// of three workspaces, with the compositor's view of it.
struct DragRig {
    comp: TestCompositor,
    manager: WindowManager,
    dragger: Peer,
    target: Peer,
    dragger_id: u64,
    target_id: u64,
    dnd: DndOverview,
    triggers: TriggerState,
    overview_open: bool,
    time: u32,
    base: Instant,
}

impl DragRig {
    /// Two mapped windows on workspace 0 (the dragger's above the target's)
    /// and workspaces 1 and 2 beside them. `shell`: the dragger is the
    /// supervised shell's connection.
    fn new(shell: bool) -> Self {
        let mut comp = TestCompositor::new();
        comp.state
            .add_output("tuna-0", None, DRAG_OUTPUT.0, DRAG_OUTPUT.1);
        let mut manager = comp.window_manager();
        // The clients bind wl_touch at registry time, and a wl_touch
        // created while the seat has no touch handle stays inactive
        // forever (smithay wires the resource only when a handle
        // exists), so the touchscreen must be present before either
        // client connects.
        manager.set_touch_capability(&mut comp.state, true);
        let connect = |comp: &mut TestCompositor, shell: bool| {
            let (server_stream, client_stream) = UnixStream::pair().unwrap();
            if shell {
                comp.add_shell_client(server_stream);
            } else {
                comp.add_client(server_stream);
            }
            let conn = Connection::from_socket(client_stream).unwrap();
            let mut queue = conn.new_event_queue();
            let qh = queue.handle();
            let mut client = ClipClient::default();
            conn.display().get_registry(&qh, ());
            pump_one(comp, &mut queue, &mut client, |c| c.ready());
            (conn, queue, client)
        };
        let mut target = connect(&mut comp, false);
        map_selection_client(&mut comp, &target.0, &mut target.1, &mut target.2, "target");
        manager.reconcile(&mut comp.state);
        let mut dragger = connect(&mut comp, shell);
        map_selection_client(
            &mut comp,
            &dragger.0,
            &mut dragger.1,
            &mut dragger.2,
            "dragger",
        );
        manager.reconcile(&mut comp.state);
        let id = |title: &str| {
            manager
                .model()
                .windows()
                .find(|w| w.title == title)
                .unwrap()
                .id
        };
        let (dragger_id, target_id) = (id("dragger"), id("target"));
        // GNOME's fixed workspaces: 1 and 2 exist beside the windows' 0.
        manager.model_mut().set_fixed_workspace_count(Some(3));
        assert_eq!(manager.model().workspaces(), [0, 1, 2]);
        let mut rig = Self {
            comp,
            manager,
            dragger,
            target,
            dragger_id,
            target_id,
            dnd: DndOverview::default(),
            triggers: TriggerState::default(),
            overview_open: false,
            time: 100,
            base: Instant::now(),
        };
        rig.settle();
        rig
    }

    /// Both clients have seen everything the compositor sent so far.
    fn settle(&mut self) {
        for (conn, queue, client) in [&mut self.dragger, &mut self.target] {
            client.synced = false;
            conn.display().sync(&queue.handle(), ());
            pump_one(&mut self.comp, queue, client, |c| c.synced);
        }
    }

    fn center(&self, id: u64) -> (f64, f64) {
        let rect = self.manager.geometry(id).unwrap();
        (
            f64::from(rect.loc.x) + f64::from(rect.size.w) / 2.0,
            f64::from(rect.loc.y) + f64::from(rect.size.h) / 2.0,
        )
    }

    fn motion(&mut self, (x, y): (f64, f64)) {
        self.time += 1;
        self.manager.on_input(
            &mut self.comp.state,
            ManagerInput::Motion {
                pos: (x, y).into(),
                time: self.time,
            },
        );
    }

    fn enable_touch(&mut self) {
        self.manager
            .set_touch_capability(&mut self.comp.state, true);
        self.settle();
    }

    fn touch_down(&mut self, slot: u32, (x, y): (f64, f64)) {
        self.time += 1;
        self.manager.on_input(
            &mut self.comp.state,
            ManagerInput::TouchDown {
                slot,
                pos: (x, y).into(),
                time: self.time,
            },
        );
        self.manager.on_input(
            &mut self.comp.state,
            ManagerInput::TouchFrame { time: self.time },
        );
    }

    fn touch_motion(&mut self, slot: u32, (x, y): (f64, f64)) {
        self.time += 1;
        self.manager.on_input(
            &mut self.comp.state,
            ManagerInput::TouchMotion {
                slot,
                pos: (x, y).into(),
                time: self.time,
            },
        );
        self.manager.on_input(
            &mut self.comp.state,
            ManagerInput::TouchFrame { time: self.time },
        );
    }

    fn touch_up(&mut self, slot: u32) {
        self.time += 1;
        self.manager.on_input(
            &mut self.comp.state,
            ManagerInput::TouchUp {
                slot,
                time: self.time,
            },
        );
        self.manager.on_input(
            &mut self.comp.state,
            ManagerInput::TouchFrame { time: self.time },
        );
        self.settle();
    }

    fn start_drag_with_serial(&mut self, serial: u32) {
        let (_, queue, client) = &mut self.dragger;
        let qh = queue.handle();
        let source = client.manager.as_ref().unwrap().create_data_source(&qh, ());
        source.offer("text/plain".into());
        source.set_actions(wayland_client::protocol::wl_data_device_manager::DndAction::Move);
        client.device.as_ref().unwrap().start_drag(
            Some(&source),
            client.surface.as_ref().unwrap(),
            None,
            serial,
        );
        client.source = Some(source);
        self.settle();
        assert!(self.comp.client_dnd_active(), "StartDrag must be accepted");
        assert!(self.follow().is_empty());
    }

    /// The press on the dragger's window and the `StartDrag` the real
    /// serial allows, followed by the compositor noticing the drag.
    fn start(&mut self) {
        let at = self.center(self.dragger_id);
        self.motion(at);
        self.time += 1;
        self.manager.on_input(
            &mut self.comp.state,
            ManagerInput::Button {
                button: 0x110,
                pressed: true,
                time: self.time,
            },
        );
        self.settle();
        let serial = *self.dragger.2.buttons.last().expect("real pointer serial");
        self.start_drag_with_serial(serial);
    }

    /// A touch down on the dragger's window and the `StartDrag` its real
    /// touch serial allows, followed by the compositor noticing the drag.
    fn touch_start(&mut self, slot: u32) {
        self.enable_touch();
        let at = self.center(self.dragger_id);
        self.touch_down(slot, at);
        self.settle();
        let serial = *self
            .dragger
            .2
            .touch_downs
            .last()
            .expect("real touch serial");
        self.start_drag_with_serial(serial);
    }

    fn release(&mut self) {
        self.time += 1;
        self.manager.on_input(
            &mut self.comp.state,
            ManagerInput::Button {
                button: 0x110,
                pressed: false,
                time: self.time,
            },
        );
        self.settle();
    }

    fn cancel(&mut self) {
        self.time += 1;
        assert!(self.comp.cancel_client_dnd(self.time));
        self.settle();
    }

    /// What the runtime does before anything else with a drag: notice it
    /// begin or end.
    fn follow(&mut self) -> Vec<DndAction> {
        let actions = self.dnd.sync(
            self.comp.state.client_dnd_overview_active(),
            self.manager.model().active_workspace(),
            self.overview_open,
        );
        self.apply(&actions);
        actions
    }

    fn open(&mut self, open: bool) {
        self.overview_open = open;
        self.manager.set_overview_open(open);
    }

    /// The runtime's `apply_dnd_actions`.
    fn apply(&mut self, actions: &[DndAction]) {
        for action in actions {
            match *action {
                DndAction::OpenOverview => self.open(true),
                DndAction::SwitchWorkspace(ws) => {
                    assert!(self.manager.switch_to_workspace(&mut self.comp.state, ws));
                }
                DndAction::ActivateWindow(id) => {
                    let ws = self.manager.model().window(id).unwrap().workspace;
                    if ws != self.manager.model().active_workspace() {
                        self.manager.switch_to_workspace(&mut self.comp.state, ws);
                    }
                    self.manager.focus(&mut self.comp.state, Some(id));
                    self.open(false);
                }
                DndAction::CloseOverview | DndAction::ToggleClose => self.open(false),
            }
        }
    }

    fn layout(&self) -> OverviewLayout {
        let model = self.manager.model();
        layout_with_policy(
            smithay::utils::Rectangle::new((0, 0).into(), DRAG_OUTPUT.into()),
            WORK_AREA_TOP,
            model.workspaces(),
            model.active_workspace(),
            &self.manager.overview_windows(),
            false,
        )
    }

    fn hover(&self) -> Hover {
        let pos = self.manager.client_dnd_pos(&self.comp.state);
        let activities = self.comp.state.overview_activities_at(&self.triggers, pos);
        tuna_compositor::dnd_overview::client_dnd_hover(
            activities,
            self.overview_open,
            false,
            self.manager.session_mode() == tuna_compositor::windows::SessionMode::Scroll,
            || Hover::in_overview(&self.layout(), pos, activities),
            || self.manager.window_at(pos),
        )
    }

    fn at(&self, ms: u64) -> Instant {
        self.base + Duration::from_millis(ms)
    }

    fn sync_dnd_motion(&mut self, ms: u64) -> Vec<DndAction> {
        let actions = self.dnd.motion_with_overview(
            self.hover(),
            self.manager.model().active_workspace(),
            self.at(ms),
            self.overview_open,
        );
        self.apply(&actions);
        actions
    }

    /// The drag moves to `to`, `ms` after the rig began.
    fn drag_to(&mut self, to: (f64, f64), ms: u64) -> Vec<DndAction> {
        self.motion(to);
        self.sync_dnd_motion(ms)
    }

    /// The touch drag on `slot` moves to `to`, `ms` after the rig began.
    fn touch_drag_to(&mut self, slot: u32, to: (f64, f64), ms: u64) -> Vec<DndAction> {
        self.touch_motion(slot, to);
        self.sync_dnd_motion(ms)
    }

    fn poll(&mut self, ms: u64) -> Vec<DndAction> {
        let actions = self.dnd.poll(self.hover(), self.overview_open, self.at(ms));
        self.apply(&actions);
        actions
    }

    /// What the trigger makes of the pointer reaching `to`.
    fn corner(&mut self, to: (f64, f64)) -> TriggerAction {
        self.motion(to);
        let input = ManagerInput::Motion {
            pos: to.into(),
            time: self.time,
        };
        self.comp.state.overview_trigger_action(
            &mut self.triggers,
            &input,
            self.overview_open,
            self.manager.pointer_pos(),
        )
    }

    /// What the trigger makes of touch `slot` moving to `to`.
    fn touch_corner(&mut self, slot: u32, to: (f64, f64)) -> TriggerAction {
        self.touch_motion(slot, to);
        let input = ManagerInput::TouchMotion {
            slot,
            pos: to.into(),
            time: self.time,
        };
        self.comp.state.overview_trigger_action(
            &mut self.triggers,
            &input,
            self.overview_open,
            self.manager.pointer_pos(),
        )
    }

    /// What the trigger makes of pressure against the corner's barrier.
    fn pressure(&mut self) -> TriggerAction {
        let input = ManagerInput::CornerPressure {
            pos: (0.0, 3.0).into(),
            time: self.time,
        };
        self.comp.state.overview_trigger_action(
            &mut self.triggers,
            &input,
            self.overview_open,
            self.manager.pointer_pos(),
        )
    }

    fn preview_center(&self, id: u64) -> (f64, f64) {
        let preview = self
            .layout()
            .previews
            .into_iter()
            .find(|p| p.id == id && p.active)
            .expect("the window has a preview on the active card");
        let rect = preview.rect;
        (
            f64::from(rect.loc.x) + f64::from(rect.size.w) / 2.0,
            f64::from(rect.loc.y) + f64::from(rect.size.h) / 2.0,
        )
    }

    /// Inside the thumbnail of workspace `ws`, clear of its miniatures.
    fn thumbnail_corner(&self, ws: u32) -> (f64, f64) {
        let rect = self
            .layout()
            .thumbnails
            .into_iter()
            .find(|t| t.workspace == ws)
            .expect("a thumbnail per workspace")
            .rect;
        (f64::from(rect.loc.x) + 1.0, f64::from(rect.loc.y) + 1.0)
    }
}

#[test]
fn a_client_drag_opens_the_hot_corner_even_where_only_pressure_does() {
    let mut rig = DragRig::new(false);
    // A native seat opens its corner by pressure alone.
    rig.triggers.set_pressure_only(true);
    assert_eq!(rig.corner((2.0, 3.0)), TriggerAction::None);
    rig.start();
    assert!(rig.comp.state.client_dnd_overview_active());
    // The drag holds the pointer: hovering the corner is what opens it.
    assert_eq!(rig.corner((400.0, 400.0)), TriggerAction::None);
    assert_eq!(rig.corner((2.0, 3.0)), TriggerAction::Open);
    // Only the corner: not its surroundings, not an open overview, not a
    // corner GNOME's setting took away.
    assert_eq!(rig.corner((20.0, 3.0)), TriggerAction::None);
    rig.open(true);
    assert_eq!(rig.corner((2.0, 3.0)), TriggerAction::None);
    rig.open(false);
    rig.triggers.set_hot_corner(false);
    assert_eq!(rig.corner((2.0, 3.0)), TriggerAction::None);
    rig.triggers.set_hot_corner(true);
    // The pressure that follows the hover (the pointer pushing on into
    // the barrier) opens a closed overview but never closes the open one.
    assert_eq!(rig.pressure(), TriggerAction::Toggle);
    rig.open(true);
    assert_eq!(rig.pressure(), TriggerAction::None);
    rig.open(false);
    // When the drag is over, the corner is pressure's again.
    rig.cancel();
    assert!(!rig.comp.client_dnd_active());
    assert_eq!(rig.corner((2.0, 3.0)), TriggerAction::None);
    rig.open(true);
    assert_eq!(rig.pressure(), TriggerAction::Toggle);
}

#[test]
fn the_shells_own_drags_are_not_the_overviews() {
    // The dash and the app grid drag inside the overview: the supervised
    // shell's drags never open the corner, arm a timer or end the overview.
    let mut rig = DragRig::new(true);
    rig.triggers.set_pressure_only(true);
    rig.start();
    assert!(rig.comp.client_dnd_active());
    assert!(!rig.comp.state.client_dnd_overview_active());
    assert_eq!(rig.corner((2.0, 3.0)), TriggerAction::None);
    rig.open(true);
    assert!(rig.drag_to((40.0, 10.0), 0).is_empty());
    assert_eq!(rig.dnd.deadline(), None);
    rig.cancel();
    assert!(rig.follow().is_empty(), "the overview stays open");
    assert!(!rig.dnd.active());
    assert!(rig.overview_open);
}

#[test]
fn a_drag_resting_on_the_activities_button_opens_the_overview() {
    let mut rig = DragRig::new(false);
    rig.start();
    // Off the button: nothing waits.
    assert!(rig.drag_to((400.0, 10.0), 0).is_empty());
    assert_eq!(rig.dnd.deadline(), None);
    // Onto the button: GNOME waits 250 ms from the last motion over it.
    let wait = DND_ACTIVITIES_TIMEOUT.as_millis() as u64;
    assert!(rig.drag_to((40.0, 10.0), 1_000).is_empty());
    assert!(rig.drag_to((50.0, 12.0), 1_200).is_empty());
    assert!(rig.poll(1_200 + wait - 1).is_empty());
    assert!(!rig.overview_open);
    assert_eq!(rig.poll(1_200 + wait), [DndAction::OpenOverview]);
    assert!(rig.overview_open);
    // Resting on it again with the overview showing closes it (GNOME's
    // handleDragOver toggles).
    assert!(rig.drag_to((400.0, 400.0), 2_000).is_empty());
    assert!(rig.drag_to((40.0, 10.0), 2_100).is_empty());
    assert_eq!(rig.poll(2_100 + wait), [DndAction::ToggleClose]);
    assert!(!rig.overview_open);
    // Leaving the button first cancels it.
    let mut rig = DragRig::new(false);
    rig.start();
    rig.drag_to((40.0, 10.0), 0);
    rig.drag_to((400.0, 400.0), 100);
    assert!(rig.poll(10_000).is_empty());
    assert!(!rig.overview_open);
}

#[test]
fn a_drag_resting_in_the_hot_corner_is_not_a_rest_on_the_button() {
    let mut rig = DragRig::new(false);
    rig.start();
    // The corner sits above the button: it opens the overview, and the
    // drag staying there must not then close it as a rest on the button.
    assert_eq!(rig.corner((2.0, 3.0)), TriggerAction::Open);
    rig.open(true);
    assert!(rig.drag_to((2.0, 3.0), 0).is_empty());
    assert_eq!(rig.dnd.deadline(), None);
    assert!(rig.poll(10_000).is_empty());
    assert!(rig.overview_open);
}

#[test]
fn a_drag_resting_on_a_window_preview_activates_that_window() {
    let mut rig = DragRig::new(false);
    rig.start();
    assert_eq!(rig.manager.model().focused(), Some(rig.dragger_id));
    rig.open(true);
    let target_id = rig.target_id;
    let preview = rig.preview_center(target_id);
    let wait = DND_WINDOW_SWITCH_TIMEOUT.as_millis() as u64;
    assert!(rig.drag_to(preview, 100).is_empty());
    // Moving within the preview does not restart the wait.
    assert!(rig.drag_to((preview.0 + 1.0, preview.1), 400).is_empty());
    assert!(rig.poll(100 + wait - 1).is_empty());
    assert!(rig.overview_open);
    assert_eq!(rig.poll(100 + wait), [DndAction::ActivateWindow(target_id)]);
    // The window is up, raised, and the overview gone.
    assert!(!rig.overview_open);
    assert_eq!(rig.manager.model().focused(), Some(target_id));
    assert_eq!(rig.manager.stacking_order().last(), Some(&target_id));
    // The drop lands on it.
    let at = rig.center(target_id);
    rig.motion(at);
    rig.settle();
    let client = &rig.target.2;
    assert_eq!(
        client.drag_enters.last().map(|e| e.0.clone()),
        client.surface.clone(),
        "the activated window is the drag's target"
    );
    let offer = client.drag_enters.last().unwrap().3.clone().unwrap();
    offer.accept(client.drag_enter_serial.unwrap(), Some("text/plain".into()));
    offer.set_actions(
        wayland_client::protocol::wl_data_device_manager::DndAction::Move,
        wayland_client::protocol::wl_data_device_manager::DndAction::Move,
    );
    rig.settle();
    rig.release();
    assert_eq!(rig.target.2.drops, 1);
    assert!(!rig.comp.client_dnd_active());
    // The overview is gone: the drop stays where the window is.
    assert!(rig.follow().is_empty());
    assert_eq!(rig.manager.model().active_workspace(), 0);
}

#[test]
fn client_dnd_edge_scrolls_the_strip_after_the_edge_dwell() {
    let mut rig = DragRig::new(false);
    rig.start();
    rig.manager.set_strip_preferences(
        &mut rig.comp.state,
        16,
        vec![1.0],
        tuna_compositor::windows::CenterFocusedColumn::Never,
    );
    rig.manager.set_scroll(&mut rig.comp.state, true);
    for (keycode, pressed) in [
        (tuna_compositor::windows::SUPER_LEFT_KEYCODE, true),
        (tuna_compositor::windows::R_KEYCODE, true),
        (tuna_compositor::windows::R_KEYCODE, false),
        (tuna_compositor::windows::SUPER_LEFT_KEYCODE, false),
    ] {
        rig.manager.on_input(
            &mut rig.comp.state,
            ManagerInput::Key {
                keycode,
                pressed,
                time: rig.time,
            },
        );
    }
    rig.manager.scroll_strip_view(&mut rig.comp.state, 10_000.0);
    let before = rig.manager.strip_offset();
    assert!(
        before > 0.0,
        "the strip must overflow to test edge scrolling"
    );

    rig.motion((1.0, 400.0));
    rig.manager.set_client_dnd_edge(&rig.comp.state, true);
    for _ in 0..5 {
        rig.manager.step_strip_view_with_pointer_dt(0.0, 0.05);
    }

    assert!(
        rig.manager.strip_offset() < before,
        "a client drag at the left edge should scroll the strip after 100 ms"
    );
}

#[test]
fn a_client_drag_hovering_a_scroll_window_activates_it() {
    let mut rig = DragRig::new(false);
    rig.manager.set_strip_preferences(
        &mut rig.comp.state,
        16,
        Vec::new(),
        tuna_compositor::windows::CenterFocusedColumn::Never,
    );
    rig.manager.set_scroll(&mut rig.comp.state, true);
    rig.start();
    assert_eq!(rig.manager.model().focused(), Some(rig.dragger_id));
    let target_at = rig.center(rig.target_id);
    assert_eq!(rig.manager.window_at(target_at.into()), Some(rig.target_id));

    assert_eq!(
        rig.drag_to(target_at, 100),
        [DndAction::ActivateWindow(rig.target_id)]
    );
    assert_eq!(rig.manager.model().focused(), Some(rig.target_id));
    assert!(rig
        .drag_to((target_at.0 + 1.0, target_at.1), 101)
        .is_empty());
}

#[test]
fn a_preview_the_pointer_leaves_never_activates() {
    let mut rig = DragRig::new(false);
    rig.start();
    rig.open(true);
    let preview = rig.preview_center(rig.target_id);
    let wait = DND_WINDOW_SWITCH_TIMEOUT.as_millis() as u64;
    rig.drag_to(preview, 0);
    rig.drag_to((640.0, 790.0), 700);
    assert!(rig.poll(wait + 100).is_empty());
    assert!(rig.overview_open);
    assert_eq!(rig.manager.model().focused(), Some(rig.dragger_id));
}

#[test]
fn the_window_under_a_stationary_drag_takes_it_when_the_overview_closes() {
    let mut rig = DragRig::new(false);
    rig.start();
    rig.open(true);
    let at = rig.center(rig.target_id);
    rig.drag_to(at, 0);
    rig.settle();
    assert!(
        rig.target.2.drag_enters.is_empty(),
        "previews are not windows: nothing is entered in the overview"
    );
    // The target is raised (a click on its preview), the overview closes,
    // and the pointer never moves.
    let id = rig.target_id;
    rig.manager.focus(&mut rig.comp.state, Some(id));
    rig.open(false);
    rig.manager.repick_pointer_window(&mut rig.comp.state);
    rig.settle();
    assert_eq!(
        rig.target.2.drag_enters.last().map(|e| e.0.clone()),
        rig.target.2.surface.clone(),
        "the window now beneath the drag is its target"
    );
}

#[test]
fn hovering_a_thumbnail_activates_its_workspace() {
    let mut rig = DragRig::new(false);
    rig.start();
    rig.open(true);
    assert_eq!(rig.layout().thumbnails.len(), 3);
    // No timer: GNOME switches as the drag enters the thumbnail.
    let two = rig.thumbnail_corner(2);
    assert_eq!(rig.drag_to(two, 0), [DndAction::SwitchWorkspace(2)]);
    assert_eq!(rig.manager.model().active_workspace(), 2);
    // Still inside it: nothing more. Another thumbnail: that workspace.
    assert!(rig.drag_to((two.0 + 1.0, two.1), 10).is_empty());
    let one = rig.thumbnail_corner(1);
    assert_eq!(rig.drag_to(one, 20), [DndAction::SwitchWorkspace(1)]);
    assert_eq!(rig.manager.model().active_workspace(), 1);
}

fn the_end_of_a_drag_returns_to_where_it_began(drop: bool) {
    let mut rig = DragRig::new(false);
    rig.start();
    rig.open(true);
    let two = rig.thumbnail_corner(2);
    assert_eq!(rig.drag_to(two, 0), [DndAction::SwitchWorkspace(2)]);
    assert_eq!(rig.manager.model().active_workspace(), 2);
    if drop {
        rig.release();
    } else {
        rig.cancel();
    }
    assert!(!rig.comp.client_dnd_active());
    assert_eq!(
        rig.follow(),
        [DndAction::SwitchWorkspace(0), DndAction::CloseOverview]
    );
    assert_eq!(rig.manager.model().active_workspace(), 0);
    assert!(!rig.overview_open);
    assert!(!rig.dnd.active());
}

#[test]
fn cancelling_a_drag_returns_to_the_starting_workspace() {
    the_end_of_a_drag_returns_to_where_it_began(false);
}

#[test]
fn dropping_a_drag_returns_to_the_starting_workspace() {
    the_end_of_a_drag_returns_to_where_it_began(true);
}

#[test]
fn a_touch_drag_opens_the_hot_corner_activates_a_preview_and_drops_stationary() {
    let mut rig = DragRig::new(false);
    rig.triggers.set_pressure_only(true);
    // Keep the pointer parked far away so nothing can read pointer_pos.
    rig.motion((640.0, 790.0));
    rig.touch_start(0);
    assert!(rig.comp.state.client_dnd_overview_active());
    let pos = rig.manager.client_dnd_pos(&rig.comp.state);
    assert_eq!((pos.x, pos.y), rig.center(rig.dragger_id));
    // Touching the hot corner with an active touch drag opens the overview.
    assert_eq!(rig.touch_corner(0, (400.0, 400.0)), TriggerAction::None);
    assert_eq!(rig.touch_corner(0, (2.0, 3.0)), TriggerAction::Open);
    rig.open(true);
    // Resting 750 ms on the target window's preview activates it and closes the overview.
    let target_id = rig.target_id;
    let preview = rig.preview_center(target_id);
    let wait = DND_WINDOW_SWITCH_TIMEOUT.as_millis() as u64;
    assert!(rig.touch_drag_to(0, preview, 100).is_empty());
    assert!(rig
        .touch_drag_to(0, (preview.0 + 1.0, preview.1), 400)
        .is_empty());
    assert!(rig.poll(100 + wait - 1).is_empty());
    assert_eq!(rig.poll(100 + wait), [DndAction::ActivateWindow(target_id)]);
    assert!(!rig.overview_open);
    assert_eq!(rig.manager.model().focused(), Some(target_id));
    // Without moving the finger, repicking enters the uncovered target window.
    rig.manager.repick_pointer_window(&mut rig.comp.state);
    rig.settle();
    let client = &rig.target.2;
    assert_eq!(
        client.drag_enters.last().map(|e| e.0.clone()),
        client.surface.clone(),
        "the activated window receives the stationary touch drag"
    );
    let offer = client.drag_enters.last().unwrap().3.clone().unwrap();
    offer.accept(client.drag_enter_serial.unwrap(), Some("text/plain".into()));
    offer.set_actions(
        wayland_client::protocol::wl_data_device_manager::DndAction::Move,
        wayland_client::protocol::wl_data_device_manager::DndAction::Move,
    );
    rig.settle();
    rig.touch_up(0);
    assert_eq!(rig.target.2.drops, 1);
    assert!(!rig.comp.client_dnd_active());
}

#[test]
fn a_touch_drag_toggles_activities_switches_thumbnails_and_returns_on_drop() {
    let mut rig = DragRig::new(false);
    rig.motion((640.0, 790.0));
    rig.touch_start(0);
    let wait = DND_ACTIVITIES_TIMEOUT.as_millis() as u64;
    // Resting 250 ms on Activities opens, then leaving and returning closes.
    assert!(rig.touch_drag_to(0, (40.0, 10.0), 1_000).is_empty());
    assert!(rig.poll(1_000 + wait - 1).is_empty());
    assert_eq!(rig.poll(1_000 + wait), [DndAction::OpenOverview]);
    assert!(rig.overview_open);
    assert!(rig.touch_drag_to(0, (400.0, 400.0), 2_000).is_empty());
    assert!(rig.touch_drag_to(0, (40.0, 10.0), 2_100).is_empty());
    assert_eq!(rig.poll(2_100 + wait), [DndAction::ToggleClose]);
    assert!(!rig.overview_open);
    // Reopen, switch workspace via thumbnail, and drop to return to workspace 0.
    assert!(rig.touch_drag_to(0, (400.0, 400.0), 3_000).is_empty());
    assert!(rig.touch_drag_to(0, (40.0, 10.0), 3_100).is_empty());
    assert_eq!(rig.poll(3_100 + wait), [DndAction::OpenOverview]);
    let two = rig.thumbnail_corner(2);
    assert_eq!(
        rig.touch_drag_to(0, two, 3_500),
        [DndAction::SwitchWorkspace(2)]
    );
    assert_eq!(rig.manager.model().active_workspace(), 2);
    rig.touch_up(0);
    assert!(!rig.comp.client_dnd_active());
    assert_eq!(
        rig.follow(),
        [DndAction::SwitchWorkspace(0), DndAction::CloseOverview]
    );
    assert_eq!(rig.manager.model().active_workspace(), 0);
    assert!(!rig.overview_open);
}

#[test]
fn a_touch_drag_ignores_a_second_fingers_corner_motion() {
    let mut rig = DragRig::new(false);
    rig.triggers.set_pressure_only(true);
    rig.touch_start(0);
    rig.touch_down(1, (400.0, 400.0));
    rig.settle();
    assert_eq!(rig.touch_corner(1, (2.0, 3.0)), TriggerAction::None);
    assert_eq!(rig.touch_corner(0, (2.0, 3.0)), TriggerAction::Open);
    rig.touch_up(1);
    rig.touch_up(0);
}

/// ADR 0020: while the share confirmation is up, no client draws over it. A
/// drag icon and a cursor image, both drawn over every layer surface and of
/// any size, are left out; the shell's own cursor stays.
#[test]
fn a_share_prompt_is_not_covered_by_a_drag_icon_or_a_client_cursor() {
    use smithay::input::pointer::CursorImageStatus;
    use smithay::reexports::wayland_server::Resource;
    use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::Layer as ClientLayer;

    let mut rig = DragRig::new(false);
    let at = rig.center(rig.dragger_id);
    rig.motion(at);
    rig.time += 1;
    rig.manager.on_input(
        &mut rig.comp.state,
        ManagerInput::Button {
            button: 0x110,
            pressed: true,
            time: rig.time,
        },
    );
    rig.settle();
    let serial = *rig.dragger.2.buttons.last().expect("real pointer serial");
    {
        let (_, queue, client) = &mut rig.dragger;
        let qh = queue.handle();
        let source = client.manager.as_ref().unwrap().create_data_source(&qh, ());
        let icon = client.compositor.as_ref().unwrap().create_surface(&qh, ());
        client.device.as_ref().unwrap().start_drag(
            Some(&source),
            client.surface.as_ref().unwrap(),
            Some(&icon),
            serial,
        );
        client.source = Some(source);
    }
    rig.settle();
    assert!(rig.comp.client_dnd_active());
    assert!(rig.comp.state.drawn_dnd_icon().is_some(), "drawn as usual");

    // A client's surface as its cursor, and the shell's.
    let app = rig.comp.state.toplevels()[0].wl_surface().clone();
    let image = CursorImageStatus::Surface(app.clone());
    let drawn = |comp: &TestCompositor| match comp.state.drawn_cursor_image(&image) {
        CursorImageStatus::Surface(surface) => Some(surface.id()),
        _ => None,
    };
    assert_eq!(drawn(&rig.comp), Some(app.id()));

    let (server_stream, client_stream) = UnixStream::pair().unwrap();
    rig.comp.add_shell_client(server_stream);
    let conn = Connection::from_socket(client_stream).unwrap();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut shell = ClipClient::default();
    conn.display().get_registry(&qh, ());
    pump_one(&mut rig.comp, &mut queue, &mut shell, |c| c.ready());
    let surface = shell.compositor.as_ref().unwrap().create_surface(&qh, ());
    let prompt = shell.layer_shell.as_ref().unwrap().get_layer_surface(
        &surface,
        None,
        ClientLayer::Overlay,
        tuna_shell_control::SHARE_PROMPT_NAMESPACE.to_owned(),
        &qh,
        (),
    );
    conn.display().sync(&qh, ());
    pump_one(&mut rig.comp, &mut queue, &mut shell, |c| c.synced);
    assert!(rig.comp.state.drawn_dnd_icon().is_none());
    assert_eq!(drawn(&rig.comp), None);

    prompt.destroy();
    shell.synced = false;
    conn.display().sync(&qh, ());
    pump_one(&mut rig.comp, &mut queue, &mut shell, |c| c.synced);
    assert!(
        rig.comp.state.drawn_dnd_icon().is_some(),
        "the drag goes on"
    );
    assert_eq!(drawn(&rig.comp), Some(app.id()));
}
