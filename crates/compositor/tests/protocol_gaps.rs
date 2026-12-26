//! The GNOME 51 protocols Tuna Desktop added to close P-SY-06's gaps (#89):
//! presentation-time, fifo, keyboard-shortcuts-inhibit, xdg-dialog,
//! xdg-foreign, xdg-system-bell, xdg-toplevel-tag, ext-background-effect,
//! linux-drm-syncobj, text-input-v3 version 2 and xdg-toplevel-drag, driven
//! by a real client against the headless compositor.

use std::collections::HashMap;
use std::os::unix::net::UnixStream;

use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};
use smithay::utils::{Logical, Rectangle};
use tuna_compositor::control::ControlHub;
use tuna_compositor::osk::InputPanel;
use tuna_compositor::state::{StateModel, TokenStore};
use tuna_compositor::windows::{
    LayoutMode, ManagerInput, TileSide, WindowLayout, WindowManager, ESCAPE_KEYCODE,
    PAGE_DOWN_KEYCODE, SUPER_LEFT_KEYCODE,
};
use tuna_compositor::{TestCompositor, SEAT_NAME};
use tuna_shell_control::{
    decode_frame, encode_frame, Message, ProtocolVersion, TextFieldFocus, CURRENT_VERSION,
};
use wayland_client::{
    protocol::{
        wl_callback::{self, WlCallback},
        wl_compositor::WlCompositor,
        wl_registry::{self, WlRegistry},
        wl_seat::WlSeat,
        wl_subcompositor::WlSubcompositor,
        wl_surface::WlSurface,
        wl_touch::{self, WlTouch},
    },
    Connection, Dispatch, EventQueue, QueueHandle,
};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1::{self, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::{self, ExtBackgroundEffectSurfaceV1},
};
use wayland_protocols::wp::commit_timing::v1::client::{
    wp_commit_timer_v1::WpCommitTimerV1, wp_commit_timing_manager_v1::WpCommitTimingManagerV1,
};
use wayland_protocols::wp::fifo::v1::client::{
    wp_fifo_manager_v1::WpFifoManagerV1, wp_fifo_v1::WpFifoV1,
};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
    zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1,
    zwp_keyboard_shortcuts_inhibitor_v1::{self, ZwpKeyboardShortcutsInhibitorV1},
};
use wayland_protocols::wp::presentation_time::client::{
    wp_presentation::{self, WpPresentation},
    wp_presentation_feedback::{self, WpPresentationFeedback},
};
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::ZwpTextInputManagerV3, zwp_text_input_v3::ZwpTextInputV3,
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport,
    wp_viewporter::{self, WpViewporter},
};
use wayland_protocols::xdg::dialog::v1::client::{
    xdg_dialog_v1::XdgDialogV1, xdg_wm_dialog_v1::XdgWmDialogV1,
};
use wayland_protocols::xdg::foreign::zv1::client::{
    zxdg_exported_v1::{self, ZxdgExportedV1},
    zxdg_exporter_v1::ZxdgExporterV1,
    zxdg_imported_v1::{self, ZxdgImportedV1},
    zxdg_importer_v1::ZxdgImporterV1,
};
use wayland_protocols::xdg::foreign::zv2::client::{
    zxdg_exported_v2::{self, ZxdgExportedV2},
    zxdg_exporter_v2::ZxdgExporterV2,
    zxdg_imported_v2::{self, ZxdgImportedV2},
    zxdg_importer_v2::ZxdgImporterV2,
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};
use wayland_protocols::xdg::system_bell::v1::client::xdg_system_bell_v1::XdgSystemBellV1;
use wayland_protocols::xdg::toplevel_tag::v1::client::xdg_toplevel_tag_manager_v1::XdgToplevelTagManagerV1;

#[path = "support/background_effect_boundaries.rs"]
mod background_effect_boundaries;

const ROUNDS: usize = 10;

/// What a feedback object (by its tag) was told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Presented { seq: u64, refresh: u32 },
    Discarded,
}

#[derive(Default)]
struct Client {
    frames: usize,
    globals: HashMap<String, (u32, u32)>,
    clock_id: Option<u32>,
    fates: HashMap<u32, Fate>,
    /// Presented feedback's (tv_sec, tv_nsec, flags), by tag.
    presented_at: HashMap<u32, (u64, u32, u32)>,
    inhibitor_active: Option<bool>,
    handle: Option<String>,
    /// xdg_imported destroyed events received (either version).
    imports_destroyed: usize,
    /// ext_background_effect_manager_v1 capabilities, as sent.
    background_effects: Option<u32>,
    /// What the drag-and-drop objects heard (xdg-toplevel-drag tests).
    drag: DragLog,
    /// Order of presentation vs frame-callback events received.
    event_order: Vec<&'static str>,
    /// The last xdg_toplevel configure: its size, and whether maximized.
    configured: Option<((i32, i32), bool)>,
}

impl Dispatch<WlCallback, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.frames += 1;
            state.event_order.push("frame_done");
        }
    }
}

impl Client {
    fn bind<I>(&self, registry: &WlRegistry, qh: &QueueHandle<Self>, version: u32) -> I
    where
        I: wayland_client::Proxy + 'static,
        Self: Dispatch<I, ()>,
    {
        let (name, offered) = self.globals[I::interface().name];
        registry.bind(name, version.min(offered), qh, ())
    }
}

impl Dispatch<WlRegistry, ()> for Client {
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

impl Dispatch<XdgToplevel, ()> for Client {
    fn event(
        state: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure {
            width,
            height,
            states,
        } = event
        {
            let maximized = (xdg_toplevel::State::Maximized as u32).to_ne_bytes();
            state.configured = Some((
                (width, height),
                states.as_chunks::<4>().0.contains(&maximized),
            ));
        }
    }
}

impl Dispatch<WpPresentation, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WpPresentation,
        event: wp_presentation::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_presentation::Event::ClockId { clk_id } = event {
            state.clock_id = Some(clk_id);
        }
    }
}

impl Dispatch<WpPresentationFeedback, u32> for Client {
    fn event(
        state: &mut Self,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        tag: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wp_presentation_feedback::Event::Presented {
                refresh,
                seq_hi,
                seq_lo,
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
                flags,
            } => {
                let seq = (u64::from(seq_hi) << 32) | u64::from(seq_lo);
                state.fates.insert(*tag, Fate::Presented { seq, refresh });
                state.event_order.push("presented");
                let sec = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
                let flags = match flags {
                    wayland_client::WEnum::Value(kind) => kind.bits(),
                    wayland_client::WEnum::Unknown(bits) => bits,
                };
                state.presented_at.insert(*tag, (sec, tv_nsec, flags));
            }
            wp_presentation_feedback::Event::Discarded => {
                state.fates.insert(*tag, Fate::Discarded);
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpKeyboardShortcutsInhibitorV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ZwpKeyboardShortcutsInhibitorV1,
        event: zwp_keyboard_shortcuts_inhibitor_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Active => {
                state.inhibitor_active = Some(true)
            }
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Inactive => {
                state.inhibitor_active = Some(false)
            }
            _ => {}
        }
    }
}

impl Dispatch<ZxdgExportedV2, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ZxdgExportedV2,
        event: zxdg_exported_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_exported_v2::Event::Handle { handle } = event {
            state.handle = Some(handle);
        }
    }
}

impl Dispatch<ZxdgExportedV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ZxdgExportedV1,
        event: zxdg_exported_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_exported_v1::Event::Handle { handle } = event {
            state.handle = Some(handle);
        }
    }
}

impl Dispatch<ZxdgImportedV2, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ZxdgImportedV2,
        event: zxdg_imported_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_imported_v2::Event::Destroyed = event {
            state.imports_destroyed += 1;
        }
    }
}

impl Dispatch<ZxdgImportedV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ZxdgImportedV1,
        event: zxdg_imported_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_imported_v1::Event::Destroyed = event {
            state.imports_destroyed += 1;
        }
    }
}

impl Dispatch<ExtBackgroundEffectManagerV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &ExtBackgroundEffectManagerV1,
        event: ext_background_effect_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_background_effect_manager_v1::Event::Capabilities {
            flags: wayland_client::WEnum::Value(flags),
        } = event
        {
            state.background_effects = Some(flags.bits());
        }
    }
}

wayland_client::delegate_noop!(Client: WpViewporter);
wayland_client::delegate_noop!(Client: WpViewport);
wayland_client::delegate_noop!(Client: ignore WlCompositor);
wayland_client::delegate_noop!(Client: ignore WlSurface);
wayland_client::delegate_noop!(Client: ignore WlSeat);
wayland_client::delegate_noop!(Client: ignore WpFifoManagerV1);
wayland_client::delegate_noop!(Client: ignore WpFifoV1);
wayland_client::delegate_noop!(Client: ignore WpCommitTimingManagerV1);
wayland_client::delegate_noop!(Client: ignore WpCommitTimerV1);
wayland_client::delegate_noop!(Client: ignore ZwpKeyboardShortcutsInhibitManagerV1);
wayland_client::delegate_noop!(Client: ignore XdgSystemBellV1);
wayland_client::delegate_noop!(Client: ignore XdgWmDialogV1);
wayland_client::delegate_noop!(Client: ignore XdgDialogV1);
wayland_client::delegate_noop!(Client: ignore XdgToplevelTagManagerV1);
wayland_client::delegate_noop!(Client: ignore ZxdgExporterV2);
wayland_client::delegate_noop!(Client: ignore ZxdgImporterV2);
wayland_client::delegate_noop!(Client: ignore ZxdgExporterV1);
wayland_client::delegate_noop!(Client: ignore ZxdgImporterV1);
wayland_client::delegate_noop!(Client: ignore ExtBackgroundEffectSurfaceV1);
wayland_client::delegate_noop!(Client: ignore wayland_client::protocol::wl_region::WlRegion);
wayland_client::delegate_noop!(Client: ignore ZwpTextInputManagerV3);
wayland_client::delegate_noop!(Client: ignore ZwpTextInputV3);

struct Peer {
    _conn: Connection,
    queue: EventQueue<Client>,
    registry: WlRegistry,
    client: Client,
    socket: UnixStream,
}

impl Peer {
    fn qh(&self) -> QueueHandle<Client> {
        self.queue.handle()
    }

    fn bind<I>(&self, version: u32) -> I
    where
        I: wayland_client::Proxy + 'static,
        Client: Dispatch<I, ()>,
    {
        self.client.bind(&self.registry, &self.qh(), version)
    }
}

/// A compositor with one 60 Hz output, as the nested session has.
fn compositor() -> (TestCompositor, WindowManager) {
    let mut comp = TestCompositor::new();
    let output = Output::new(
        "tuna-0".to_owned(),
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
    output.change_current_state(Some(mode), None, None, Some((0, 0).into()));
    comp.state.add_output("tuna-0", Some(output), 1280, 800);
    let manager = comp.window_manager();
    (comp, manager)
}

fn connect(comp: &mut TestCompositor, manager: &mut WindowManager) -> Peer {
    let (server, stream) = UnixStream::pair().unwrap();
    let socket = stream.try_clone().unwrap();
    comp.add_client(server);
    let conn = Connection::from_socket(stream).unwrap();
    let queue = conn.new_event_queue();
    let registry = conn.display().get_registry(&queue.handle(), ());
    let mut peer = Peer {
        _conn: conn,
        queue,
        registry,
        client: Client::default(),
        socket,
    };
    pump(comp, manager, &mut [&mut peer]);
    peer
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

/// Map a toplevel titled `title`; returns its surface and role.
fn window(peer: &mut Peer, title: &str) -> (WlSurface, XdgToplevel) {
    let qh = peer.qh();
    let compositor: WlCompositor = peer.bind(6);
    let wm: XdgWmBase = peer.bind(6);
    let surface = compositor.create_surface(&qh, ());
    let xdg = wm.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_title(title.into());
    surface.commit();
    // The protocol objects live with the connection.
    std::mem::forget((compositor, wm, xdg));
    (surface, toplevel)
}

fn id_of(manager: &WindowManager, title: &str) -> u64 {
    manager
        .model()
        .windows()
        .find(|w| w.title == title)
        .map(|w| w.id)
        .expect("window mapped")
}

fn focused_title(manager: &WindowManager) -> Option<String> {
    let id = manager.model().focused()?;
    manager
        .model()
        .windows()
        .find(|w| w.id == id)
        .map(|w| w.title.clone())
}

fn key(manager: &mut WindowManager, comp: &mut TestCompositor, keycode: u32, pressed: bool) {
    manager.on_input(
        &mut comp.state,
        ManagerInput::Key {
            keycode,
            pressed,
            time: 5000,
        },
    );
}

fn chord(manager: &mut WindowManager, comp: &mut TestCompositor, keycode: u32) {
    key(manager, comp, SUPER_LEFT_KEYCODE, true);
    key(manager, comp, keycode, true);
    key(manager, comp, keycode, false);
    key(manager, comp, SUPER_LEFT_KEYCODE, false);
}

/// No output has variable refresh rate.
static FIXED: Varying = Varying {
    primary: false,
    shown: Vec::new(),
};

/// What the outputs' next refreshes owe the clients among `roots`.
fn refresh_work<'a>(
    roots: &'a [smithay::reexports::wayland_server::protocol::wl_surface::WlSurface],
    drawn: &'a [smithay::reexports::wayland_server::protocol::wl_surface::WlSurface],
    throttled: &'a [smithay::reexports::wayland_server::protocol::wl_surface::WlSurface],
) -> tuna_compositor::frame_timing::RefreshWork<'a> {
    tuna_compositor::frame_timing::RefreshWork {
        roots,
        drawn,
        throttled,
        varying: &FIXED,
    }
}

#[test]
fn a_frame_request_without_pixel_damage_keeps_native_refresh_work_pending() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let (surface, _toplevel) = window(&mut peer, "idle client");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let roots = tuna_compositor::frame_timing::frame_roots(&comp.state, &manager);
    assert!(!tuna_compositor::frame_timing::pending_frame_work(&roots));
    let _callback = surface.frame(&peer.qh(), ());
    // No buffer attachment or damage: this is a request for pacing alone.
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(tuna_compositor::frame_timing::pending_frame_work(&roots));
    let work = |drawn, throttled| refresh_work(&roots, drawn, throttled);
    assert!(
        work(&[], &[]).owed_by(&[], true),
        "callback-only pacing remains owed even without visible presentation"
    );
    assert!(
        !work(&[], &[]).owed_by(&[], false),
        "a window no output draws is the primary's to pace, not every output's"
    );
    assert!(
        !work(&[], &roots).owed_by(&[], true),
        "a hidden window's callback waits for its beat, not a scanout"
    );
    assert!(
        !work(&roots, &roots).owed_by(&roots, true),
        "an occluded window on the active workspace is drawn yet waits for its beat"
    );
    // Drawn on one output of two (Mutter 51 emits its callbacks for its
    // primary stage view only): that output repaints, the other sleeps.
    assert!(
        work(&roots, &[]).owed_by(&roots, false),
        "the secondary drawing the window owes its frame"
    );
    assert!(
        !work(&roots, &[]).owed_by(&[], true),
        "the primary does not repaint for a window the secondary draws"
    );
    assert!(
        !work(&roots, &[]).owed_by(&[], false),
        "an output not drawing the window does not repaint for its frame request"
    );
    assert_eq!(peer.client.frames, 0);
    let output = comp.state.primary_output().unwrap();
    for root in &roots {
        smithay::desktop::utils::send_frames_surface_tree(
            root,
            &output,
            std::time::Duration::from_millis(20),
            Some(std::time::Duration::ZERO),
            |_, _| Some(output.clone()),
        );
    }
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(peer.client.frames, 1);
    assert!(!tuna_compositor::frame_timing::pending_frame_work(&roots));
}

#[test]
fn presentation_feedback_reports_the_frame_that_drew_the_window() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let presentation: WpPresentation = peer.bind(2);
    let (surface, _toplevel) = window(&mut peer, "video");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        peer.client.clock_id,
        Some(libc::CLOCK_MONOTONIC as u32),
        "Mutter reports on CLOCK_MONOTONIC"
    );

    let _feedback = presentation.feedback(&surface, &peer.qh(), 1);
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(peer.client.fates.is_empty(), "nothing drawn yet");
    let roots = tuna_compositor::frame_timing::frame_roots(&comp.state, &manager);
    assert!(tuna_compositor::frame_timing::pending_frame_work(&roots));

    tuna_compositor::frame_timing::present_nested_frame(&mut comp.state, &manager, false, 42);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        peer.client.fates.get(&1),
        Some(&Fate::Presented {
            seq: 42,
            refresh: 16_666_666,
        })
    );
    assert!(!tuna_compositor::frame_timing::pending_frame_work(&roots));
}

#[test]
fn a_hidden_window_keeps_its_feedback_until_drawn() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let presentation: WpPresentation = peer.bind(2);
    let (surface, _toplevel) = window(&mut peer, "video");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let _feedback = presentation.feedback(&surface, &peer.qh(), 7);
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);

    // Locked: only the lock screen is drawn.
    tuna_compositor::frame_timing::present_nested_frame(&mut comp.state, &manager, true, 1);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(peer.client.fates.get(&7), None);
    let roots = tuna_compositor::frame_timing::frame_roots(&comp.state, &manager);
    assert!(tuna_compositor::frame_timing::pending_frame_work(&roots));
    let work = |drawn| refresh_work(&roots, drawn, &[]);
    assert!(
        !work(&[]).owed_by(&[], true),
        "hidden presentation must not keep an unchanged output repainting"
    );
    let drawn: Vec<_> = tuna_compositor::frame_timing::drawn_roots(&comp.state, &manager, false)
        .into_iter()
        .map(|(surface, _)| surface)
        .collect();
    assert!(
        work(&drawn).owed_by(&drawn, true),
        "revealing the actual window owes a real submission"
    );
    assert_eq!(
        peer.client.fates.get(&7),
        None,
        "visibility check does not resolve feedback"
    );

    tuna_compositor::frame_timing::present_nested_frame(&mut comp.state, &manager, false, 2);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(matches!(
        peer.client.fates.get(&7),
        Some(Fate::Presented { seq: 2, .. })
    ));
}

#[test]
fn fifo_holds_a_waiting_commit_until_the_next_refresh() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let presentation: WpPresentation = peer.bind(2);
    let fifo_manager: WpFifoManagerV1 = peer.bind(1);
    let (surface, _toplevel) = window(&mut peer, "game");
    pump(&mut comp, &mut manager, &mut [&mut peer]);

    let fifo = fifo_manager.get_fifo(&surface, &peer.qh(), ());
    fifo.set_barrier();
    surface.commit();
    // The next update waits for a refresh after the barrier.
    fifo.wait_barrier();
    fifo.set_barrier();
    let _feedback = presentation.feedback(&surface, &peer.qh(), 2);
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);

    // The first refresh draws what was applied (not the held update),
    // then releases the barrier.
    let roots = tuna_compositor::frame_timing::frame_roots(&comp.state, &manager);
    assert!(tuna_compositor::frame_timing::pending_frame_work(&roots));
    let work = refresh_work(&roots, &[], &roots);
    assert!(
        work.owed_by(&[], true),
        "a hidden window's FIFO barrier still advances on each refresh"
    );
    assert!(
        !work.owed_by(&roots, false),
        "only the primary's page flip runs the refresh cycle that releases it"
    );
    tuna_compositor::frame_timing::present_nested_frame(&mut comp.state, &manager, false, 1);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(peer.client.fates.get(&2), None, "held behind the barrier");

    tuna_compositor::frame_timing::present_nested_frame(&mut comp.state, &manager, false, 2);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(matches!(
        peer.client.fates.get(&2),
        Some(Fate::Presented { seq: 2, .. })
    ));
}

#[test]
fn an_inhibiting_window_gets_the_shortcuts_until_super_escape() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let seat: WlSeat = peer.bind(7);
    let inhibit: ZwpKeyboardShortcutsInhibitManagerV1 = peer.bind(1);
    let (surface, _toplevel) = window(&mut peer, "vm");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(focused_title(&manager).as_deref(), Some("vm"));

    let _inhibitor = inhibit.inhibit_shortcuts(&surface, &seat, &peer.qh(), ());
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(peer.client.inhibitor_active, Some(false));
    assert!(!comp.state.shortcuts_inhibited());
    let request = comp.state.shortcut_consent_request().unwrap().0;
    comp.state.answer_shortcut_consent(request, true);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(peer.client.inhibitor_active, Some(true));
    assert!(comp.state.shortcuts_inhibited());

    // Super+PageDown goes to the virtual machine, not the workspaces.
    chord(&mut manager, &mut comp, PAGE_DOWN_KEYCODE);
    assert_eq!(manager.model().active_workspace(), 0);

    // Registered shell grabs must obey the same consent. This catches a
    // global accelerator bypass even when built-in workspace keys work.
    manager.set_accelerators(vec![tuna_shell_control::Accelerator {
        action: 77,
        keysym: 0xff56, // Page_Down
        mods: tuna_shell_control::MOD_LOGO,
        modes: tuna_shell_control::MODE_NORMAL,
    }]);
    chord(&mut manager, &mut comp, PAGE_DOWN_KEYCODE);
    assert!(manager.take_accelerators_fired().is_empty());

    // Super+Escape (Mutter's restore-shortcuts) takes them back.
    chord(&mut manager, &mut comp, ESCAPE_KEYCODE);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(!comp.state.shortcuts_inhibited());
    assert_eq!(peer.client.inhibitor_active, Some(false));
    chord(&mut manager, &mut comp, PAGE_DOWN_KEYCODE);
    assert_eq!(
        manager.take_accelerators_fired(),
        [(77, 5000, tuna_shell_control::MODE_NORMAL)]
    );
    manager.set_accelerators(vec![]);
    chord(&mut manager, &mut comp, PAGE_DOWN_KEYCODE);
    assert_eq!(manager.model().active_workspace(), 1);
}

#[test]
fn denied_shortcut_inhibition_stays_denied_after_refocus() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let seat: WlSeat = peer.bind(7);
    let inhibit: ZwpKeyboardShortcutsInhibitManagerV1 = peer.bind(1);
    let (surface, _) = window(&mut peer, "denied-vm");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let _inhibitor = inhibit.inhibit_shortcuts(&surface, &seat, &peer.qh(), ());
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let request = comp.state.shortcut_consent_request().unwrap().0;
    comp.state.answer_shortcut_consent(request, false);
    let vm = id_of(&manager, "denied-vm");
    let _other = window(&mut peer, "other");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    manager.focus(&mut comp.state, Some(vm));
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(peer.client.inhibitor_active, Some(false));
    assert!(!comp.state.shortcuts_inhibited());
    chord(&mut manager, &mut comp, PAGE_DOWN_KEYCODE);
    assert_eq!(manager.model().active_workspace(), 1);
}

#[test]
fn shortcut_consent_outlives_the_inhibitor_its_window_replaces() {
    // gtk-vnc drops its inhibitor on every pointer leave (vncdisplay.c
    // leave_event → gdk_seat_ungrab) and makes a new one on enter, so the
    // prompt mapping over the pointer replaced it at once. Mutter keeps
    // its dialog up and applies the answer to the window.
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let seat: WlSeat = peer.bind(7);
    let inhibit: ZwpKeyboardShortcutsInhibitManagerV1 = peer.bind(1);
    let (surface, _) = window(&mut peer, "vm");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let first = inhibit.inhibit_shortcuts(&surface, &seat, &peer.qh(), ());
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let request = comp.state.shortcut_consent_request().unwrap().0;
    assert!(
        matches!(comp.state.take_shortcut_consent_update(), Some(Some((id, _))) if id == request)
    );
    first.destroy();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        comp.state.take_shortcut_consent_update(),
        None,
        "the prompt stays up while its window lives"
    );
    let _second = inhibit.inhibit_shortcuts(&surface, &seat, &peer.qh(), ());
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(comp.state.take_shortcut_consent_update(), None);
    assert_eq!(
        comp.state.shortcut_consent_request().map(|(id, _)| id),
        Some(request),
        "the replacement joins the request on screen"
    );
    comp.state.answer_shortcut_consent(request, true);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(peer.client.inhibitor_active, Some(true));
    assert!(comp.state.shortcuts_inhibited());
}

#[test]
fn shortcut_consent_cannot_survive_a_lock_or_focus_change() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let seat: WlSeat = peer.bind(7);
    let inhibit: ZwpKeyboardShortcutsInhibitManagerV1 = peer.bind(1);
    let (surface, _) = window(&mut peer, "vm");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let inhibitor = inhibit.inhibit_shortcuts(&surface, &seat, &peer.qh(), ());
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let request = comp.state.shortcut_consent_request().unwrap().0;
    let _other = window(&mut peer, "other");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    comp.state.answer_shortcut_consent(request, true);
    let vm = id_of(&manager, "vm");
    manager.focus(&mut comp.state, Some(vm));
    assert!(!comp.state.shortcuts_inhibited());
    assert!(comp.state.shortcut_consent_request().is_none());
    inhibitor.destroy();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let _inhibitor = inhibit.inhibit_shortcuts(&surface, &seat, &peer.qh(), ());
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let request = comp.state.shortcut_consent_request().unwrap().0;
    comp.state.set_shortcut_inhibition_locked(true);
    comp.state.answer_shortcut_consent(request, true);
    comp.state.set_shortcut_inhibition_locked(false);
    assert!(!comp.state.shortcuts_inhibited());
    assert!(comp.state.shortcut_consent_request().is_none());
}

#[test]
fn modal_dialogs_keep_focus_from_their_parent() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let dialogs: XdgWmDialogV1 = peer.bind(1);
    let (_main, main_toplevel) = window(&mut peer, "main");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let (child, child_toplevel) = window(&mut peer, "save");
    child_toplevel.set_parent(Some(&main_toplevel));
    let dialog = dialogs.get_xdg_dialog(&child_toplevel, &peer.qh(), ());
    dialog.set_modal();
    child.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);

    let main = id_of(&manager, "main");
    manager.focus(&mut comp.state, Some(main));
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(focused_title(&manager).as_deref(), Some("save"));

    // No longer modal: the parent may take focus again.
    dialog.unset_modal();
    child.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    manager.focus(&mut comp.state, Some(main));
    assert_eq!(focused_title(&manager).as_deref(), Some("main"));
}

#[test]
fn exported_windows_parent_another_clients_dialog() {
    let (mut comp, mut manager) = compositor();
    let mut app = connect(&mut comp, &mut manager);
    let mut portal = connect(&mut comp, &mut manager);
    let exporter: ZxdgExporterV2 = app.bind(1);
    let importer: ZxdgImporterV2 = portal.bind(1);
    let (app_surface, _app_toplevel) = window(&mut app, "app");
    let (dialog_surface, _dialog_toplevel) = window(&mut portal, "file chooser");
    pump(&mut comp, &mut manager, &mut [&mut app, &mut portal]);

    let _exported = exporter.export_toplevel(&app_surface, &app.qh(), ());
    pump(&mut comp, &mut manager, &mut [&mut app, &mut portal]);
    let handle = app.client.handle.clone().expect("export handle");
    let imported = importer.import_toplevel(handle, &portal.qh(), ());
    imported.set_parent_of(&dialog_surface);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut portal]);

    let toplevels = comp.state.toplevels();
    assert_eq!(toplevels.len(), 2);
    assert!(
        toplevels.iter().any(|child| child
            .parent()
            .is_some_and(|parent| toplevels.iter().any(|t| *t.wl_surface() == parent))),
        "the portal's dialog is parented to the app's window"
    );
}

/// The window titled `child` has the window titled `parent` as its
/// parent.
fn parented(comp: &TestCompositor, child: &str, parent: &str) -> bool {
    use smithay::wayland::{compositor::with_states, shell::xdg::XdgToplevelSurfaceData};
    let toplevels = comp.state.toplevels();
    let titled = |title: &str| {
        toplevels
            .iter()
            .find(|t| {
                with_states(t.wl_surface(), |states| {
                    states
                        .data_map
                        .get::<XdgToplevelSurfaceData>()
                        .is_some_and(|data| data.lock().unwrap().title.as_deref() == Some(title))
                })
            })
            .cloned()
    };
    let (Some(child), Some(parent)) = (titled(child), titled(parent)) else {
        return false;
    };
    child.parent().as_ref() == Some(parent.wl_surface())
}

#[test]
fn gtk3_v1_exports_import_through_either_version_and_revoke() {
    // Mutter keeps one handle table for zxdg_foreign v1 and v2
    // (meta-wayland-legacy-xdg-foreign.c calls the v2 export/import
    // functions): GTK 3 exports with v1 and the portal imports with v2.
    let (mut comp, mut manager) = compositor();
    let mut gtk3 = connect(&mut comp, &mut manager);
    let mut portal = connect(&mut comp, &mut manager);
    assert_eq!(gtk3.client.globals["zxdg_exporter_v1"].1, 1);
    assert_eq!(gtk3.client.globals["zxdg_importer_v1"].1, 1);
    let exporter_v1: ZxdgExporterV1 = gtk3.bind(1);
    let importer_v1: ZxdgImporterV1 = gtk3.bind(1);
    let exporter_v2: ZxdgExporterV2 = portal.bind(1);
    let importer_v2: ZxdgImporterV2 = portal.bind(1);
    let (app_surface, _app) = window(&mut gtk3, "gtk3 app");
    let (dialog_surface, _dialog) = window(&mut portal, "portal chooser");
    pump(&mut comp, &mut manager, &mut [&mut gtk3, &mut portal]);

    // v1 export, v2 import.
    let exported = exporter_v1.export(&app_surface, &gtk3.qh(), ());
    pump(&mut comp, &mut manager, &mut [&mut gtk3, &mut portal]);
    let handle = gtk3.client.handle.take().expect("v1 export handle");
    let imported = importer_v2.import_toplevel(handle.clone(), &portal.qh(), ());
    imported.set_parent_of(&dialog_surface);
    pump(&mut comp, &mut manager, &mut [&mut gtk3, &mut portal]);
    assert!(parented(&comp, "portal chooser", "gtk3 app"));
    assert_eq!(portal.client.imports_destroyed, 0);

    // Revoking the v1 export destroys the v2 import and frees the dialog
    // (Mutter's meta_wayland_xdg_exported_destroy).
    exported.destroy();
    pump(&mut comp, &mut manager, &mut [&mut gtk3, &mut portal]);
    assert_eq!(portal.client.imports_destroyed, 1);
    assert!(!parented(&comp, "portal chooser", "gtk3 app"));
    // The revoked handle no longer imports, through either version.
    let stale = importer_v2.import_toplevel(handle, &portal.qh(), ());
    pump(&mut comp, &mut manager, &mut [&mut gtk3, &mut portal]);
    assert_eq!(portal.client.imports_destroyed, 2);
    stale.set_parent_of(&dialog_surface);
    pump(&mut comp, &mut manager, &mut [&mut gtk3, &mut portal]);
    assert!(!parented(&comp, "portal chooser", "gtk3 app"));

    // v2 export, v1 import, and the import's own destruction unparents.
    let _exported = exporter_v2.export_toplevel(&dialog_surface, &portal.qh(), ());
    pump(&mut comp, &mut manager, &mut [&mut gtk3, &mut portal]);
    let handle = portal.client.handle.take().expect("v2 export handle");
    let imported = importer_v1.import(handle, &gtk3.qh(), ());
    imported.set_parent_of(&app_surface);
    pump(&mut comp, &mut manager, &mut [&mut gtk3, &mut portal]);
    assert!(parented(&comp, "gtk3 app", "portal chooser"));
    imported.destroy();
    pump(&mut comp, &mut manager, &mut [&mut gtk3, &mut portal]);
    assert!(!parented(&comp, "gtk3 app", "portal chooser"));
    assert_eq!(gtk3.client.imports_destroyed, 0);

    // An unknown v1 handle is destroyed at once.
    let _unknown = importer_v1.import("not-a-handle".into(), &gtk3.qh(), ());
    pump(&mut comp, &mut manager, &mut [&mut gtk3, &mut portal]);
    assert_eq!(gtk3.client.imports_destroyed, 1);
}

#[test]
fn running_app_eligibility_follows_real_transient_parent_changes() {
    let (mut comp, mut manager) = compositor();
    let mut app = connect(&mut comp, &mut manager);
    let mut portal = connect(&mut comp, &mut manager);
    let exporter: ZxdgExporterV2 = app.bind(1);
    let importer: ZxdgImporterV2 = portal.bind(1);
    let (parent_surface, parent) = window(&mut app, "app parent");
    let (_child_surface, child) = window(&mut app, "app dialog");
    let (picker_surface, picker) = window(&mut portal, "portal picker");
    parent.set_app_id("org.gnome.TextEditor".into());
    child.set_app_id("org.gnome.EditorDialog".into());
    picker.set_app_id("org.gnome.Nautilus".into());
    pump(&mut comp, &mut manager, &mut [&mut app, &mut portal]);
    let id = |manager: &WindowManager, title: &str| {
        manager
            .model()
            .windows()
            .find(|w| w.title == title)
            .unwrap()
            .id
    };
    let parent_id = id(&manager, "app parent");
    let child_id = id(&manager, "app dialog");
    let picker_id = id(&manager, "portal picker");
    assert!(manager.is_standalone(child_id));
    assert!(manager.is_standalone(picker_id));
    child.set_parent(Some(&parent));
    pump(&mut comp, &mut manager, &mut [&mut app, &mut portal]);
    assert!(!manager.is_standalone(child_id));
    assert!(
        manager.is_introspect_eligible(child_id),
        "native dialogs remain selectable"
    );
    assert_eq!(manager.application_window(child_id), Some(parent_id));
    child.set_parent(None);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut portal]);
    assert!(manager.is_standalone(child_id));
    let exported = exporter.export_toplevel(&parent_surface, &app.qh(), ());
    pump(&mut comp, &mut manager, &mut [&mut app, &mut portal]);
    let imported = importer.import_toplevel(app.client.handle.clone().unwrap(), &portal.qh(), ());
    imported.set_parent_of(&picker_surface);
    pump(&mut comp, &mut manager, &mut [&mut app, &mut portal]);
    assert!(!manager.is_standalone(picker_id));
    assert!(
        manager.is_introspect_eligible(picker_id),
        "foreign-parented pickers remain selectable"
    );
    assert_eq!(manager.application_window(picker_id), Some(parent_id));
    assert_eq!(
        manager.model().window(picker_id).unwrap().app_id.as_deref(),
        Some("org.gnome.Nautilus")
    );
    exported.destroy();
    pump(&mut comp, &mut manager, &mut [&mut app, &mut portal]);
    assert!(
        manager.is_standalone(picker_id),
        "withdrawn foreign parent clears eligibility"
    );
    assert_eq!(manager.application_window(picker_id), Some(picker_id));
    picker.destroy();
    picker_surface.destroy();
    pump(&mut comp, &mut manager, &mut [&mut app, &mut portal]);
    assert!(
        !manager.is_standalone(picker_id),
        "unmapped window is not a running app"
    );
    assert_eq!(manager.application_window(picker_id), None);
    assert!(!manager.is_introspect_eligible(picker_id));
    assert!(!manager.is_introspect_eligible(u64::MAX));
}

#[test]
fn the_system_bell_rings() {
    // No sound from the test run.
    std::env::set_var("TUNA_BELL", "0");
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let bell: XdgSystemBellV1 = peer.bind(1);
    let (surface, _toplevel) = window(&mut peer, "terminal");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(comp.state.bell_rings(), 0);
    bell.ring(Some(&surface));
    bell.ring(None);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(comp.state.bell_rings(), 2);
}

/// Mutter's `xwayland_grab_keyboard_filter`: the Xwayland keyboard grab
/// global is the Xwayland client's alone. An ordinary client never sees
/// it (the Xwayland path is `xwayland_grab::xwayland_tests`).
#[cfg(feature = "xwayland")]
#[test]
fn the_xwayland_keyboard_grab_global_is_hidden_from_ordinary_clients() {
    let (mut comp, mut manager) = compositor();
    let peer = connect(&mut comp, &mut manager);
    assert!(peer.client.globals.contains_key("wl_seat"));
    // Smithay's other Xwayland-only global uses the same filter.
    assert!(!peer.client.globals.contains_key("xwayland_shell_v1"));
    assert!(!peer
        .client
        .globals
        .contains_key("zwp_xwayland_keyboard_grab_manager_v1"));
}

#[test]
fn windows_keep_their_toplevel_tag() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let tags: XdgToplevelTagManagerV1 = peer.bind(1);
    let (_surface, toplevel) = window(&mut peer, "mail");
    tags.set_toplevel_tag(&toplevel, "composer".into());
    tags.set_toplevel_description(&toplevel, "New message".into());
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let surface = comp.state.toplevels()[0].wl_surface().clone();
    let tag = tuna_compositor::protocols::toplevel_tag(&surface);
    assert_eq!(tag.tag.as_deref(), Some("composer"));
    assert_eq!(tag.description.as_deref(), Some("New message"));
}

#[test]
fn parented_dialogs_remain_centered_on_left_and_upper_outputs() {
    for parent_location in [(-1100, 50), (100, -750)] {
        for foreign in [false, true] {
            let (mut comp, mut manager) = compositor();
            for (name, location) in [("left", (-1280, 0)), ("above", (0, -800))] {
                let output = Output::new(
                    name.into(),
                    PhysicalProperties {
                        size: (0, 0).into(),
                        subpixel: Subpixel::Unknown,
                        make: "Tuna Desktop".into(),
                        model: "Dialog topology test".into(),
                    },
                );
                output.change_current_state(
                    Some(Mode {
                        size: (1280, 800).into(),
                        refresh: 60_000,
                    }),
                    None,
                    None,
                    Some(location.into()),
                );
                comp.state.add_output(name, Some(output), 1280, 800);
                comp.state.set_output_location(name, location);
            }
            let mut app = connect(&mut comp, &mut manager);
            let (parent_surface, parent_toplevel) = window(&mut app, "negative-origin parent");
            pump(&mut comp, &mut manager, &mut [&mut app]);
            let parent = id_of(&manager, "negative-origin parent");
            let initial = manager.geometry(parent).unwrap();
            assert!(manager.move_window(
                parent,
                parent_location.0 - initial.loc.x,
                parent_location.1 - initial.loc.y
            ));
            let parent_geometry = manager.geometry(parent).unwrap();
            let mut portal_peer = None;
            if foreign {
                let exporter: ZxdgExporterV2 = app.bind(1);
                let _exported = exporter.export_toplevel(&parent_surface, &app.qh(), ());
                pump(&mut comp, &mut manager, &mut [&mut app]);
                let mut portal = connect(&mut comp, &mut manager);
                let importer: ZxdgImporterV2 = portal.bind(1);
                let imported =
                    importer.import_toplevel(app.client.handle.clone().unwrap(), &portal.qh(), ());
                let (surface, _) = window(&mut portal, "negative-origin chooser");
                imported.set_parent_of(&surface);
                surface.commit();
                pump(&mut comp, &mut manager, &mut [&mut app, &mut portal]);
                portal_peer = Some(portal);
            } else {
                let (surface, toplevel) = window(&mut app, "negative-origin chooser");
                toplevel.set_parent(Some(&parent_toplevel));
                surface.commit();
                pump(&mut comp, &mut manager, &mut [&mut app]);
            }
            let child = id_of(&manager, "negative-origin chooser");
            let child_geometry = manager.geometry(child).unwrap();
            let expected = (
                parent_geometry.loc.x + (parent_geometry.size.w - child_geometry.size.w) / 2,
                parent_geometry.loc.y + (parent_geometry.size.h - child_geometry.size.h) / 2,
            );
            assert_eq!(
                (child_geometry.loc.x, child_geometry.loc.y),
                expected,
                "foreign={foreign}, parent={parent_location:?}"
            );
            assert_eq!(manager.geometry(parent).unwrap(), parent_geometry);
            drop(portal_peer);
        }
    }
}

#[test]
fn minimized_parent_hides_transients_and_child_activation_restores_ancestors() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let (_, parent) = window(&mut peer, "parent-minimize");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let (child_surface, child) = window(&mut peer, "child-minimize");
    child.set_parent(Some(&parent));
    child_surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let parent_id = id_of(&manager, "parent-minimize");
    let child_id = id_of(&manager, "child-minimize");
    manager.focus(&mut comp.state, Some(child_id));
    assert!(manager.minimize(&mut comp.state, parent_id));
    assert!(manager.visible_windows().is_empty());
    assert!(!manager.is_minimized(child_id));
    assert_eq!(manager.model().focused(), None);
    manager.focus(&mut comp.state, Some(child_id));
    assert!(!manager.is_minimized(parent_id));
    assert_eq!(manager.visible_windows().len(), 2);
    assert_eq!(manager.model().focused(), Some(child_id));
}

#[test]
fn dash_icon_targets_ignore_unknown_windows_and_retire_destroyed_window_targets() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let (surface, top) = window(&mut peer, "dash-target-owner");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let id = id_of(&manager, "dash-target-owner");
    let target = smithay::utils::Rectangle::new((-500, 700).into(), (64, 64).into());
    manager.set_icon_geometries(vec![(id, target), (u64::MAX, target)]);
    assert_eq!(manager.icon_geometry(id), Some(target));
    assert_eq!(manager.icon_geometry(u64::MAX), None);
    manager.set_icon_geometries(Vec::new());
    assert_eq!(
        manager.icon_geometry(id),
        None,
        "full replacement selects fallback"
    );
    manager.set_icon_geometries(vec![(id, target)]);
    top.destroy();
    surface.destroy();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        manager.icon_geometry(id),
        None,
        "destroy must retire old target"
    );
    manager.set_icon_geometries(vec![(id, target)]);
    assert_eq!(
        manager.icon_geometry(id),
        None,
        "stale shell publication is ignored"
    );
}

#[test]
fn restoring_parent_preserves_independent_child_minimize() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let (_, parent) = window(&mut peer, "independent-parent");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let (surface, child) = window(&mut peer, "independent-child");
    child.set_parent(Some(&parent));
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let parent_id = id_of(&manager, "independent-parent");
    let child_id = id_of(&manager, "independent-child");
    manager.minimize(&mut comp.state, child_id);
    manager.minimize(&mut comp.state, parent_id);
    manager.focus(&mut comp.state, Some(parent_id));
    assert!(!manager.is_minimized(parent_id));
    assert!(manager.is_minimized(child_id));
    assert_eq!(manager.visible_windows().len(), 1);
    assert_eq!(manager.model().focused(), Some(parent_id));
}

#[test]
fn child_mapping_and_closing_cannot_restore_hidden_parent() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let (_, parent) = window(&mut peer, "hidden-parent");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let parent_id = id_of(&manager, "hidden-parent");
    manager.minimize(&mut comp.state, parent_id);
    let (surface, child) = window(&mut peer, "hidden-new-child");
    child.set_parent(Some(&parent));
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(manager.is_minimized(parent_id));
    assert!(manager.visible_windows().is_empty());
    assert_eq!(manager.model().focused(), None);
    child.destroy();
    surface.destroy();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(manager.is_minimized(parent_id));
    assert!(manager.visible_windows().is_empty());
    assert_eq!(manager.model().focused(), None);
}

/// The committed blur region's area, `None` without an effect.
fn blur_area(
    surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
) -> Option<i32> {
    tuna_compositor::background_effect::blur_region(surface)
        .map(|rects| rects.iter().map(|r| r.size.w * r.size.h).sum())
}

/// Pump until the compositor kills the connection, which then refuses
/// further I/O; returns the protocol error it sent.
fn pump_to_error(
    comp: &mut TestCompositor,
    manager: &mut WindowManager,
    peer: &mut Peer,
) -> wayland_client::backend::protocol::ProtocolError {
    for _ in 0..ROUNDS {
        let _ = peer.queue.flush();
        comp.pump();
        manager.reconcile(&mut comp.state);
        comp.pump();
        if let Some(guard) = peer.queue.prepare_read() {
            let _ = guard.read();
        }
        let _ = peer.queue.dispatch_pending(&mut peer.client);
        if let Some(error) = peer._conn.protocol_error() {
            return error;
        }
    }
    panic!("no protocol error");
}

/// Capture the typed identity before a destructor can retire its proxy.
fn protocol_error_target<I: wayland_client::Proxy>(object: &I) -> (u32, &'static str) {
    (object.id().protocol_id(), I::interface().name)
}

/// Decode real wl_display.error events, retaining partial socket frames.
/// The wire carries an object ID, not its interface; callers resolve that ID
/// against a typed target captured before the failing request.
fn wire_display_error(events: &[u8]) -> Option<(u32, u32, String)> {
    let word = |offset: usize| u32::from_ne_bytes(events[offset..offset + 4].try_into().unwrap());
    let mut offset = 0;
    while events.len() - offset >= 8 {
        let object = word(offset);
        let header = word(offset + 4);
        let length = (header >> 16) as usize;
        assert!(
            length >= 8 && length.is_multiple_of(4),
            "invalid Wayland frame size"
        );
        if length > events.len() - offset {
            return None;
        }
        if object == 1 && header & 0xffff == 0 {
            // wl_display.error(object_id, code, message): three words followed
            // by a NUL-terminated, four-byte-padded string.
            assert!(length >= 24, "truncated wl_display.error");
            let object_id = word(offset + 8);
            let code = word(offset + 12);
            let string_len = word(offset + 16) as usize;
            assert!(string_len > 0 && string_len <= length - 20);
            assert_eq!(length, 20 + string_len.next_multiple_of(4));
            let message =
                std::ffi::CStr::from_bytes_with_nul(&events[offset + 20..offset + 20 + string_len])
                    .expect("wl_display.error message must be NUL terminated")
                    .to_str()
                    .expect("wl_display.error message must be UTF-8")
                    .to_owned();
            return Some((object_id, code, message));
        }
        offset += length;
    }
    None
}

/// Observe errors before libwayland consumes them. Its display invalid-object
/// errors use EINVAL, but wayland-backend only classifies EPROTO as Protocol;
/// destroyed proxies can also lose their interface during native dispatch.
/// Neither an I/O error nor EOF is evidence of the required protocol error.
fn pump_to_wire_error(
    comp: &mut TestCompositor,
    manager: &mut WindowManager,
    peer: &mut Peer,
    target: (u32, &'static str),
) -> wayland_client::backend::protocol::ProtocolError {
    use std::io::Read;

    // Reuse the canonical socket clone. No queue read/dispatch may race this
    // observer after the malformed request or destructor has been flushed.
    peer.queue.flush().unwrap();
    peer.socket.set_nonblocking(true).unwrap();
    let mut events = Vec::new();
    let mut buffer = [0_u8; 4096];
    for _ in 0..ROUNDS {
        comp.pump();
        manager.reconcile(&mut comp.state);
        comp.pump();
        loop {
            match peer.socket.read(&mut buffer) {
                Ok(0) => panic!(
                    "connection closed without wl_display.error ({} bytes received)",
                    events.len()
                ),
                Ok(length) => {
                    events.extend_from_slice(&buffer[..length]);
                    if let Some((object_id, code, message)) = wire_display_error(&events) {
                        assert_eq!(
                            object_id, target.0,
                            "wl_display.error must name the exact typed target {}: {}",
                            target.1, message
                        );
                        return wayland_client::backend::protocol::ProtocolError {
                            object_id,
                            object_interface: target.1.into(),
                            code,
                            message,
                        };
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => panic!("reading wl_display.error: {error}"),
            }
        }
    }
    panic!("no wl_display.error on the real client socket");
}

#[test]
fn background_blur_regions_apply_on_commit_like_mutter() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    // meta_wayland_init_background_effect: version 1, always offered.
    assert_eq!(
        peer.client
            .globals
            .get("ext_background_effect_manager_v1")
            .map(|g| g.1),
        Some(1)
    );
    let effects: ExtBackgroundEffectManagerV1 = peer.bind(1);
    let compositor: WlCompositor = peer.bind(6);
    let (surface, _toplevel) = window(&mut peer, "terminal");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    // A headless protocol fixture has no admitted scene framebuffer.
    assert_eq!(peer.client.background_effects, Some(0));
    let server = comp.state.toplevels()[0].wl_surface().clone();
    assert_eq!(blur_area(&server), None, "no effect until asked");

    let qh = peer.qh();
    let effect = effects.get_background_effect(&surface, &qh, ());
    let region = compositor.create_region(&qh, ());
    region.add(10, 20, 100, 50);
    region.subtract(10, 20, 10, 10);
    effect.set_blur_region(Some(&region));
    // Copy semantics: the region may go before the commit.
    region.destroy();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        blur_area(&server),
        None,
        "double-buffered: pending until commit"
    );
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(blur_area(&server), Some(100 * 50 - 10 * 10));

    // A NULL region removes the effect, on commit.
    effect.set_blur_region(None);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(blur_area(&server), Some(100 * 50 - 10 * 10));
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(blur_area(&server), None);

    // Destroying the object unsets the region on the next commit, and
    // the surface may take a new object.
    let region = compositor.create_region(&qh, ());
    region.add(0, 0, 64, 64);
    effect.set_blur_region(Some(&region));
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(blur_area(&server), Some(64 * 64));
    effect.destroy();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(blur_area(&server), Some(64 * 64));
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(blur_area(&server), None);
    let again = effects.get_background_effect(&surface, &qh, ());
    again.set_blur_region(Some(&region));
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(peer._conn.protocol_error().is_none());
    assert_eq!(blur_area(&server), Some(64 * 64));

    // A second object on the surface: background_effect_exists.
    let _second = effects.get_background_effect(&surface, &qh, ());
    let error = pump_to_error(&mut comp, &mut manager, &mut peer);
    assert_eq!(error.object_interface, "ext_background_effect_manager_v1");
    assert_eq!(
        error.code,
        ext_background_effect_manager_v1::Error::BackgroundEffectExists as u32
    );
}

#[test]
fn a_second_viewport_is_the_viewporters_viewport_exists_error() {
    // viewporter.xml defines viewport_exists on wp_viewporter, and Mutter
    // (meta-wayland-viewporter.c) raises it there; the same code on
    // wl_surface reads as invalid_scale.
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let viewporter: WpViewporter = peer.bind(1);
    let (surface, _toplevel) = window(&mut peer, "viewport");
    let first = viewporter.get_viewport(&surface, &peer.qh(), ());
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    // A destroyed viewport frees the surface for another.
    first.destroy();
    let _second = viewporter.get_viewport(&surface, &peer.qh(), ());
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let _third = viewporter.get_viewport(&surface, &peer.qh(), ());
    let error = pump_to_error(&mut comp, &mut manager, &mut peer);
    assert_eq!(
        (error.code, error.object_id, error.object_interface.as_str()),
        (
            wp_viewporter::Error::ViewportExists.into(),
            protocol_error_target(&viewporter).0,
            "wp_viewporter"
        )
    );
}

#[test]
fn a_blur_region_for_a_destroyed_surface_is_a_protocol_error() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let effects: ExtBackgroundEffectManagerV1 = peer.bind(1);
    let compositor: WlCompositor = peer.bind(6);
    let qh = peer.qh();
    let surface = compositor.create_surface(&qh, ());
    let effect = effects.get_background_effect(&surface, &qh, ());
    surface.destroy();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(
        peer._conn.protocol_error().is_none(),
        "the object turns inert"
    );
    effect.set_blur_region(None);
    let error = pump_to_error(&mut comp, &mut manager, &mut peer);
    assert_eq!(error.object_interface, "ext_background_effect_surface_v1");
    assert_eq!(
        error.code,
        ext_background_effect_surface_v1::Error::SurfaceDestroyed as u32
    );
}

/// A control-channel shell peer handshaken at `minor`.
fn shell_peer(
    hub: &mut ControlHub,
    model: &mut StateModel,
    path: &std::path::Path,
    minor: u16,
) -> UnixStream {
    use std::io::Write;
    let mut shell = UnixStream::connect(path).unwrap();
    shell
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    hub.poll(model);
    let hello = Message::Hello {
        version: ProtocolVersion::new(CURRENT_VERSION.major, minor),
    };
    shell.write_all(&encode_frame(&hello)).unwrap();
    hub.poll(model);
    assert!(matches!(shell_read(&mut shell), Message::Hello { .. }));
    assert!(matches!(shell_read(&mut shell), Message::Snapshot { .. }));
    assert!(matches!(shell_read(&mut shell), Message::Overview { .. }));
    shell
}

fn shell_read(shell: &mut UnixStream) -> Message {
    use std::io::Read;
    let mut frame = vec![0_u8; 4];
    shell.read_exact(&mut frame).unwrap();
    let len = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
    frame.resize(4 + len, 0);
    shell.read_exact(&mut frame[4..]).unwrap();
    match decode_frame(&frame).unwrap() {
        // Every greeted peer gets it; tests/control_features.rs covers it.
        Message::Features { .. } => shell_read(shell),
        message => message,
    }
}

/// Nothing more waits for the shell.
fn shell_quiet(shell: &mut UnixStream) -> bool {
    use std::io::Read;
    shell.set_nonblocking(true).unwrap();
    let quiet = matches!(shell.read(&mut [0_u8; 1]),
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock);
    shell.set_nonblocking(false).unwrap();
    quiet
}

/// One runtime tick of `publish_on_screen_keyboard`, unlocked: what the
/// hub is handed, then broadcast.
fn publish_osk(
    comp: &mut TestCompositor,
    hub: &mut ControlHub,
    model: &mut StateModel,
) -> (Option<TextFieldFocus>, Option<InputPanel>) {
    let (field, panel) = comp.state.on_screen_keyboard(false);
    hub.set_on_screen_keyboard(field, panel, false);
    hub.poll(model);
    (field, panel)
}

fn osk_update(focus: Option<TextFieldFocus>, show: bool) -> Message {
    Message::OnScreenKeyboard {
        focus,
        show,
        touch_auto: false,
    }
}

/// Mutter 51's text_input_commit_state for a version 2 text input:
/// show_input_panel and hide_input_panel are double-buffered until
/// commit, the last one wins, and they set input-panel ON or OFF; enabling
/// again asks for nothing. The shell hears ON in `OnScreenKeyboard` and OFF
/// as `HideInputPanel` (0.62); a 0.61 shell gets the update alone.
#[test]
fn text_input_v2_panel_requests_reach_the_shell_like_mutter() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    assert_eq!(peer.client.globals["zwp_text_input_manager_v3"].1, 2);
    let seat: WlSeat = peer.bind(9);
    let text_inputs: ZwpTextInputManagerV3 = peer.bind(2);
    let (_surface, _toplevel) = window(&mut peer, "field");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(focused_title(&manager).as_deref(), Some("field"));
    let text_input: ZwpTextInputV3 = text_inputs.get_text_input(&seat, &peer.qh(), ());
    assert_eq!(wayland_client::Proxy::version(&text_input), 2);

    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(
        dir.path(),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let mut shell = shell_peer(&mut hub, &mut model, &path, CURRENT_VERSION.minor);
    let mut old_shell = shell_peer(&mut hub, &mut model, &path, 61);
    let field = Some(TextFieldFocus {
        purpose: 0,
        hints: 0,
    });

    // Enabling gives input-method focus and no panel request.
    text_input.enable();
    text_input.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(publish_osk(&mut comp, &mut hub, &mut model), (field, None));
    for shell in [&mut shell, &mut old_shell] {
        assert_eq!(shell_read(shell), osk_update(field, false));
    }
    // Enabling again is version 1's panel request, not version 2's.
    text_input.enable();
    text_input.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(publish_osk(&mut comp, &mut hub, &mut model), (field, None));
    assert!(shell_quiet(&mut shell) && shell_quiet(&mut old_shell));

    // show_input_panel: ON, applied at commit.
    text_input.show_input_panel();
    text_input.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        publish_osk(&mut comp, &mut hub, &mut model),
        (field, Some(InputPanel::On))
    );
    for shell in [&mut shell, &mut old_shell] {
        assert_eq!(shell_read(shell), osk_update(field, true));
        assert!(shell_quiet(shell));
    }

    // hide_input_panel waits for commit, then OFF.
    text_input.hide_input_panel();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(publish_osk(&mut comp, &mut hub, &mut model), (field, None));
    assert!(shell_quiet(&mut shell) && shell_quiet(&mut old_shell));
    text_input.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        publish_osk(&mut comp, &mut hub, &mut model),
        (field, Some(InputPanel::Off))
    );
    assert_eq!(shell_read(&mut shell), osk_update(field, false));
    assert_eq!(shell_read(&mut shell), Message::HideInputPanel);
    assert_eq!(shell_read(&mut old_shell), osk_update(field, false));
    assert!(shell_quiet(&mut shell) && shell_quiet(&mut old_shell));

    // The last request before commit wins; a valid action set is taken.
    let submit = 1_u32.to_ne_bytes().to_vec();
    text_input.set_available_actions(submit);
    text_input.hide_input_panel();
    text_input.show_input_panel();
    text_input.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(peer._conn.protocol_error().is_none());
    assert_eq!(
        publish_osk(&mut comp, &mut hub, &mut model),
        (field, Some(InputPanel::On))
    );
    assert_eq!(shell_read(&mut shell), osk_update(field, true));
    text_input.show_input_panel();
    text_input.hide_input_panel();
    text_input.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        publish_osk(&mut comp, &mut hub, &mut model),
        (field, Some(InputPanel::Off))
    );
    assert_eq!(shell_read(&mut shell), osk_update(field, false));
    assert_eq!(shell_read(&mut shell), Message::HideInputPanel);

    // Disabling drops input-method focus and the request with it.
    text_input.disable();
    text_input.show_input_panel();
    text_input.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(publish_osk(&mut comp, &mut hub, &mut model), (None, None));
    assert_eq!(shell_read(&mut shell), osk_update(None, false));
    assert!(shell_quiet(&mut shell));

    // Locked, nothing leaves the session.
    text_input.enable();
    text_input.show_input_panel();
    text_input.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(comp.state.on_screen_keyboard(true), (None, None));
}

/// A version 1 bind is unchanged: enabling a focused text input again is
/// mutter's version 1 input-panel ON (`enable_panel_v1`).
#[test]
fn text_input_v1_binds_keep_mutters_reenable_panel_request() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let seat: WlSeat = peer.bind(9);
    let text_inputs: ZwpTextInputManagerV3 = peer.bind(1);
    let (_surface, _toplevel) = window(&mut peer, "gtk3");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let text_input: ZwpTextInputV3 = text_inputs.get_text_input(&seat, &peer.qh(), ());
    assert_eq!(wayland_client::Proxy::version(&text_input), 1);
    let field = Some(TextFieldFocus {
        purpose: 0,
        hints: 0,
    });
    text_input.enable();
    text_input.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(comp.state.on_screen_keyboard(false), (field, None));
    text_input.enable();
    text_input.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        comp.state.on_screen_keyboard(false),
        (field, Some(InputPanel::On))
    );
    assert_eq!(comp.state.on_screen_keyboard(false), (field, None));
    text_input.disable();
    text_input.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(comp.state.on_screen_keyboard(false), (None, None));
}

/// Mutter's text_input_set_available_actions: none ("Invalid 'none'
/// action in set"), an action listed twice ("Action 1 doubly set") or an
/// unknown one ("Unknown action 7 in set") is the invalid_action protocol
/// error, whatever the focus; submit alone, or no action, is accepted.
#[test]
fn set_available_actions_raises_mutters_invalid_action_errors() {
    let (mut comp, mut manager) = compositor();
    let actions = |list: &[u32]| -> Vec<u8> { list.iter().flat_map(|a| a.to_ne_bytes()).collect() };
    for (list, invalid) in [
        (&[1][..], false),
        (&[][..], false),
        (&[0][..], true),
        (&[1, 1][..], true),
        (&[1, 7][..], true),
    ] {
        let mut peer = connect(&mut comp, &mut manager);
        let seat: WlSeat = peer.bind(9);
        let text_inputs: ZwpTextInputManagerV3 = peer.bind(2);
        let text_input: ZwpTextInputV3 = text_inputs.get_text_input(&seat, &peer.qh(), ());
        text_input.set_available_actions(actions(list));
        text_input.commit();
        for _ in 0..ROUNDS {
            let _ = peer.queue.flush();
            comp.pump();
            if let Some(guard) = peer.queue.prepare_read() {
                let _ = guard.read();
            }
            let _ = peer.queue.dispatch_pending(&mut peer.client);
        }
        // `zwp_text_input_v3.error.invalid_action` is 0.
        let error = peer
            ._conn
            .protocol_error()
            .map(|e| (e.object_interface, e.code));
        let expected = invalid.then(|| ("zwp_text_input_v3".to_owned(), 0));
        assert_eq!(error, expected, "{list:?}");
    }
}

// --- Frame timing (#728): commit-timing, fifo while hidden, presentation
// timestamps. ---

use smithay::utils::{Monotonic, Time};
use std::time::Duration;
use tuna_compositor::frame_timing::{
    frame_roots, next_commit_timer, pending_frame_work, present_nested_frame, RefreshWork, Varying,
};

const REFRESH_60HZ: Duration = Duration::from_nanos(16_666_666);

fn set_timestamp(timer: &WpCommitTimerV1, at: Duration) {
    let secs = at.as_secs();
    timer.set_timestamp((secs >> 32) as u32, secs as u32, at.subsec_nanos());
}

fn now(comp: &TestCompositor) -> Duration {
    Duration::from(comp.state.presentation_now())
}

/// Advance a refresh cycle at `at` on every frame root, as a page flip
/// with that vblank time would.
fn refresh_at(comp: &mut TestCompositor, manager: &WindowManager, at: Duration) {
    let roots = frame_roots(&comp.state, manager);
    comp.state
        .refresh_cycle(&roots, Time::<Monotonic>::from(at), REFRESH_60HZ);
}

fn protocol_error(peer: &mut Peer) -> Option<u32> {
    let _ = peer.queue.flush();
    if let Some(guard) = peer.queue.prepare_read() {
        let _ = guard.read();
    }
    let _ = peer.queue.dispatch_pending(&mut peer.client);
    peer._conn.protocol_error().map(|error| error.code)
}

/// The buffer scale the compositor has applied for the only window.
fn applied_scale(comp: &TestCompositor, manager: &WindowManager) -> i32 {
    let roots = frame_roots(&comp.state, manager);
    assert_eq!(roots.len(), 1);
    smithay::wayland::compositor::with_states(&roots[0], |states| {
        states
            .cached_state
            .get::<smithay::wayland::compositor::SurfaceAttributes>()
            .current()
            .buffer_scale
    })
}

#[test]
fn a_timed_update_waits_for_the_refresh_whose_presentation_reaches_it() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let presentation: WpPresentation = peer.bind(2);
    let timing: WpCommitTimingManagerV1 = peer.bind(1);
    let (surface, _toplevel) = window(&mut peer, "player");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let timer = timing.get_timer(&surface, &peer.qh(), ());
    let target = now(&comp) + Duration::from_secs(30);
    set_timestamp(&timer, target);
    let _feedback = presentation.feedback(&surface, &peer.qh(), 10);
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);

    // Frames before the target leave the update held, and the held
    // timer keeps refresh work owed so the compositor keeps cycling.
    present_nested_frame(&mut comp.state, &manager, false, 1);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(peer.client.fates.get(&10), None, "not before its time");
    assert!(pending_frame_work(&frame_roots(&comp.state, &manager)));

    // A refresh whose next presentation lands 1 ns short: still held.
    refresh_at(
        &mut comp,
        &manager,
        target - REFRESH_60HZ - Duration::from_nanos(1),
    );
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    present_nested_frame(&mut comp.state, &manager, false, 2);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(peer.client.fates.get(&10), None);

    // The refresh whose next presentation is exactly the target
    // releases it; the following frame shows it.
    refresh_at(&mut comp, &manager, target - REFRESH_60HZ);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    present_nested_frame(&mut comp.state, &manager, false, 3);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        peer.client.fates.get(&10),
        Some(&Fate::Presented {
            seq: 3,
            refresh: 16_666_666
        })
    );
    assert!(!pending_frame_work(&frame_roots(&comp.state, &manager)));
}

/// #2659: with variable refresh rate a commit timer costs no repeated frame.
/// It names the time to wake at, and applies then, not before.
#[test]
fn a_timed_update_waits_for_its_deadline_while_the_refresh_varies() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let timing: WpCommitTimingManagerV1 = peer.bind(1);
    let (surface, _toplevel) = window(&mut peer, "game");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    present_nested_frame(&mut comp.state, &manager, false, 1);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let timer = timing.get_timer(&surface, &peer.qh(), ());
    let ns = Duration::from_nanos(1);
    let roots = frame_roots(&comp.state, &manager);
    let secondary = || Varying {
        primary: false,
        shown: roots.clone(),
    };
    let primary = || Varying {
        primary: true,
        shown: Vec::new(),
    };
    for (scale, varying) in [(2, primary()), (3, secondary())] {
        let target = now(&comp) + Duration::from_secs(30);
        set_timestamp(&timer, target);
        surface.set_buffer_scale(scale);
        surface.commit();
        pump(&mut comp, &mut manager, &mut [&mut peer]);

        let owed = |varying| {
            RefreshWork {
                roots: &roots,
                drawn: &roots,
                throttled: &[],
                varying,
            }
            .owed_by(&roots, true)
        };
        assert!(owed(&FIXED), "a fixed rate repeats the frame until then");
        assert_eq!(next_commit_timer(&roots, &FIXED), None);
        assert!(!owed(&varying), "no repeated frame");
        assert_eq!(next_commit_timer(&roots, &varying), Some(target));

        // The primary's refresh does not show it: no reason to apply it a
        // refresh early. Nor is it due before its deadline.
        let at = |time| Time::<Monotonic>::from(time);
        comp.state
            .output_refreshed(&roots, &varying, true, &[], at(target), REFRESH_60HZ);
        assert!(!comp
            .state
            .release_due_timers(&roots, &varying, at(target - ns)));
        assert!(!comp.state.release_due_timers(&roots, &FIXED, at(target)));
        assert_eq!(applied_scale(&comp, &manager), scale - 1);

        assert!(comp.state.release_due_timers(&roots, &varying, at(target)));
        assert_eq!(applied_scale(&comp, &manager), scale);
        assert_eq!(next_commit_timer(&roots, &varying), None);

        // The refresh of the output showing it releases what is due by the
        // earliest next one.
        let next = target + Duration::from_secs(1);
        set_timestamp(&timer, next);
        surface.commit();
        pump(&mut comp, &mut manager, &mut [&mut peer]);
        for (time, waits) in [
            (next - REFRESH_60HZ - ns, Some(next)),
            (next - REFRESH_60HZ, None),
        ] {
            comp.state
                .output_refreshed(&roots, &varying, false, &roots, at(time), REFRESH_60HZ);
            assert_eq!(next_commit_timer(&roots, &varying), waits);
        }
    }
}

/// #2659: only the timers of what an output with variable refresh rate shows
/// leave the primary's fixed refresh, and FIFO barriers stay on it.
#[test]
fn a_varying_refresh_elsewhere_leaves_the_primary_pacing_alone() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let timing: WpCommitTimingManagerV1 = peer.bind(1);
    let fifo_manager: WpFifoManagerV1 = peer.bind(1);
    let (surface, _toplevel) = window(&mut peer, "player");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    present_nested_frame(&mut comp.state, &manager, false, 1);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let roots = frame_roots(&comp.state, &manager);
    let timer = timing.get_timer(&surface, &peer.qh(), ());
    let target = now(&comp) + Duration::from_secs(30);
    set_timestamp(&timer, target);
    surface.set_buffer_scale(2);
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    // Another output varies, and shows none of these.
    let elsewhere = Varying::default();
    assert_eq!(next_commit_timer(&roots, &elsewhere), None);
    let last = Time::<Monotonic>::from(target - REFRESH_60HZ);
    comp.state
        .output_refreshed(&roots, &elsewhere, false, &[], last, REFRESH_60HZ);
    assert_eq!(applied_scale(&comp, &manager), 1, "not its output");
    comp.state
        .output_refreshed(&roots, &elsewhere, true, &[], last, REFRESH_60HZ);
    assert_eq!(applied_scale(&comp, &manager), 2);

    let varying = Varying {
        primary: true,
        shown: roots.clone(),
    };
    let work = RefreshWork {
        roots: &roots,
        drawn: &roots,
        throttled: &[],
        varying: &varying,
    };
    assert!(!work.owed_by(&roots, true));
    let fifo = fifo_manager.get_fifo(&surface, &peer.qh(), ());
    fifo.set_barrier();
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(work.owed_by(&roots, true), "a barrier needs a real refresh");
}

#[test]
fn a_timestamp_in_the_past_applies_on_the_very_next_refresh() {
    // Zero is the earliest representable time: the update must not be
    // held, or wrap into the far future.
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let presentation: WpPresentation = peer.bind(2);
    let timing: WpCommitTimingManagerV1 = peer.bind(1);
    let (surface, _toplevel) = window(&mut peer, "late");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let timer = timing.get_timer(&surface, &peer.qh(), ());
    set_timestamp(&timer, Duration::ZERO);
    surface.set_buffer_scale(2);
    let _feedback = presentation.feedback(&surface, &peer.qh(), 11);
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    present_nested_frame(&mut comp.state, &manager, false, 1);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(applied_scale(&comp, &manager), 2, "released by refresh 1");
    present_nested_frame(&mut comp.state, &manager, false, 2);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(matches!(
        peer.client.fates.get(&11),
        Some(Fate::Presented { seq: 2, .. })
    ));
}

#[test]
fn timed_updates_apply_in_commit_order_not_timestamp_order() {
    // A later commit with an earlier timestamp must not overtake the
    // update queued before it: content updates apply in order.
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let presentation: WpPresentation = peer.bind(2);
    let timing: WpCommitTimingManagerV1 = peer.bind(1);
    let (surface, _toplevel) = window(&mut peer, "ordered");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let timer = timing.get_timer(&surface, &peer.qh(), ());
    let base = now(&comp);
    set_timestamp(&timer, base + Duration::from_secs(20));
    surface.set_buffer_scale(2);
    let _first = presentation.feedback(&surface, &peer.qh(), 20);
    surface.commit();
    set_timestamp(&timer, base + Duration::from_secs(10));
    surface.set_buffer_scale(3);
    let _second = presentation.feedback(&surface, &peer.qh(), 21);
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(protocol_error(&mut peer), None);

    refresh_at(&mut comp, &manager, base + Duration::from_secs(15));
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        applied_scale(&comp, &manager),
        1,
        "the second update's time came, but the first is still due later"
    );

    refresh_at(&mut comp, &manager, base + Duration::from_secs(25));
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(applied_scale(&comp, &manager), 3, "both applied, in order");
    present_nested_frame(&mut comp.state, &manager, false, 1);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        peer.client.fates.get(&20),
        Some(&Fate::Discarded),
        "superseded before it was ever shown"
    );
    assert!(matches!(
        peer.client.fates.get(&21),
        Some(Fate::Presented { seq: 1, .. })
    ));
}

#[test]
fn a_timestamp_with_a_whole_second_of_nanoseconds_is_invalid() {
    // commit-timing-v1: invalid tv_nsec is an invalid_timestamp error
    // (Mutter: nsec > 999999999). Accepting it would order the update
    // up to four seconds away from what the client meant.
    let (mut comp, mut manager) = compositor();
    for (nsec, error) in [
        (999_999_999, None),
        (1_000_000_000, Some(0)),
        (u32::MAX, Some(0)),
    ] {
        let mut peer = connect(&mut comp, &mut manager);
        let timing: WpCommitTimingManagerV1 = peer.bind(1);
        let (surface, _toplevel) = window(&mut peer, "bad clock");
        pump(&mut comp, &mut manager, &mut [&mut peer]);
        let timer = timing.get_timer(&surface, &peer.qh(), ());
        timer.set_timestamp(0, 1, nsec);
        surface.commit();
        peer.queue.flush().unwrap();
        for _ in 0..ROUNDS {
            comp.pump();
        }
        assert_eq!(protocol_error(&mut peer), error, "tv_nsec {nsec}");
    }
}

#[test]
fn fifo_keeps_advancing_behind_the_lock_screen() {
    // While locked no window is drawn, yet a FIFO client (a game, a
    // Vulkan FIFO swapchain) must keep making progress instead of
    // blocking until unlock.
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let presentation: WpPresentation = peer.bind(2);
    let fifo_manager: WpFifoManagerV1 = peer.bind(1);
    let (surface, _toplevel) = window(&mut peer, "game");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let fifo = fifo_manager.get_fifo(&surface, &peer.qh(), ());
    fifo.set_barrier();
    surface.commit();
    fifo.wait_barrier();
    surface.set_buffer_scale(2);
    let _feedback = presentation.feedback(&surface, &peer.qh(), 30);
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(applied_scale(&comp, &manager), 1, "held behind the barrier");

    present_nested_frame(&mut comp.state, &manager, true, 1);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(applied_scale(&comp, &manager), 2, "released while locked");
    assert_eq!(
        peer.client.fates.get(&30),
        None,
        "applied but not shown: its feedback waits for a real presentation"
    );

    present_nested_frame(&mut comp.state, &manager, false, 2);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(matches!(
        peer.client.fates.get(&30),
        Some(Fate::Presented { seq: 2, .. })
    ));
}

#[test]
fn nested_presentation_is_timed_on_the_monotonic_clock_without_hardware_claims() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let presentation: WpPresentation = peer.bind(2);
    let (surface, _toplevel) = window(&mut peer, "video");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let _feedback = presentation.feedback(&surface, &peer.qh(), 40);
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let monotonic = || {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: a valid timespec out-pointer.
        assert_eq!(
            unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) },
            0
        );
        Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
    };
    let before = monotonic();
    // Beyond 32 bits, as a long-running vblank counter gets.
    let seq = (1u64 << 32) + 7;
    present_nested_frame(&mut comp.state, &manager, false, seq);
    let after = monotonic();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        peer.client.fates.get(&40),
        Some(&Fate::Presented {
            seq,
            refresh: 16_666_666
        }),
        "the high sequence word survives"
    );
    let (sec, nsec, flags) = peer.client.presented_at[&40];
    assert!(nsec < 1_000_000_000, "normalized timespec");
    let at = Duration::new(sec, nsec);
    assert!(
        before <= at && at <= after,
        "{at:?} on CLOCK_MONOTONIC between {before:?} and {after:?}"
    );
    assert_eq!(
        flags, 0,
        "a host swap is neither vsync'd, hardware-clocked nor hardware-completed"
    );
}

#[test]
fn a_superseded_feedback_is_discarded_instead_of_left_waiting() {
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let presentation: WpPresentation = peer.bind(2);
    let (surface, _toplevel) = window(&mut peer, "fast");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let _first = presentation.feedback(&surface, &peer.qh(), 50);
    surface.commit();
    let _second = presentation.feedback(&surface, &peer.qh(), 51);
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    present_nested_frame(&mut comp.state, &manager, false, 9);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(peer.client.fates.get(&50), Some(&Fate::Discarded));
    assert!(matches!(
        peer.client.fates.get(&51),
        Some(Fate::Presented { seq: 9, .. })
    ));
}

#[test]
fn a_subsurface_feedback_is_presented_with_its_parent() {
    // Video players put the video in a subsurface: its feedback must
    // be paid when the window that contains it is drawn.
    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let presentation: WpPresentation = peer.bind(2);
    let subcompositor: WlSubcompositor = peer.bind(1);
    let compositor: WlCompositor = peer.bind(6);
    let (parent, _toplevel) = window(&mut peer, "mpv");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    let child = compositor.create_surface(&peer.qh(), ());
    let _subsurface = subcompositor.get_subsurface(&child, &parent, &peer.qh(), ());
    let _feedback = presentation.feedback(&child, &peer.qh(), 60);
    child.commit();
    parent.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    present_nested_frame(&mut comp.state, &manager, true, 1);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(peer.client.fates.get(&60), None, "not drawn while locked");
    present_nested_frame(&mut comp.state, &manager, false, 2);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(matches!(
        peer.client.fates.get(&60),
        Some(Fate::Presented { seq: 2, .. })
    ));
}

#[test]
fn queued_flip_delivers_presentation_feedback_before_frame_done() {
    use smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback::Kind;
    use smithay::utils::Monotonic;
    use smithay::wayland::presentation::Refresh;
    use tuna_compositor::frame_timing::{
        drawn_roots, pending_frame_work, refresh_of, take_feedback, take_frame_callbacks,
        QueuedFlip,
    };

    let (mut comp, mut manager) = compositor();
    let mut peer = connect(&mut comp, &mut manager);
    let presentation: WpPresentation = peer.bind(2);
    let (surface, _toplevel) = window(&mut peer, "shell");
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    peer.client.event_order.clear();

    // Frame 1 committed with both presentation feedback and wl_surface.frame.
    let _fb1 = presentation.feedback(&surface, &peer.qh(), 70);
    surface.frame(&peer.qh(), ());
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);

    let output = comp.state.primary_output().unwrap();
    let drawn: Vec<_> = drawn_roots(&comp.state, &manager, false)
        .into_iter()
        .map(|(surface, _)| surface)
        .collect();
    let mut flip1 = QueuedFlip {
        tearing: false,
        feedback: take_feedback(&drawn, &output),
        callbacks: take_frame_callbacks(&drawn),
    };
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(
        peer.client.event_order.is_empty(),
        "neither presentation nor frame callback is delivered while flip 1 is pending"
    );

    // Frame 2 committed while flip 1 is still in flight stays pending for flip 2.
    let _fb2 = presentation.feedback(&surface, &peer.qh(), 71);
    surface.frame(&peer.qh(), ());
    surface.commit();
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert!(peer.client.event_order.is_empty());
    assert!(pending_frame_work(&drawn));

    // Flip 1 completes: presentation feedback is emitted first, then frame.done.
    let now = comp.state.presentation_now();
    let refresh = refresh_of(&output);
    flip1
        .feedback
        .presented::<_, Monotonic>(now, Refresh::fixed(refresh), 1, Kind::Vsync);
    flip1.callbacks.send(&comp.state, now);
    pump(&mut comp, &mut manager, &mut [&mut peer]);

    assert_eq!(
        peer.client.fates.get(&70),
        Some(&Fate::Presented {
            seq: 1,
            refresh: 16_666_666,
        })
    );
    assert_eq!(peer.client.frames, 1);
    assert_eq!(peer.client.event_order, ["presented", "frame_done"]);
    assert_eq!(
        peer.client.fates.get(&71),
        None,
        "in-flight flip 1 must not complete or discard frame 2"
    );
    assert!(pending_frame_work(&drawn));

    // Flip 2 completes cleanly on the next scanout.
    let mut flip2 = QueuedFlip {
        tearing: false,
        feedback: take_feedback(&drawn, &output),
        callbacks: take_frame_callbacks(&drawn),
    };
    let now2 = comp.state.presentation_now();
    flip2
        .feedback
        .presented::<_, Monotonic>(now2, Refresh::fixed(refresh), 2, Kind::Vsync);
    flip2.callbacks.send(&comp.state, now2);
    pump(&mut comp, &mut manager, &mut [&mut peer]);
    assert_eq!(
        peer.client.fates.get(&71),
        Some(&Fate::Presented {
            seq: 2,
            refresh: 16_666_666,
        })
    );
    assert_eq!(peer.client.frames, 2);
    assert_eq!(
        peer.client.event_order,
        ["presented", "frame_done", "presented", "frame_done"]
    );
    assert!(!pending_frame_work(&drawn));
}

/// linux-drm-syncobj v1 (explicit sync) against a stand-in import device:
/// the errors Mutter's `meta-wayland-linux-drm-syncobj.c` raises that need
/// no timeline syncobj. The checks that do (acquire and release points on
/// a dmabuf, `no_buffer`, `conflicting_points`) are unit tests of the same
/// check in `explicit_sync.rs`; a timeline-capable GPU runs them for real.
#[cfg(feature = "drm")]
mod explicit_sync {
    use super::*;
    use std::os::fd::AsFd;
    use wayland_client::protocol::{wl_buffer::WlBuffer, wl_shm::WlShm};
    use wayland_protocols::wp::linux_dmabuf::zv1::client::{
        zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
        zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
    };
    use wayland_protocols::wp::linux_drm_syncobj::v1::client::{
        wp_linux_drm_syncobj_manager_v1::{self, WpLinuxDrmSyncobjManagerV1},
        wp_linux_drm_syncobj_surface_v1::{self, WpLinuxDrmSyncobjSurfaceV1},
        wp_linux_drm_syncobj_timeline_v1::WpLinuxDrmSyncobjTimelineV1,
    };

    wayland_client::delegate_noop!(Client: ignore WpLinuxDrmSyncobjManagerV1);
    wayland_client::delegate_noop!(Client: ignore WpLinuxDrmSyncobjSurfaceV1);
    wayland_client::delegate_noop!(Client: ignore WpLinuxDrmSyncobjTimelineV1);
    wayland_client::delegate_noop!(Client: ignore ZwpLinuxDmabufV1);
    wayland_client::delegate_noop!(Client: ignore ZwpLinuxBufferParamsV1);

    const SIZE: i32 = 4;

    /// A compositor offering linux-dmabuf and explicit sync, timelines
    /// importing on /dev/null (so every import fails).
    fn compositor() -> (TestCompositor, WindowManager) {
        let (mut comp, manager) = super::compositor();
        comp.state.enable_dmabuf(
            vec![smithay::backend::allocator::Format {
                code: smithay::backend::allocator::Fourcc::Argb8888,
                modifier: smithay::backend::allocator::Modifier::Linear,
            }],
            None,
        );
        let null = std::fs::File::open("/dev/null").unwrap();
        let device = smithay::backend::drm::DrmDeviceFd::new(smithay::utils::DeviceFd::from(
            std::os::fd::OwnedFd::from(null),
        ));
        assert!(comp
            .state
            .enable_explicit_sync(tuna_compositor::explicit_sync::SyncobjSupport {
                native_fence_sync: true,
                device_path: Some("/dev/null".into()),
                device: Some(device),
                timeline: true,
                eventfd: true,
            }));
        (comp, manager)
    }

    /// Like [`super::pump`], but a client may be disconnected on the way.
    fn pump(comp: &mut TestCompositor, manager: &mut WindowManager, peer: &mut Peer) {
        for _ in 0..ROUNDS {
            let _ = peer.queue.flush();
            comp.pump();
            manager.reconcile(&mut comp.state);
            comp.pump();
            if let Some(guard) = peer.queue.prepare_read() {
                let _ = guard.read();
            }
            let _ = peer.queue.dispatch_pending(&mut peer.client);
        }
    }

    /// The protocol error the compositor posted, as `(interface, code)`.
    fn error(peer: &Peer) -> Option<(String, u32)> {
        peer._conn
            .protocol_error()
            .map(|e| (e.object_interface, e.code))
    }

    /// A fresh client's surface and the syncobj manager.
    fn syncobj_client(
        comp: &mut TestCompositor,
        manager: &mut WindowManager,
    ) -> (Peer, WpLinuxDrmSyncobjManagerV1, WlSurface) {
        let peer = connect(comp, manager);
        let compositor: WlCompositor = peer.bind(6);
        let surface = compositor.create_surface(&peer.qh(), ());
        let syncobj: WpLinuxDrmSyncobjManagerV1 = peer.bind(1);
        (peer, syncobj, surface)
    }

    fn shm_buffer(peer: &Peer) -> WlBuffer {
        let file = tempfile::tempfile().unwrap();
        file.set_len((SIZE * SIZE * 4) as u64).unwrap();
        let shm: WlShm = peer.bind(1);
        let pool = shm.create_pool(file.as_fd(), SIZE * SIZE * 4, &peer.qh(), ());
        pool.create_buffer(
            0,
            SIZE,
            SIZE,
            SIZE * 4,
            wayland_client::protocol::wl_shm::Format::Argb8888,
            &peer.qh(),
            (),
        )
    }

    /// A linux-dmabuf buffer (linear ARGB8888; a memfd stands in for the
    /// dmabuf, which only drawing would notice).
    fn dmabuf_buffer(peer: &Peer) -> WlBuffer {
        let file = tempfile::tempfile().unwrap();
        file.set_len((SIZE * SIZE * 4) as u64).unwrap();
        let dmabuf: ZwpLinuxDmabufV1 = peer.bind(3);
        let params = dmabuf.create_params(&peer.qh(), ());
        params.add(file.as_fd(), 0, 0, (SIZE * 4) as u32, 0, 0);
        params.create_immed(
            SIZE,
            SIZE,
            smithay::backend::allocator::Fourcc::Argb8888 as u32,
            zwp_linux_buffer_params_v1::Flags::empty(),
            &peer.qh(),
            (),
        )
    }

    #[test]
    fn a_second_syncobj_surface_is_surface_exists() {
        let (mut comp, mut manager) = compositor();
        let (mut peer, syncobj, surface) = syncobj_client(&mut comp, &mut manager);
        syncobj.get_surface(&surface, &peer.qh(), ());
        pump(&mut comp, &mut manager, &mut peer);
        assert_eq!(error(&peer), None);
        syncobj.get_surface(&surface, &peer.qh(), ());
        pump(&mut comp, &mut manager, &mut peer);
        assert_eq!(
            error(&peer),
            Some((
                "wp_linux_drm_syncobj_manager_v1".into(),
                wp_linux_drm_syncobj_manager_v1::Error::SurfaceExists as u32
            ))
        );
    }

    #[test]
    fn a_timeline_that_does_not_import_is_invalid_timeline() {
        let (mut comp, mut manager) = compositor();
        let (mut peer, syncobj, _surface) = syncobj_client(&mut comp, &mut manager);
        let not_a_syncobj = tempfile::tempfile().unwrap();
        syncobj.import_timeline(not_a_syncobj.as_fd(), &peer.qh(), ());
        pump(&mut comp, &mut manager, &mut peer);
        assert_eq!(
            error(&peer),
            Some((
                "wp_linux_drm_syncobj_manager_v1".into(),
                wp_linux_drm_syncobj_manager_v1::Error::InvalidTimeline as u32
            ))
        );
    }

    /// Mutter checks the buffer type before the points: shm under explicit
    /// sync is `unsupported_buffer` even with no points set.
    #[test]
    fn an_shm_buffer_under_explicit_sync_is_unsupported_buffer() {
        let (mut comp, mut manager) = compositor();
        let (mut peer, syncobj, surface) = syncobj_client(&mut comp, &mut manager);
        let _sync = syncobj.get_surface(&surface, &peer.qh(), ());
        surface.attach(Some(&shm_buffer(&peer)), 0, 0);
        surface.commit();
        pump(&mut comp, &mut manager, &mut peer);
        assert_eq!(
            error(&peer),
            Some((
                "wp_linux_drm_syncobj_surface_v1".into(),
                wp_linux_drm_syncobj_surface_v1::Error::UnsupportedBuffer as u32
            ))
        );
    }

    /// A dmabuf attached without an acquire point is `no_acquire_point`
    /// (the spec's "if and only if"; upstream Smithay let it through).
    #[test]
    fn a_dmabuf_without_points_is_no_acquire_point() {
        let (mut comp, mut manager) = compositor();
        let (mut peer, syncobj, surface) = syncobj_client(&mut comp, &mut manager);
        let _sync = syncobj.get_surface(&surface, &peer.qh(), ());
        surface.attach(Some(&dmabuf_buffer(&peer)), 0, 0);
        surface.commit();
        pump(&mut comp, &mut manager, &mut peer);
        assert_eq!(
            error(&peer),
            Some((
                "wp_linux_drm_syncobj_surface_v1".into(),
                wp_linux_drm_syncobj_surface_v1::Error::NoAcquirePoint as u32
            ))
        );
    }

    /// Commits without a buffer or points are fine, and so is shm once the
    /// syncobj surface is gone (Mutter forgets it with the object).
    #[test]
    fn bufferless_commits_and_shm_after_destroy_are_accepted() {
        let (mut comp, mut manager) = compositor();
        let (mut peer, syncobj, surface) = syncobj_client(&mut comp, &mut manager);
        let sync = syncobj.get_surface(&surface, &peer.qh(), ());
        surface.commit();
        pump(&mut comp, &mut manager, &mut peer);
        assert_eq!(error(&peer), None);
        sync.destroy();
        surface.attach(Some(&shm_buffer(&peer)), 0, 0);
        surface.commit();
        pump(&mut comp, &mut manager, &mut peer);
        assert_eq!(error(&peer), None);
        // A second syncobj surface is allowed once the first is destroyed.
        let _again = syncobj.get_surface(&surface, &peer.qh(), ());
        pump(&mut comp, &mut manager, &mut peer);
        assert_eq!(error(&peer), None);
    }

    /// A recreated syncobj surface is the surface's one object, as the
    /// first was: another beside it is `surface_exists`.
    #[test]
    fn a_second_syncobj_surface_after_a_recreated_one_is_surface_exists() {
        let (mut comp, mut manager) = compositor();
        let (mut peer, syncobj, surface) = syncobj_client(&mut comp, &mut manager);
        syncobj.get_surface(&surface, &peer.qh(), ()).destroy();
        let _again = syncobj.get_surface(&surface, &peer.qh(), ());
        pump(&mut comp, &mut manager, &mut peer);
        assert_eq!(error(&peer), None);
        syncobj.get_surface(&surface, &peer.qh(), ());
        pump(&mut comp, &mut manager, &mut peer);
        assert_eq!(
            error(&peer),
            Some((
                "wp_linux_drm_syncobj_manager_v1".into(),
                wp_linux_drm_syncobj_manager_v1::Error::SurfaceExists as u32
            ))
        );
    }

    /// Commits are checked under a recreated syncobj surface too.
    #[test]
    fn a_dmabuf_without_points_on_a_recreated_syncobj_surface_is_no_acquire_point() {
        let (mut comp, mut manager) = compositor();
        let (mut peer, syncobj, surface) = syncobj_client(&mut comp, &mut manager);
        syncobj.get_surface(&surface, &peer.qh(), ()).destroy();
        let _again = syncobj.get_surface(&surface, &peer.qh(), ());
        surface.attach(Some(&dmabuf_buffer(&peer)), 0, 0);
        surface.commit();
        pump(&mut comp, &mut manager, &mut peer);
        assert_eq!(
            error(&peer),
            Some((
                "wp_linux_drm_syncobj_surface_v1".into(),
                wp_linux_drm_syncobj_surface_v1::Error::NoAcquirePoint as u32
            ))
        );
    }
}

// xdg_toplevel_drag_v1 (#364, #588): Mutter 51's meta-wayland-toplevel-drag.c.

use wayland_client::protocol::{
    wl_buffer::WlBuffer,
    wl_data_device::{self, WlDataDevice},
    wl_data_device_manager::{DndAction, WlDataDeviceManager},
    wl_data_offer::WlDataOffer,
    wl_data_source::{self, WlDataSource},
    wl_pointer::{self, WlPointer},
    wl_shm::{self, WlShm},
    wl_shm_pool::WlShmPool,
};
use wayland_protocols::xdg::toplevel_drag::v1::client::{
    xdg_toplevel_drag_manager_v1::{self, XdgToplevelDragManagerV1},
    xdg_toplevel_drag_v1::{self, XdgToplevelDragV1},
};

const BUTTON_LEFT: u32 = 0x110;

#[derive(Default)]
struct DragLog {
    /// Serials of wl_pointer button presses.
    presses: Vec<u32>,
    /// Serials of wl_touch downs.
    touch_downs: Vec<u32>,
    /// wl_data_source terminal events, in order.
    source: Vec<&'static str>,
    /// wl_data_device enters: surface, serial and offer.
    enters: Vec<(WlSurface, u32, Option<WlDataOffer>)>,
    drops: usize,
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
            serial,
            state: wayland_client::WEnum::Value(wl_pointer::ButtonState::Pressed),
            ..
        } = event
        {
            state.drag.presses.push(serial);
        }
    }
}

impl Dispatch<WlTouch, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WlTouch,
        event: wl_touch::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_touch::Event::Down { serial, .. } = event {
            state.drag.touch_downs.push(serial);
        }
    }
}

impl Dispatch<WlDataDevice, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::Enter {
                serial,
                surface,
                id,
                ..
            } => state.drag.enters.push((surface, serial, id)),
            wl_data_device::Event::Drop => state.drag.drops += 1,
            _ => {}
        }
    }

    wayland_client::event_created_child!(Client, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl Dispatch<WlDataSource, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Cancelled => state.drag.source.push("cancelled"),
            wl_data_source::Event::DndDropPerformed => state.drag.source.push("dnd_drop_performed"),
            wl_data_source::Event::DndFinished => state.drag.source.push("dnd_finished"),
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(Client: ignore WlDataDeviceManager);
wayland_client::delegate_noop!(Client: ignore WlDataOffer);
wayland_client::delegate_noop!(Client: ignore WlShm);
wayland_client::delegate_noop!(Client: ignore WlShmPool);
wayland_client::delegate_noop!(Client: ignore WlBuffer);
wayland_client::delegate_noop!(Client: ignore XdgToplevelDragManagerV1);
wayland_client::delegate_noop!(Client: ignore XdgToplevelDragV1);

/// A client with a pointer, a data device and the toplevel-drag global.
struct Dragger {
    peer: Peer,
    device: WlDataDevice,
    data: WlDataDeviceManager,
    drags: XdgToplevelDragManagerV1,
    shm: WlShm,
}

fn dragger(comp: &mut TestCompositor, manager: &mut WindowManager) -> Dragger {
    let mut peer = connect(comp, manager);
    let qh = peer.qh();
    let seat: WlSeat = peer.bind(5);
    let data: WlDataDeviceManager = peer.bind(3);
    let drags: XdgToplevelDragManagerV1 = peer.bind(1);
    let shm: WlShm = peer.bind(1);
    let device = data.get_data_device(&seat, &qh, ());
    let _pointer = seat.get_pointer(&qh, ());
    pump(comp, manager, &mut [&mut peer]);
    Dragger {
        peer,
        device,
        data,
        drags,
        shm,
    }
}

/// Give `surface` a `w`×`h` buffer, which shows (places) its window.
fn show(d: &mut Dragger, surface: &WlSurface, w: i32, h: i32) {
    use std::os::fd::AsFd;
    let qh = d.peer.qh();
    let stride = w * 4;
    let file = tempfile::tempfile().unwrap();
    file.set_len((stride * h) as u64).unwrap();
    let pool = d.shm.create_pool(file.as_fd(), stride * h, &qh, ());
    let buffer = pool.create_buffer(0, w, h, stride, wl_shm::Format::Argb8888, &qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.damage_buffer(0, 0, w, h);
    surface.commit();
    pool.destroy();
}

/// Map a toplevel and show it at 400×300; returns surface, role and id.
fn shown_window(
    comp: &mut TestCompositor,
    manager: &mut WindowManager,
    d: &mut Dragger,
    title: &str,
) -> (WlSurface, XdgToplevel, u64) {
    let (surface, toplevel) = window(&mut d.peer, title);
    pump(comp, manager, &mut [&mut d.peer]);
    show(d, &surface, 400, 300);
    pump(comp, manager, &mut [&mut d.peer]);
    (surface, toplevel, id_of(manager, title))
}

fn motion(manager: &mut WindowManager, comp: &mut TestCompositor, x: f64, y: f64) {
    manager.on_input(
        &mut comp.state,
        ManagerInput::Motion {
            pos: (x, y).into(),
            time: 20,
        },
    );
}

fn button(manager: &mut WindowManager, comp: &mut TestCompositor, pressed: bool) {
    manager.on_input(
        &mut comp.state,
        ManagerInput::Button {
            button: BUTTON_LEFT,
            pressed,
            time: 21,
        },
    );
}

const FINGER: u32 = 0;

fn touch(manager: &mut WindowManager, comp: &mut TestCompositor, input: ManagerInput) {
    manager.on_input(&mut comp.state, input);
    manager.on_input(&mut comp.state, ManagerInput::TouchFrame { time: 22 });
}

fn finger_down(manager: &mut WindowManager, comp: &mut TestCompositor, x: f64, y: f64) {
    let input = ManagerInput::TouchDown {
        slot: FINGER,
        pos: (x, y).into(),
        time: 22,
    };
    touch(manager, comp, input);
}

fn finger_to(manager: &mut WindowManager, comp: &mut TestCompositor, x: f64, y: f64) {
    let input = ManagerInput::TouchMotion {
        slot: FINGER,
        pos: (x, y).into(),
        time: 22,
    };
    touch(manager, comp, input);
}

fn finger_up(manager: &mut WindowManager, comp: &mut TestCompositor) {
    let input = ManagerInput::TouchUp {
        slot: FINGER,
        time: 22,
    };
    touch(manager, comp, input);
}

/// Touch `origin` at (x, y), the mouse left resting at (3, 400), and start
/// a drag from it as [`start_drag`] does.
fn start_touch_drag(
    comp: &mut TestCompositor,
    manager: &mut WindowManager,
    d: &mut Dragger,
    origin: &WlSurface,
    x: f64,
    y: f64,
) -> (WlDataSource, XdgToplevelDragV1) {
    motion(manager, comp, 3.0, 400.0);
    manager.set_touch_capability(&mut comp.state, true);
    let qh = d.peer.qh();
    let seat: WlSeat = d.peer.bind(5);
    let _touch = seat.get_touch(&qh, ());
    pump(comp, manager, &mut [&mut d.peer]);
    finger_down(manager, comp, x, y);
    pump(comp, manager, &mut [&mut d.peer]);
    let serial = *d
        .peer
        .client
        .drag
        .touch_downs
        .last()
        .expect("touch delivered");
    start_drag_with(comp, manager, d, origin, serial)
}

fn loc_of(manager: &WindowManager, id: u64) -> (i32, i32) {
    let loc = manager.geometry(id).expect("window managed").loc;
    (loc.x, loc.y)
}

/// Press on `origin` at (x, y) and start a drag from it with a fresh
/// source and its toplevel drag (made before start_drag, as the
/// protocol asks).
fn start_drag(
    comp: &mut TestCompositor,
    manager: &mut WindowManager,
    d: &mut Dragger,
    origin: &WlSurface,
    x: f64,
    y: f64,
) -> (WlDataSource, XdgToplevelDragV1) {
    motion(manager, comp, x, y);
    button(manager, comp, true);
    pump(comp, manager, &mut [&mut d.peer]);
    let serial = *d.peer.client.drag.presses.last().expect("press delivered");
    start_drag_with(comp, manager, d, origin, serial)
}

/// [`start_drag`] for the press or touch down that had `serial`.
fn start_drag_with(
    comp: &mut TestCompositor,
    manager: &mut WindowManager,
    d: &mut Dragger,
    origin: &WlSurface,
    serial: u32,
) -> (WlDataSource, XdgToplevelDragV1) {
    let qh = d.peer.qh();
    let source = d.data.create_data_source(&qh, ());
    source.offer("text/plain".into());
    source.set_actions(DndAction::Move);
    let drag = d.drags.get_xdg_toplevel_drag(&source, &qh, ());
    d.device.start_drag(Some(&source), origin, None, serial);
    pump(comp, manager, &mut [&mut d.peer]);
    assert!(comp.client_dnd_active(), "start_drag must be accepted");
    (source, drag)
}

/// Pump a client that may have been disconnected for a protocol error,
/// then report that error as (interface, code).
fn drag_protocol_error(
    comp: &mut TestCompositor,
    manager: &mut WindowManager,
    peer: &mut Peer,
) -> Option<(String, u32)> {
    for _ in 0..ROUNDS {
        let _ = peer.queue.flush();
        comp.pump();
        manager.reconcile(&mut comp.state);
        comp.pump();
        if let Some(guard) = peer.queue.prepare_read() {
            let _ = guard.read();
        }
        let _ = peer.queue.dispatch_pending(&mut peer.client);
    }
    peer._conn
        .protocol_error()
        .map(|e| (e.object_interface, e.code))
}

/// Chromium's detached tab: a new toplevel attached to the drag before it
/// is shown appears under the pointer at its offset and follows it; it
/// takes no part in choosing the drop target, and the drop leaves it
/// where it is. The source hears dnd_drop_performed first either way,
/// then cancelled if nothing accepted (drag_grab_release).
fn detached_tab_case(accept: bool) {
    let (mut comp, mut manager) = compositor();
    let mut d = dragger(&mut comp, &mut manager);
    let (tabs, _tabs_role, tabs_id) = shown_window(&mut comp, &mut manager, &mut d, "tabs");
    let (x, y) = loc_of(&manager, tabs_id);
    let (source, drag) = start_drag(
        &mut comp,
        &mut manager,
        &mut d,
        &tabs,
        f64::from(x + 100),
        f64::from(y + 20),
    );

    // The new window: attached, then mapped, then shown.
    let qh = d.peer.qh();
    let compositor: WlCompositor = d.peer.bind(6);
    let wm: XdgWmBase = d.peer.bind(6);
    let detached = compositor.create_surface(&qh, ());
    let xdg = wm.get_xdg_surface(&detached, &qh, ());
    let role = xdg.get_toplevel(&qh, ());
    role.set_title("detached".into());
    drag.attach(&role, 40, 10);
    detached.commit();
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    motion(&mut manager, &mut comp, 300.6, 500.4);
    show(&mut d, &detached, 200, 150);
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    let id = id_of(&manager, "detached");
    assert_eq!(
        loc_of(&manager, id),
        (260, 490),
        "shown under the pointer at its offset"
    );
    assert_eq!(
        manager.model().focused(),
        Some(id),
        "the window drag focuses it"
    );

    // Over both windows: the dragged one is not the target, tabs is.
    motion(
        &mut manager,
        &mut comp,
        f64::from(x + 260),
        f64::from(y + 184),
    );
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    assert_eq!(
        loc_of(&manager, id),
        (x + 220, y + 174),
        "follows the pointer"
    );
    let (target, serial, offer) = d
        .peer
        .client
        .drag
        .enters
        .last()
        .cloned()
        .expect("the drag entered a target");
    assert_eq!(
        target, tabs,
        "the dragged window takes no part in the hit test"
    );
    if accept {
        let offer = offer.expect("an offer for the source");
        offer.accept(serial, Some("text/plain".into()));
        offer.set_actions(DndAction::Move, DndAction::Move);
        pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    }

    button(&mut manager, &mut comp, false);
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    assert!(!comp.client_dnd_active());
    let expected: &[&str] = if accept {
        &["dnd_drop_performed"]
    } else {
        &["dnd_drop_performed", "cancelled"]
    };
    assert_eq!(d.peer.client.drag.source, expected);
    assert_eq!(d.peer.client.drag.drops, usize::from(accept));
    assert_eq!(loc_of(&manager, id), (x + 220, y + 174), "dropped in place");

    // After the drop the window stays put and the toplevel drag is inert.
    motion(&mut manager, &mut comp, 900.0, 600.0);
    drag.attach(&role, 0, 0);
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    assert_eq!(loc_of(&manager, id), (x + 220, y + 174));
    if accept {
        let (_, _, offer) = d.peer.client.drag.enters.last().cloned().unwrap();
        offer.unwrap().finish();
        pump(&mut comp, &mut manager, &mut [&mut d.peer]);
        assert_eq!(
            d.peer.client.drag.source,
            ["dnd_drop_performed", "dnd_finished"]
        );
    }
    drag.destroy();
    source.destroy();
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    assert!(d.peer._conn.protocol_error().is_none());
    std::mem::forget((compositor, wm, xdg));
}

#[test]
fn toplevel_drag_places_a_detached_window_under_the_pointer_and_drops_it_in_place() {
    detached_tab_case(false);
}

#[test]
fn toplevel_drag_accepted_drop_reports_drop_performed_once() {
    detached_tab_case(true);
}

/// A shown window attached during the drag moves with the pointer at
/// once; Escape cancels the drag and returns it to where it started.
#[test]
fn toplevel_drag_escape_returns_the_window_to_its_start() {
    let (mut comp, mut manager) = compositor();
    let mut d = dragger(&mut comp, &mut manager);
    let (tabs, tabs_role, id) = shown_window(&mut comp, &mut manager, &mut d, "tabs");
    let start = loc_of(&manager, id);
    let (_source, drag) = start_drag(
        &mut comp,
        &mut manager,
        &mut d,
        &tabs,
        f64::from(start.0 + 100),
        f64::from(start.1 + 20),
    );
    drag.attach(&tabs_role, 100, 20);
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    motion(&mut manager, &mut comp, 800.0, 500.0);
    assert_eq!(loc_of(&manager, id), (700, 480));
    motion(&mut manager, &mut comp, 650.5, 420.9);
    assert_eq!(loc_of(&manager, id), (550, 400));

    // The runtime's Escape path.
    assert!(comp.cancel_client_dnd(30));
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    assert_eq!(d.peer.client.drag.source, ["cancelled"]);
    assert_eq!(loc_of(&manager, id), start, "Escape restores the start");
    motion(&mut manager, &mut comp, 700.0, 300.0);
    assert_eq!(loc_of(&manager, id), start, "no longer attached");
    button(&mut manager, &mut comp, false);
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    assert!(d.peer._conn.protocol_error().is_none());
}

/// Destroying the attached toplevel detaches it (another may attach);
/// destroying the toplevel drag or the source mid-drag ends the
/// attachment where the window is, without an error.
#[test]
fn toplevel_drag_ends_cleanly_when_its_toplevel_drag_or_source_goes() {
    let (mut comp, mut manager) = compositor();
    let mut d = dragger(&mut comp, &mut manager);
    let (first, first_role, _) = shown_window(&mut comp, &mut manager, &mut d, "first");
    let (_second, second_role, second_id) = shown_window(&mut comp, &mut manager, &mut d, "second");
    // The drag origin is shown last, on top, so the press lands on it.
    let (tabs, _tabs_role, tabs_id) = shown_window(&mut comp, &mut manager, &mut d, "tabs");
    let (x, y) = loc_of(&manager, tabs_id);
    let (source, drag) = start_drag(
        &mut comp,
        &mut manager,
        &mut d,
        &tabs,
        f64::from(x + 10),
        f64::from(y + 10),
    );
    drag.attach(&first_role, 5, 5);
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    first_role.destroy();
    first.destroy();
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    drag.attach(&second_role, 50, 60);
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    motion(&mut manager, &mut comp, 600.0, 400.0);
    assert_eq!(
        loc_of(&manager, second_id),
        (550, 340),
        "the reattached window moves"
    );

    drag.destroy();
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    motion(&mut manager, &mut comp, 700.0, 450.0);
    assert_eq!(loc_of(&manager, second_id), (550, 340), "stops where it is");
    button(&mut manager, &mut comp, false);
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    assert_eq!(d.peer.client.drag.source, ["cancelled"], "an ordinary drop");
    assert!(d.peer._conn.protocol_error().is_none());

    // A second drag whose source goes away mid-drag.
    d.peer.client.drag.source.clear();
    let _ = source;
    let (x, y) = loc_of(&manager, tabs_id);
    let (source, drag) = start_drag(
        &mut comp,
        &mut manager,
        &mut d,
        &tabs,
        f64::from(x + 10),
        f64::from(y + 10),
    );
    drag.attach(&second_role, 50, 60);
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    motion(&mut manager, &mut comp, 640.0, 420.0);
    assert_eq!(loc_of(&manager, second_id), (590, 360));
    source.destroy();
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    motion(&mut manager, &mut comp, 500.0, 300.0);
    assert_eq!(
        loc_of(&manager, second_id),
        (590, 360),
        "stops with its source"
    );
    drag.attach(&second_role, 0, 0);
    button(&mut manager, &mut comp, false);
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    assert!(!comp.client_dnd_active());
    assert!(d.peer._conn.protocol_error().is_none());
}

/// A window put in `layout` from its floating rectangle, then attached to
/// a drag pressed at `press` inside it, with the matching offset.
struct ManagedDrag {
    comp: TestCompositor,
    manager: WindowManager,
    d: Dragger,
    drag: XdgToplevelDragV1,
    source: WlDataSource,
    surface: WlSurface,
    role: XdgToplevel,
    id: u64,
    layout: WindowLayout,
    /// Its rectangles while floating and in `layout`.
    floating: Rectangle<i32, Logical>,
    managed: Rectangle<i32, Logical>,
    /// The press, in the desktop.
    press: (i32, i32),
}

impl ManagedDrag {
    fn start(layout: WindowLayout, press: (i32, i32)) -> Self {
        Self::start_beside(layout, press, &[])
    }

    /// [`start`](Self::start) on the 1280x800 output at the origin, with
    /// `others` placed around it.
    fn start_beside(
        layout: WindowLayout,
        press: (i32, i32),
        others: &[Rectangle<i32, Logical>],
    ) -> Self {
        let (mut comp, mut manager) = compositor();
        for (index, rect) in others.iter().enumerate() {
            let name = format!("other-{index}");
            comp.state.add_output(&name, None, rect.size.w, rect.size.h);
            comp.state
                .set_output_location(&name, (rect.loc.x, rect.loc.y));
        }
        let mut d = dragger(&mut comp, &mut manager);
        let (tabs, role, id) = shown_window(&mut comp, &mut manager, &mut d, "tabs");
        let floating = manager.geometry(id).unwrap();
        assert!(match layout {
            WindowLayout::Maximized => manager.set_maximized(&mut comp.state, id, true),
            WindowLayout::Tiled(side) => manager.set_tiled(&mut comp.state, id, side),
            _ => unreachable!("maximized or tiled"),
        });
        // The client draws the size it was told, so a press anywhere in
        // the window lands on it.
        let managed = manager.geometry(id).unwrap();
        assert_ne!(managed.size, floating.size);
        pump(&mut comp, &mut manager, &mut [&mut d.peer]);
        show(&mut d, &tabs, managed.size.w, managed.size.h);
        pump(&mut comp, &mut manager, &mut [&mut d.peer]);
        assert_eq!(manager.geometry(id), Some(managed));
        let at = (managed.loc.x + press.0, managed.loc.y + press.1);
        let (source, drag) = start_drag(
            &mut comp,
            &mut manager,
            &mut d,
            &tabs,
            f64::from(at.0),
            f64::from(at.1),
        );
        // The drag takes the focus back.
        manager.focus(&mut comp.state, None);
        assert_eq!(manager.model().focused(), None);
        drag.attach(&role, press.0, press.1);
        pump(&mut comp, &mut manager, &mut [&mut d.peer]);
        let case = Self {
            comp,
            manager,
            d,
            drag,
            source,
            surface: tabs,
            role,
            id,
            layout,
            floating,
            managed,
            press: at,
        };
        case.assert_held("attached");
        assert_eq!(
            case.manager.model().focused(),
            Some(id),
            "the window drag focuses it before it is freed"
        );
        assert_eq!(
            case.manager
                .window_at((f64::from(at.0), f64::from(at.1)).into()),
            None,
            "it takes no part in the hit test before it is freed"
        );
        case
    }

    /// Move the pointer to `dx`, `dy` from the press.
    fn travel(&mut self, dx: i32, dy: i32) {
        let (x, y) = (self.press.0 + dx, self.press.1 + dy);
        motion(&mut self.manager, &mut self.comp, x.into(), y.into());
        self.pump();
    }

    fn pump(&mut self) {
        pump(&mut self.comp, &mut self.manager, &mut [&mut self.d.peer]);
    }

    /// The client maximizes or restores the window; a shortcut tiles it.
    fn relayout(&mut self, layout: WindowLayout) {
        match layout {
            WindowLayout::Maximized => self.role.set_maximized(),
            WindowLayout::Floating => self.role.unset_maximized(),
            WindowLayout::Tiled(side) => {
                assert!(self.manager.set_tiled(&mut self.comp.state, self.id, side));
            }
            _ => unreachable!("maximized, tiled or floating"),
        }
        self.pump();
        assert_eq!(self.manager.window_layout(self.id), Some(layout));
    }

    fn escape(&mut self) {
        assert!(self.comp.cancel_client_dnd(30));
        self.pump();
        assert_eq!(self.d.peer.client.drag.source, ["cancelled"]);
    }

    fn release(&mut self) {
        button(&mut self.manager, &mut self.comp, false);
        self.pump();
        assert!(!self.comp.client_dnd_active());
    }

    /// Still in its layout, where the layout put it.
    fn assert_held(&self, when: &str) {
        assert_eq!(
            self.manager.window_layout(self.id),
            Some(self.layout),
            "{when}"
        );
        assert_eq!(self.manager.geometry(self.id), Some(self.managed), "{when}");
    }

    /// Floating at its old size, the pointer (`dx`, `dy` from the press)
    /// at the same proportion of the frame as the press.
    fn assert_freed(&self, dx: i32, dy: i32) {
        assert_eq!(
            self.manager.window_layout(self.id),
            Some(WindowLayout::Floating)
        );
        let rect = self.manager.geometry(self.id).unwrap();
        assert_eq!(rect.size, self.floating.size);
        let scaled = |press: i32, old: i32, new: i32| {
            (f64::from(press) * f64::from(new) / f64::from(old)).round() as i32
        };
        let hotspot = (
            scaled(
                self.press.0 - self.managed.loc.x,
                self.managed.size.w,
                rect.size.w,
            ),
            scaled(
                self.press.1 - self.managed.loc.y,
                self.managed.size.h,
                rect.size.h,
            ),
        );
        assert_eq!(
            (rect.loc.x + hotspot.0, rect.loc.y + hotspot.1),
            (self.press.0 + dx, self.press.1 + dy),
            "the pointer keeps its proportion of the frame"
        );
    }

    /// Move the pointer to `x`, 30 px below the top of `output`'s work
    /// area, which the maximized window must fill from then on. The case
    /// goes on as if it had been pressed there.
    fn cross(&mut self, output: Rectangle<i32, Logical>, x: i32) {
        let work = work_area_of(output);
        self.d.peer.client.configured = None;
        self.press = (x, work.loc.y + 30);
        self.managed = work;
        self.floating.loc = work.loc;
        self.travel(0, 0);
        self.assert_held("on the output the pointer entered");
        assert_eq!(
            self.d.peer.client.configured,
            Some(((work.size.w, work.size.h), true)),
            "the client is told its new maximized size"
        );
    }

    /// The floating rectangle it had before its layout survives the drag.
    fn assert_restores(&mut self) {
        assert!(self.manager.restore_window(self.id));
        assert_eq!(self.manager.geometry(self.id), Some(self.floating));
        assert!(self.d.peer._conn.protocol_error().is_none());
    }
}

/// Mutter's update_move shakes a maximized window loose only at 48 px of
/// vertical travel (six drag thresholds) from the attach point.
#[test]
fn toplevel_drag_frees_a_maximized_window_at_48_px_of_vertical_travel() {
    let mut case = ManagedDrag::start(WindowLayout::Maximized, (300, 200));
    case.travel(600, 47);
    case.assert_held("47 px down, 600 px across");
    case.travel(-250, -47);
    case.assert_held("47 px up, 250 px across");
    case.travel(20, 48);
    case.assert_freed(20, 48);
    // It follows the pointer from then on, back over the press too.
    case.travel(60, 90);
    case.assert_freed(60, 90);
    case.travel(0, 0);
    case.assert_freed(0, 0);
    case.release();
    case.assert_freed(0, 0);
    assert!(case.d.peer._conn.protocol_error().is_none());
}

/// A tiled window comes loose on either axis, half or quarter.
#[test]
fn toplevel_drag_frees_a_tiled_window_at_48_px_on_either_axis() {
    for side in [TileSide::Left, TileSide::BottomRight] {
        let mut case = ManagedDrag::start(WindowLayout::Tiled(side), (200, 100));
        case.travel(47, -47);
        case.assert_held("47 px on both axes");
        case.travel(48, 0);
        case.assert_freed(48, 0);

        let mut case = ManagedDrag::start(WindowLayout::Tiled(side), (200, 100));
        case.travel(0, -48);
        case.assert_freed(0, -48);
    }
}

/// The travel counts from where the attach offset is on screen, not from
/// the pointer, and an offset outside the frame lands on its edge.
#[test]
fn toplevel_drag_measures_the_travel_from_the_attach_offset() {
    let mut case = ManagedDrag::start(WindowLayout::Maximized, (300, 200));
    case.drag.destroy();
    case.source.destroy();
    case.pump();
    case.release();
    let surface = case.surface.clone();
    let (_source, drag) = start_drag(
        &mut case.comp,
        &mut case.manager,
        &mut case.d,
        &surface,
        f64::from(case.press.0),
        f64::from(case.press.1),
    );
    // 40 px above the press and left of the frame.
    drag.attach(&case.role, -30, 160);
    case.pump();
    case.travel(0, 7);
    case.assert_held("47 px below the attach offset");
    case.travel(0, 8);
    let rect = case.manager.geometry(case.id).unwrap();
    assert_eq!(rect.size, case.floating.size);
    assert_eq!(rect.loc.x, case.press.0, "the proportion is clamped to 0");
}

/// Escape leaves a window that never came loose alone, and returns one
/// that did to its layout with its floating rectangle kept.
#[test]
fn toplevel_drag_escape_keeps_or_returns_the_layout() {
    for layout in [
        WindowLayout::Maximized,
        WindowLayout::Tiled(TileSide::Right),
    ] {
        for freed in [false, true] {
            let mut case = ManagedDrag::start(layout, (300, 200));
            if freed {
                case.travel(30, 120);
                case.assert_freed(30, 120);
            } else {
                case.travel(30, 40);
            }
            case.escape();
            case.assert_held("after Escape");
            case.travel(0, 200);
            case.assert_held("no longer attached");
            case.release();
            case.assert_restores();
        }
    }
}

/// A layout the client or a shortcut changes while the window is held:
/// it still comes loose with the pointer at the proportion of the frame it
/// was attached at, and Escape returns it to the layout it had then.
#[test]
fn toplevel_drag_keeps_the_attach_point_when_a_held_window_changes_layout() {
    for change in [
        WindowLayout::Floating,
        WindowLayout::Tiled(TileSide::Left),
        WindowLayout::Tiled(TileSide::BottomRight),
    ] {
        for moved in [false, true] {
            let mut case = ManagedDrag::start(WindowLayout::Maximized, (900, 200));
            case.travel(0, 10);
            case.relayout(change);
            if moved {
                case.travel(0, 60);
                case.assert_freed(0, 60);
                case.travel(-40, 90);
                case.assert_freed(-40, 90);
            }
            case.escape();
            case.assert_held("after Escape");
            case.assert_restores();
        }
    }

    // From one tile side to the other, and from a tile to maximized.
    for change in [
        WindowLayout::Tiled(TileSide::Right),
        WindowLayout::Maximized,
    ] {
        let mut case = ManagedDrag::start(WindowLayout::Tiled(TileSide::Left), (600, 200));
        case.relayout(change);
        case.travel(30, 60);
        case.assert_freed(30, 60);
        case.escape();
        case.assert_held("after Escape");
        case.assert_restores();
    }
}

/// A window its client restored while it was held is not tiled by a drop
/// on an edge before the pointer moved it.
#[test]
fn toplevel_drag_drop_after_a_held_window_changes_layout_keeps_the_change() {
    for change in [WindowLayout::Floating, WindowLayout::Tiled(TileSide::Right)] {
        let mut case = ManagedDrag::start(WindowLayout::Maximized, (300, 200));
        let edge = -case.press.0;
        case.travel(edge, 0);
        case.relayout(change);
        let rect = case.manager.geometry(case.id);
        case.release();
        assert_eq!(case.manager.window_layout(case.id), Some(change));
        assert_eq!(case.manager.geometry(case.id), rect);
    }
}

/// A window that is loose, or floated all along, and is maximized during
/// the drag is held again, as update_move goes by the present layout.
#[test]
fn toplevel_drag_holds_a_window_maximized_while_it_follows() {
    let loose = || {
        let mut case = ManagedDrag::start(WindowLayout::Maximized, (300, 200));
        case.travel(0, 60);
        case.assert_freed(0, 60);
        case.relayout(WindowLayout::Maximized);
        case.travel(80, 47);
        case.assert_held("maximized again, 47 px down");
        case
    };
    let mut case = loose();
    case.travel(80, 48);
    case.assert_freed(80, 48);

    let mut case = loose();
    case.escape();
    case.assert_held("after Escape");
    case.assert_restores();

    let mut case = loose();
    let edge = -case.press.0;
    case.travel(edge, 0);
    case.release();
    case.assert_held("dropped on the left edge");

    // Floating when its drag began.
    let (mut comp, mut manager) = compositor();
    let mut d = dragger(&mut comp, &mut manager);
    let (tabs, role, id) = shown_window(&mut comp, &mut manager, &mut d, "tabs");
    let start = manager.geometry(id).unwrap();
    let press = (start.loc.x + 100, start.loc.y + 20);
    let (_source, drag) = start_drag(
        &mut comp,
        &mut manager,
        &mut d,
        &tabs,
        f64::from(press.0),
        f64::from(press.1),
    );
    drag.attach(&role, 100, 20);
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    let at = |dx: i32, dy: i32| (f64::from(press.0 + dx), f64::from(press.1 + dy));
    let (x, y) = at(30, 30);
    motion(&mut manager, &mut comp, x, y);
    assert_eq!(loc_of(&manager, id), (start.loc.x + 30, start.loc.y + 30));
    role.set_maximized();
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    let maximized = manager.geometry(id);
    let (x, y) = at(200, 47);
    motion(&mut manager, &mut comp, x, y);
    assert_eq!(manager.window_layout(id), Some(WindowLayout::Maximized));
    assert_eq!(manager.geometry(id), maximized);
    assert!(comp.cancel_client_dnd(30));
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    assert_eq!(manager.window_layout(id), Some(WindowLayout::Maximized));
    assert_eq!(manager.geometry(id), maximized);
    assert!(manager.restore_window(id));
    assert_eq!(manager.geometry(id), Some(start), "where its drag began");
}

/// A held window its client makes fullscreen stays so, whatever the drag
/// does next.
#[test]
fn toplevel_drag_leaves_a_window_made_fullscreen_while_held() {
    for escape in [true, false] {
        let mut case = ManagedDrag::start(WindowLayout::Maximized, (300, 200));
        case.role.set_fullscreen(None);
        case.pump();
        let covering = case.manager.geometry(case.id);
        let edge = -case.press.0;
        case.travel(edge, 200);
        if escape {
            case.escape();
        } else {
            case.release();
        }
        assert_eq!(
            case.manager.window_layout(case.id),
            Some(WindowLayout::Fullscreen)
        );
        assert_eq!(case.manager.geometry(case.id), covering);
        case.assert_restores();
    }
}

/// A drop before the window came loose keeps its layout, even with the
/// pointer on an edge that would tile it.
#[test]
fn toplevel_drag_drop_before_the_threshold_keeps_the_layout() {
    let mut case = ManagedDrag::start(WindowLayout::Maximized, (300, 200));
    let edge = -case.press.0;
    case.travel(edge, 20);
    case.release();
    assert_eq!(
        case.d.peer.client.drag.source,
        ["dnd_drop_performed", "cancelled"]
    );
    case.assert_held("dropped on the left edge");
    case.assert_restores();

    // Tiled left, held near the top edge, which would maximize it.
    let mut case = ManagedDrag::start(WindowLayout::Tiled(TileSide::Left), (200, 5));
    let top = -case.press.1;
    case.travel(0, top);
    case.release();
    case.assert_held("dropped on the top edge");
    case.assert_restores();
}

/// Destroying the toplevel drag, or its source, before the window came
/// loose leaves the layout alone.
#[test]
fn toplevel_drag_ending_before_the_threshold_keeps_the_layout() {
    for by_source in [false, true] {
        let mut case = ManagedDrag::start(WindowLayout::Maximized, (300, 200));
        case.travel(100, 30);
        if by_source {
            case.source.destroy();
        } else {
            case.drag.destroy();
        }
        case.pump();
        case.travel(100, 200);
        case.assert_held("no longer attached");
        case.release();
        case.assert_restores();
    }
}

/// The output [`compositor`] makes, and a smaller one on its right.
fn first_output() -> Rectangle<i32, Logical> {
    Rectangle::new((0, 0).into(), (1280, 800).into())
}

fn second_output() -> Rectangle<i32, Logical> {
    Rectangle::new((1280, 0).into(), (1024, 600).into())
}

/// What a maximized window fills on `output`: all below the top bar.
fn work_area_of(output: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
    let top = tuna_compositor::windows::WORK_AREA_TOP;
    Rectangle::new(
        (output.loc.x, output.loc.y + top).into(),
        (output.size.w, output.size.h - top).into(),
    )
}

/// A window maximized on the first output and held 20 px below its top,
/// with the second output beside it.
fn held_beside_second() -> ManagedDrag {
    let case = ManagedDrag::start_beside(WindowLayout::Maximized, (300, 20), &[second_output()]);
    assert_eq!(case.managed, work_area_of(first_output()));
    case
}

/// Mutter's update_move takes a window that is still maximized to the
/// output whose work area has the pointer in its top 48 px, its restore
/// rectangle at that work area's origin; back again and on to a third too.
#[test]
fn toplevel_drag_moves_a_maximized_window_to_the_output_the_pointer_enters() {
    let mut case = held_beside_second();
    case.travel(979, 10);
    case.assert_held("on the last column of its own output");
    case.cross(second_output(), 1280);
    assert_eq!(case.manager.preferred_output(case.id), Some("other-0"));
    case.travel(500, 5);
    case.assert_held("further along the second output");
    case.release();
    case.assert_held("dropped on the second output");
    case.assert_restores();

    let third = Rectangle::new((-800, 0).into(), (800, 700).into());
    let mut case = ManagedDrag::start_beside(
        WindowLayout::Maximized,
        (300, 20),
        &[second_output(), third],
    );
    case.cross(second_output(), 1400);
    case.cross(first_output(), 1279);
    assert_eq!(case.manager.preferred_output(case.id), Some("tuna-0"));
    case.cross(third, -1);
    assert_eq!(case.manager.preferred_output(case.id), Some("other-1"));
    case.escape();
    case.assert_held("after Escape on the third output");
    case.assert_restores();

    // Narrower than the restored window, which reaches into the next one.
    let narrow = Rectangle::new((1280, 0).into(), (150, 600).into());
    let next = Rectangle::new((1430, 0).into(), (1024, 600).into());
    let mut case = ManagedDrag::start_beside(WindowLayout::Maximized, (300, 20), &[narrow, next]);
    case.cross(narrow, 1300);
    case.travel(20, 47);
    case.assert_held("on the narrow output");
    case.travel(20, 48);
    case.assert_freed(20, 48);
}

/// Only the top 48 px of the other work area take the window: it enters
/// this output, which reaches 300 px higher, far below them.
#[test]
fn toplevel_drag_keeps_a_maximized_window_when_the_pointer_enters_an_output_lower_down() {
    let higher = Rectangle::new((1280, -300).into(), (1024, 900).into());
    let mut case = ManagedDrag::start_beside(WindowLayout::Maximized, (300, 20), &[higher]);
    case.travel(1100, 47);
    case.assert_held("320 px below the top of the other work area");
    case.travel(1100, 48);
    case.assert_freed(1100, 48);

    // The band is 48 px: its last row takes the window, the next does not.
    for (below, taken) in [(47, true), (48, false)] {
        let lower = Rectangle::new((1280, 20 - below).into(), (1024, 900).into());
        let mut case = ManagedDrag::start_beside(WindowLayout::Maximized, (300, 20), &[lower]);
        case.travel(1100, 0);
        if taken {
            case.managed = work_area_of(lower);
        }
        case.assert_held("at the edge of the band");
    }
}

/// The 48 px that free the window count from where it crossed, and it is
/// freed with the pointer at its proportion of the new frame.
#[test]
fn toplevel_drag_counts_the_travel_from_the_crossing() {
    for travel in [48i32, -48] {
        let mut case = held_beside_second();
        case.travel(500, 25);
        case.cross(second_output(), 1900);
        case.travel(-60, travel - travel.signum());
        case.assert_held("47 px from the crossing");
        case.travel(-60, travel);
        case.assert_freed(-60, travel);
        case.travel(-200, 200);
        case.assert_freed(-200, 200);
        case.release();
        case.assert_freed(-200, 200);
    }
}

/// Escape leaves the window on the output it was taken to, also after it
/// came loose there.
#[test]
fn toplevel_drag_escape_keeps_the_output_a_maximized_window_moved_to() {
    for freed in [false, true] {
        let mut case = held_beside_second();
        case.cross(second_output(), 1700);
        if freed {
            case.travel(30, 120);
            case.assert_freed(30, 120);
        }
        case.escape();
        case.assert_held("after Escape");
        case.travel(-1000, 0);
        case.assert_held("no longer attached");
        case.release();
        case.assert_restores();
    }
}

/// Only a maximized window jumps: a tiled one, or one made fullscreen
/// while held, stays where its layout put it.
#[test]
fn toplevel_drag_moves_no_tiled_or_fullscreen_window_to_another_output() {
    let mut case = ManagedDrag::start_beside(
        WindowLayout::Tiled(TileSide::Right),
        (620, 20),
        &[second_output()],
    );
    case.travel(47, 0);
    assert!(case.press.0 + 47 >= second_output().loc.x);
    case.assert_held("on the second output, 47 px from the press");
    case.travel(48, 0);
    case.assert_freed(48, 0);

    let mut case = held_beside_second();
    case.role.set_fullscreen(None);
    case.pump();
    case.travel(1100, 0);
    assert_eq!(
        case.manager.window_layout(case.id),
        Some(WindowLayout::Fullscreen)
    );
    assert_eq!(case.manager.geometry(case.id), Some(first_output()));
}

impl ManagedDrag {
    fn set_edge_tiling(&mut self, edge_tiling: bool) {
        self.manager.apply_workspace_policy(
            &mut self.comp.state,
            tuna_shell_control::WorkspacePolicy {
                edge_tiling,
                ..Default::default()
            },
        );
        self.pump();
    }

    /// Move the pointer to `x`, `y` on the desktop.
    fn point(&mut self, x: i32, y: i32) {
        self.travel(x - self.press.0, y - self.press.1);
    }

    /// The window prefers `output`, where it is, so another monitor
    /// plugged in leaves it there.
    fn assert_stays_on(&mut self, output: &str, when: &str) {
        assert_eq!(
            self.manager.preferred_output(self.id),
            Some(output),
            "{when}"
        );
        let rect = self.manager.geometry(self.id);
        let before = self.comp.state.output_slices();
        self.comp.state.add_output("other-9", None, 512, 600);
        self.comp.state.set_output_location("other-9", (-512, 0));
        self.manager
            .relocate_for_monitors_changed(&self.comp.state, &before);
        self.manager.reapply_derived_layouts(&mut self.comp.state);
        assert_eq!(self.manager.geometry(self.id), rect, "{when}");
    }

    /// Floating at its old size, at (`x`, `y`).
    fn assert_floating_at(&self, x: i32, y: i32, when: &str) {
        assert_eq!(
            self.manager.window_layout(self.id),
            Some(WindowLayout::Floating),
            "{when}"
        );
        assert_eq!(
            self.manager.geometry(self.id),
            Some(Rectangle::new((x, y).into(), self.floating.size)),
            "{when}"
        );
    }
}

/// [`held_beside_second`] with edge tiling off, then shaken loose.
fn shaken_beside_second() -> ManagedDrag {
    let mut case = held_beside_second();
    case.set_edge_tiling(false);
    case.travel(0, 60);
    case.assert_freed(0, 60);
    case
}

/// With edge tiling off, Mutter's update_move maximizes a window it has
/// shaken loose again on the output whose work area has the pointer in its
/// top 48 px; it is then held as one maximized all along.
#[test]
fn toplevel_drag_remaximizes_a_shaken_window_on_another_output() {
    let mut case = shaken_beside_second();
    case.cross(second_output(), 1700);
    assert_eq!(case.manager.preferred_output(case.id), Some("other-0"));
    case.travel(20, 47);
    case.assert_held("47 px from where it was maximized again");
    case.travel(20, 48);
    case.assert_freed(20, 48);
    // And back to the first one.
    case.cross(first_output(), 600);
    assert_eq!(case.manager.preferred_output(case.id), Some("tuna-0"));
    case.release();
    case.assert_held("dropped");
    assert_eq!(
        case.d.peer.client.drag.source,
        ["dnd_drop_performed", "cancelled"]
    );
    case.assert_restores();
}

/// Escape afterwards leaves it maximized on the output it was taken to,
/// also when it came loose again there.
#[test]
fn toplevel_drag_escape_after_remaximizing_keeps_that_output() {
    for freed in [false, true] {
        let mut case = shaken_beside_second();
        case.cross(second_output(), 1700);
        if freed {
            case.travel(30, 120);
            case.assert_freed(30, 120);
        }
        case.escape();
        case.assert_held("after Escape");
        case.assert_restores();
    }
}

/// The band is 48 px: below it the shaken window only follows.
#[test]
fn toplevel_drag_remaximizes_a_shaken_window_only_in_the_top_48_px() {
    let work = work_area_of(second_output());
    for (below, taken) in [(47, true), (48, false)] {
        let mut case = shaken_beside_second();
        case.point(1700, work.loc.y + below);
        if taken {
            case.managed = work;
            case.assert_held("in the band");
        } else {
            assert_eq!(
                case.manager.window_layout(case.id),
                Some(WindowLayout::Floating)
            );
        }
    }
}

/// Mutter takes it to no output it is already on, nor to the one it was
/// last maximized on again; in either band it holds still.
#[test]
fn toplevel_drag_holds_a_shaken_window_in_the_band_of_its_own_output() {
    let top = work_area_of(second_output()).loc.y;
    // Carried to the second output below the band first.
    let mut case = shaken_beside_second();
    case.point(1700, 300);
    let carried = case.manager.geometry(case.id).unwrap();
    case.point(1750, top + 10);
    case.assert_floating_at(carried.loc.x, carried.loc.y, "already on that output");

    // Maximized there, freed, carried back below the band, and up again.
    let mut case = shaken_beside_second();
    case.cross(second_output(), 1700);
    case.point(600, 400);
    let carried = case.manager.geometry(case.id).unwrap();
    case.point(1700, top + 10);
    case.assert_floating_at(carried.loc.x, carried.loc.y, "last maximized there");

    // Taken there still maximized, which counts too.
    let mut case = held_beside_second();
    case.set_edge_tiling(false);
    case.cross(second_output(), 1700);
    case.travel(0, 60);
    case.assert_freed(0, 60);
    case.point(600, 400);
    let carried = case.manager.geometry(case.id).unwrap();
    case.point(1700, top + 10);
    case.assert_floating_at(carried.loc.x, carried.loc.y, "moved there maximized");
}

/// Edge tiling on or a window floating from the start: neither is
/// maximized on the other output.
#[test]
fn toplevel_drag_remaximizes_no_other_window() {
    let top = work_area_of(second_output()).loc.y;
    let floats = |manager: &WindowManager, id: u64| {
        assert_eq!(manager.window_layout(id), Some(WindowLayout::Floating));
    };

    let mut case = held_beside_second();
    case.travel(0, 60);
    case.point(1700, top + 10);
    floats(&case.manager, case.id);

    // Edge tiling goes by the moment it was shaken loose.
    let mut case = held_beside_second();
    case.travel(0, 60);
    case.set_edge_tiling(false);
    case.point(1700, top + 10);
    floats(&case.manager, case.id);

    let mut case = tiled_beside_second(TileSide::Left);
    case.travel(0, 60);
    case.point(1700, top + 10);
    floats(&case.manager, case.id);

    let (mut comp, mut manager) = compositor();
    comp.state
        .add_output("other-0", None, second_output().size.w, 600);
    comp.state.set_output_location("other-0", (1280, 0));
    manager.apply_workspace_policy(
        &mut comp.state,
        tuna_shell_control::WorkspacePolicy {
            edge_tiling: false,
            ..Default::default()
        },
    );
    let mut d = dragger(&mut comp, &mut manager);
    let (tabs, role, id) = shown_window(&mut comp, &mut manager, &mut d, "tabs");
    let start = manager.geometry(id).unwrap();
    let (_source, drag) = start_drag(
        &mut comp,
        &mut manager,
        &mut d,
        &tabs,
        f64::from(start.loc.x + 100),
        f64::from(start.loc.y + 20),
    );
    drag.attach(&role, 100, 20);
    pump(&mut comp, &mut manager, &mut [&mut d.peer]);
    motion(&mut manager, &mut comp, 1700.0, f64::from(top + 10));
    floats(&manager, id);
    assert_eq!(loc_of(&manager, id), (1600, top - 10));
}

/// A window tiled on the first output and pressed 20 px below its top,
/// with the second output beside it.
fn tiled_beside_second(side: TileSide) -> ManagedDrag {
    ManagedDrag::start_beside(WindowLayout::Tiled(side), (300, 20), &[second_output()])
}

/// [`tiled_beside_second`] with edge tiling off, then shaken loose.
fn shaken_from_tile(side: TileSide) -> ManagedDrag {
    let mut case = tiled_beside_second(side);
    case.set_edge_tiling(false);
    case.travel(0, 60);
    case.assert_freed(0, 60);
    case
}

/// update_move's `shaken_loose` covers a tile freed on either axis too:
/// the top of another output maximizes the window, and a drop keeps it.
#[test]
fn toplevel_drag_remaximizes_a_window_shaken_from_a_tile() {
    for (side, travel) in [
        (TileSide::Left, (48, 0)),
        (TileSide::Left, (0, 60)),
        (TileSide::BottomRight, (-48, 0)),
    ] {
        let mut case = tiled_beside_second(side);
        case.set_edge_tiling(false);
        case.travel(travel.0, travel.1);
        case.assert_freed(travel.0, travel.1);
        case.layout = WindowLayout::Maximized;
        case.cross(second_output(), 1700);
        assert_eq!(case.manager.preferred_output(case.id), Some("other-0"));
        case.release();
        case.assert_held("dropped");
        case.assert_restores();
    }
}

/// The motion that frees the tile only restores it: landing in the other
/// output's band, it floats there, already on that output, until the band
/// of another one takes it.
#[test]
fn toplevel_drag_only_restores_a_tile_on_the_motion_that_frees_it() {
    let top = work_area_of(second_output()).loc.y;
    let mut case = tiled_beside_second(TileSide::Right);
    case.set_edge_tiling(false);
    for x in [1700, 1701] {
        case.point(x, top + 10);
        assert_eq!(
            case.manager.window_layout(case.id),
            Some(WindowLayout::Floating),
            "{x}"
        );
    }
    case.point(600, top + 10);
    assert_eq!(
        case.manager.window_layout(case.id),
        Some(WindowLayout::Maximized)
    );
    assert_eq!(
        case.manager.geometry(case.id),
        Some(work_area_of(first_output()))
    );
}

/// Neither its own output's band nor a pointer below the band maximizes a
/// window shaken from a tile, and a drop leaves it floating.
#[test]
fn toplevel_drag_keeps_a_window_shaken_from_a_tile_floating_outside_the_band() {
    let work = work_area_of(second_output());
    for (x, y) in [(600, work.loc.y + 10), (1700, work.loc.y + 48)] {
        let mut case = shaken_from_tile(TileSide::Left);
        case.point(x, y);
        assert_eq!(
            case.manager.window_layout(case.id),
            Some(WindowLayout::Floating)
        );
        let rect = case.manager.geometry(case.id);
        case.release();
        assert_eq!(case.manager.geometry(case.id), rect);
        assert_eq!(
            case.manager.window_layout(case.id),
            Some(WindowLayout::Floating)
        );
    }
}

/// Mutter's Escape restores the initial tile on its own monitor, though
/// the drag maximized the window on another one meanwhile.
#[test]
fn toplevel_drag_escape_after_remaximizing_a_tile_tiles_it_where_it_was() {
    let mut case = shaken_from_tile(TileSide::Left);
    let (layout, managed, floating) = (case.layout, case.managed, case.floating);
    case.layout = WindowLayout::Maximized;
    case.cross(second_output(), 1700);
    case.escape();
    (case.layout, case.managed, case.floating) = (layout, managed, floating);
    case.assert_held("after Escape");
    case.assert_stays_on("tuna-0", "tiled where it was");
    case.assert_restores();
}

/// Mutter's Escape maximizes a window still shaken loose, whatever tile it
/// started in, on the monitor it is on.
#[test]
fn toplevel_drag_escape_maximizes_a_window_still_shaken_from_a_tile() {
    for (remaximized, x, output) in [
        (false, 600, first_output()),
        (false, 1700, second_output()),
        (true, 1700, second_output()),
    ] {
        let mut case = shaken_from_tile(TileSide::Left);
        if remaximized {
            case.layout = WindowLayout::Maximized;
            case.cross(second_output(), x);
            case.travel(0, 60);
            case.assert_freed(0, 60);
        } else {
            case.point(x, 300);
        }
        case.escape();
        assert_eq!(
            case.manager.window_layout(case.id),
            Some(WindowLayout::Maximized),
            "{remaximized} {x}"
        );
        assert_eq!(case.manager.geometry(case.id), Some(work_area_of(output)));
        let name = if output == first_output() {
            "tuna-0"
        } else {
            "other-0"
        };
        case.assert_stays_on(name, "maximized where it was");
    }

    // Its client maximized it again meanwhile.
    let mut case = shaken_from_tile(TileSide::Left);
    case.relayout(WindowLayout::Maximized);
    case.escape();
    assert_eq!(
        case.manager.window_layout(case.id),
        Some(WindowLayout::Maximized)
    );
}

/// The output a drag leaves a window on is the one it prefers, however
/// the drag ends.
#[test]
fn toplevel_drag_end_notes_the_output_the_window_is_left_on() {
    let top = work_area_of(second_output()).loc.y;
    // Floating, dropped; maximized or tiled by a drop on an edge; or left
    // there by its toplevel drag going.
    for (end, x, y, layout) in [
        ("drop", 1700, 300, WindowLayout::Floating),
        ("drop on top", 1700, top, WindowLayout::Maximized),
        (
            "drop on the side",
            2303,
            300,
            WindowLayout::Tiled(TileSide::Right),
        ),
        ("destroy", 1700, 300, WindowLayout::Floating),
    ] {
        let mut case = held_beside_second();
        case.travel(0, 60);
        case.assert_freed(0, 60);
        case.point(x, y);
        if end == "destroy" {
            case.drag.destroy();
            case.pump();
        } else {
            case.release();
        }
        assert_eq!(case.manager.window_layout(case.id), Some(layout), "{end}");
        case.assert_stays_on("other-0", end);
    }

    // Escape takes a floating one back to the output it started on.
    let mut case = held_beside_second();
    case.travel(0, 60);
    case.point(1700, 300);
    case.escape();
    case.assert_stays_on("tuna-0", "Escape");
}

type BeginDrag = fn(
    &mut TestCompositor,
    &mut WindowManager,
    &mut Dragger,
    &WlSurface,
    f64,
    f64,
) -> (WlDataSource, XdgToplevelDragV1);

/// Scroll mode with two columns, "first" then "tabs" (focused), and a
/// drag from "tabs" pressed 100, 20 inside it.
struct StripDrag {
    comp: TestCompositor,
    manager: WindowManager,
    d: Dragger,
    drag: XdgToplevelDragV1,
    source: WlDataSource,
    tabs: WlSurface,
    tabs_role: XdgToplevel,
    tabs_id: u64,
    first: WlSurface,
    first_role: XdgToplevel,
    first_id: u64,
}

impl StripDrag {
    fn start() -> Self {
        Self::start_with(&[], false)
    }

    /// The drag is made by a finger, the mouse resting at the left edge.
    fn touched() -> Self {
        Self::start_from(&[], false, start_touch_drag)
    }

    /// With `between` columns after "first", and "tabs" (and them) on the
    /// second workspace with `below`.
    fn start_with(between: &[&str], below: bool) -> Self {
        Self::start_from(between, below, start_drag)
    }

    fn start_from(between: &[&str], below: bool, begin: BeginDrag) -> Self {
        let (mut comp, mut manager) = compositor();
        manager.set_layout_mode(&mut comp.state, LayoutMode::Scrolling);
        assert_eq!(manager.layout_mode(), LayoutMode::Scrolling);
        let mut d = dragger(&mut comp, &mut manager);
        let (first, first_role, first_id) = shown_window(&mut comp, &mut manager, &mut d, "first");
        if below {
            assert!(manager.switch_relative(&mut comp.state, 1));
        }
        for title in between {
            shown_window(&mut comp, &mut manager, &mut d, title);
        }
        let (tabs, tabs_role, tabs_id) = shown_window(&mut comp, &mut manager, &mut d, "tabs");
        // The client draws the size its column gave it.
        let size = manager.geometry(tabs_id).unwrap().size;
        show(&mut d, &tabs, size.w, size.h);
        pump(&mut comp, &mut manager, &mut [&mut d.peer]);
        assert_eq!(manager.window_layout(tabs_id), Some(WindowLayout::Strip));
        let (x, y) = loc_of(&manager, tabs_id);
        let (source, drag) = begin(
            &mut comp,
            &mut manager,
            &mut d,
            &tabs,
            f64::from(x + 100),
            f64::from(y + 20),
        );
        Self {
            comp,
            manager,
            d,
            drag,
            source,
            tabs,
            tabs_role,
            tabs_id,
            first,
            first_role,
            first_id,
        }
    }

    fn pump(&mut self) {
        pump(&mut self.comp, &mut self.manager, &mut [&mut self.d.peer]);
    }

    fn motion(&mut self, x: i32, y: i32) {
        motion(&mut self.manager, &mut self.comp, x.into(), y.into());
        self.pump();
    }

    /// Motion, with nothing reconciled after it.
    fn drag_to(&mut self, x: i32, y: i32) {
        motion(&mut self.manager, &mut self.comp, x.into(), y.into());
    }

    fn release(&mut self) {
        button(&mut self.manager, &mut self.comp, false);
        self.pump();
        assert!(!self.comp.client_dnd_active());
    }

    fn finger(&mut self, x: i32, y: i32) {
        finger_to(&mut self.manager, &mut self.comp, x.into(), y.into());
        self.pump();
    }

    fn lift_finger(&mut self) {
        finger_up(&mut self.manager, &mut self.comp);
        self.pump();
        assert!(!self.comp.client_dnd_active());
    }

    fn rect(&self, id: u64) -> Rectangle<i32, Logical> {
        self.manager.geometry(id).unwrap()
    }

    /// A new toplevel attached to the drag, then shown.
    fn detach(&mut self) -> (WlSurface, XdgToplevel, u64) {
        let (surface, role) = window(&mut self.d.peer, "detached");
        self.drag.attach(&role, 40, 10);
        self.pump();
        show(&mut self.d, &surface, 200, 150);
        self.pump();
        let id = id_of(&self.manager, "detached");
        (surface, role, id)
    }

    /// A dialog of `parent`, shown.
    fn dialog(&mut self, parent: &XdgToplevel, title: &str) -> (WlSurface, XdgToplevel, u64) {
        let (surface, role) = window(&mut self.d.peer, title);
        role.set_parent(Some(parent));
        self.pump();
        show(&mut self.d, &surface, 200, 150);
        self.pump();
        let id = id_of(&self.manager, title);
        (surface, role, id)
    }

    /// Both columns side by side again, "first" to the left.
    fn assert_two_columns(&self) {
        assert_eq!(
            self.manager.window_layout(self.tabs_id),
            Some(WindowLayout::Strip)
        );
        assert!(self.rect(self.first_id).loc.x < self.rect(self.tabs_id).loc.x);
        assert_eq!(self.manager.render_geometry(self.tabs_id), {
            Some(self.rect(self.tabs_id))
        });
    }
}

#[test]
fn toplevel_drag_in_scroll_mode_follows_a_detached_window_and_drops_it_into_the_strip() {
    let mut case = StripDrag::start();
    case.motion(600, 400);
    let (_surface, _role, id) = case.detach();
    assert_eq!(case.manager.window_layout(id), Some(WindowLayout::Strip));
    assert_eq!(loc_of(&case.manager, id), (560, 390), "under the pointer");
    case.motion(300, 500);
    assert_eq!(loc_of(&case.manager, id), (260, 490), "follows");
    assert_eq!(case.manager.render_geometry(id), Some(case.rect(id)));
    assert_ne!(
        case.manager.window_at((300.0, 500.0).into()),
        Some(id),
        "takes no part in the hit test"
    );

    // Left of every column: it becomes the first one.
    case.motion(2, 400);
    case.release();
    let dropped = case.rect(id);
    assert!(
        dropped.loc.x < case.rect(case.first_id).loc.x,
        "{dropped:?}"
    );
    assert_eq!(case.manager.window_layout(id), Some(WindowLayout::Strip));
    assert_eq!(case.manager.render_geometry(id), Some(dropped));
    case.motion(900, 600);
    assert_eq!(case.rect(id), dropped, "no longer attached");
    assert!(case.d.peer._conn.protocol_error().is_none());
}

#[test]
fn toplevel_drag_in_scroll_mode_moves_a_shown_column() {
    let mut case = StripDrag::start();
    case.drag.attach(&case.tabs_role, 100, 20);
    case.pump();
    case.motion(600, 400);
    assert_eq!(loc_of(&case.manager, case.tabs_id), (500, 380));
    case.motion(2, 400);
    case.release();
    assert!(case.rect(case.tabs_id).loc.x < case.rect(case.first_id).loc.x);
    assert_eq!(
        case.manager.window_layout(case.tabs_id),
        Some(WindowLayout::Strip)
    );
}

#[test]
fn toplevel_drag_in_scroll_mode_escape_returns_the_column_and_view() {
    let mut case = StripDrag::start();
    let before = (case.rect(case.first_id), case.rect(case.tabs_id));
    case.drag.attach(&case.tabs_role, 100, 20);
    case.pump();
    case.motion(2, 400);
    assert!(case.comp.cancel_client_dnd(30));
    case.pump();
    assert_eq!((case.rect(case.first_id), case.rect(case.tabs_id)), before);
    case.assert_two_columns();
    case.motion(700, 300);
    assert_eq!(case.rect(case.tabs_id), before.1, "no longer attached");
}

#[test]
fn toplevel_drag_in_scroll_mode_moves_a_floating_layer_window_like_gnome() {
    let mut case = StripDrag::start();
    assert!(case
        .manager
        .toggle_strip_float(&mut case.comp.state, case.tabs_id));
    case.pump();
    // Back from its column, the client picks the floating size.
    show(&mut case.d, &case.tabs, 400, 300);
    case.pump();
    case.drag.attach(&case.tabs_role, 100, 20);
    case.pump();
    case.motion(600, 400);
    assert_eq!(loc_of(&case.manager, case.tabs_id), (500, 380));
    case.release();
    assert_eq!(loc_of(&case.manager, case.tabs_id), (500, 380));
    assert_eq!(
        case.manager.window_layout(case.tabs_id),
        Some(WindowLayout::Floating)
    );
}

#[test]
fn toplevel_drag_in_scroll_mode_follows_the_finger_of_a_touch_drag() {
    let mut case = StripDrag::touched();
    case.drag.attach(&case.tabs_role, 100, 20);
    case.pump();
    case.finger(900, 500);
    assert_eq!(loc_of(&case.manager, case.tabs_id), (800, 480), "follows");
    // The mouse does not take the window over.
    case.motion(3, 300);
    assert_eq!(loc_of(&case.manager, case.tabs_id), (800, 480));
    case.lift_finger();
    case.assert_two_columns();
}

#[test]
fn toplevel_drag_in_scroll_mode_drops_a_detached_window_where_the_finger_lifts() {
    let mut case = StripDrag::touched();
    case.finger(900, 500);
    let (_surface, _role, id) = case.detach();
    assert_eq!(loc_of(&case.manager, id), (860, 490), "under the finger");
    case.finger(1270, 400);
    assert_eq!(loc_of(&case.manager, id), (1230, 390), "follows");
    case.lift_finger();
    assert!(
        case.rect(id).loc.x > case.rect(case.tabs_id).loc.x,
        "{:?}",
        case.rect(id)
    );
    assert_eq!(case.manager.window_layout(id), Some(WindowLayout::Strip));
}

#[test]
fn toplevel_drag_moves_a_floating_window_with_the_finger() {
    for scrolling in [true, false] {
        let mut case = StripDrag::touched();
        if scrolling {
            assert!(case
                .manager
                .toggle_strip_float(&mut case.comp.state, case.tabs_id));
        } else {
            case.manager
                .set_layout_mode(&mut case.comp.state, LayoutMode::Windowed);
        }
        case.pump();
        show(&mut case.d, &case.tabs, 400, 300);
        case.pump();
        case.drag.attach(&case.tabs_role, 100, 20);
        case.pump();
        case.finger(900, 500);
        assert_eq!(loc_of(&case.manager, case.tabs_id), (800, 480));
        case.motion(3, 300);
        assert_eq!(loc_of(&case.manager, case.tabs_id), (800, 480));
        case.lift_finger();
        assert_eq!(loc_of(&case.manager, case.tabs_id), (800, 480));
        assert_eq!(
            case.manager.window_layout(case.tabs_id),
            Some(WindowLayout::Floating),
            "the resting mouse, on the left edge, tiles nothing"
        );
    }
}

/// A drop at the screen edge tiles where the finger lifts.
#[test]
fn toplevel_drag_tiles_a_window_dropped_at_the_edge_by_a_finger() {
    let mut case = StripDrag::touched();
    case.manager
        .set_layout_mode(&mut case.comp.state, LayoutMode::Windowed);
    case.manager.apply_workspace_policy(
        &mut case.comp.state,
        tuna_shell_control::WorkspacePolicy {
            edge_tiling: true,
            ..Default::default()
        },
    );
    case.pump();
    show(&mut case.d, &case.tabs, 400, 300);
    case.pump();
    case.drag.attach(&case.tabs_role, 100, 20);
    case.pump();
    case.finger(1279, 400);
    case.lift_finger();
    assert!(matches!(
        case.manager.window_layout(case.tabs_id),
        Some(WindowLayout::Tiled(_))
    ));
}

/// The device cancels its touches, or a shell gesture claims them.
const TOUCH_CANCELS: [fn(&mut WindowManager, &mut TestCompositor); 2] = [
    |manager, comp| touch(manager, comp, ManagerInput::TouchCancel { time: 22 }),
    |manager, comp| manager.claim_touches(&mut comp.state),
];

/// A cancelled finger is no drop: the lifted column goes back.
#[test]
fn toplevel_drag_in_scroll_mode_returns_the_column_when_the_touch_is_cancelled() {
    for cancel in TOUCH_CANCELS {
        let mut case = StripDrag::touched();
        let start = (case.rect(case.first_id), case.rect(case.tabs_id));
        case.drag.attach(&case.tabs_role, 100, 20);
        case.pump();
        case.finger(2, 400);
        cancel(&mut case.manager, &mut case.comp);
        case.pump();
        assert!(!case.comp.client_dnd_active());
        case.assert_two_columns();
        assert_eq!(
            (case.rect(case.first_id), case.rect(case.tabs_id)),
            start,
            "its column and view"
        );
    }
}

/// Nor does it tile at the screen edge.
#[test]
fn toplevel_drag_does_not_tile_a_window_when_the_touch_is_cancelled_at_the_edge() {
    for cancel in TOUCH_CANCELS {
        let mut case = StripDrag::touched();
        case.manager
            .set_layout_mode(&mut case.comp.state, LayoutMode::Windowed);
        case.manager.apply_workspace_policy(
            &mut case.comp.state,
            tuna_shell_control::WorkspacePolicy {
                edge_tiling: true,
                ..Default::default()
            },
        );
        case.pump();
        show(&mut case.d, &case.tabs, 400, 300);
        case.pump();
        let start = loc_of(&case.manager, case.tabs_id);
        case.drag.attach(&case.tabs_role, 100, 20);
        case.pump();
        case.finger(1279, 400);
        cancel(&mut case.manager, &mut case.comp);
        case.pump();
        assert!(!case.comp.client_dnd_active());
        assert_eq!(
            case.manager.window_layout(case.tabs_id),
            Some(WindowLayout::Floating)
        );
        assert_eq!(loc_of(&case.manager, case.tabs_id), start);
    }
}

#[test]
fn toplevel_drag_in_scroll_mode_ends_cleanly_when_its_source_or_toplevel_goes() {
    // The source goes: the window joins the strip where the pointer is.
    let mut case = StripDrag::start();
    case.drag.attach(&case.tabs_role, 100, 20);
    case.pump();
    case.motion(2, 400);
    case.source.destroy();
    case.pump();
    assert!(case.rect(case.tabs_id).loc.x < case.rect(case.first_id).loc.x);
    let dropped = case.rect(case.tabs_id);
    case.motion(600, 400);
    assert_eq!(case.rect(case.tabs_id), dropped);
    case.release();

    // The toplevel goes: the strip closes up.
    let mut case = StripDrag::start();
    let first = case.rect(case.first_id);
    case.motion(600, 400);
    let (surface, role, id) = case.detach();
    role.destroy();
    surface.destroy();
    case.pump();
    assert!(case.manager.geometry(id).is_none());
    case.assert_two_columns();
    assert_eq!(case.rect(case.first_id).size, first.size);
    case.release();
    assert!(case.d.peer._conn.protocol_error().is_none());
}

#[test]
fn toplevel_drag_in_scroll_mode_lets_go_on_a_workspace_or_mode_change() {
    let mut case = StripDrag::start();
    case.drag.attach(&case.tabs_role, 100, 20);
    case.pump();
    case.motion(600, 400);
    assert!(case.manager.switch_relative(&mut case.comp.state, 1));
    case.pump();
    assert!(case.manager.switch_relative(&mut case.comp.state, -1));
    case.pump();
    case.assert_two_columns();
    let rect = case.rect(case.tabs_id);
    case.motion(700, 420);
    assert_eq!(case.rect(case.tabs_id), rect, "let go");
    case.release();

    let mut case = StripDrag::start();
    case.drag.attach(&case.tabs_role, 100, 20);
    case.pump();
    case.motion(600, 400);
    case.manager
        .set_layout_mode(&mut case.comp.state, LayoutMode::Windowed);
    case.pump();
    let rect = case.rect(case.tabs_id);
    case.motion(700, 420);
    assert_eq!(case.rect(case.tabs_id), rect, "let go");
    case.release();
}

#[test]
fn toplevel_drag_in_scroll_mode_drops_into_another_outputs_strip() {
    let mut case = StripDrag::start_with(&["b", "c"], false);
    case.comp.state.add_output("secondary", None, 1024, 768);
    case.comp.state.set_output_location("secondary", (1280, 0));
    case.manager.apply_workspace_policy(
        &mut case.comp.state,
        tuna_shell_control::WorkspacePolicy {
            only_on_primary: false,
            ..Default::default()
        },
    );
    case.pump();
    case.drag.attach(&case.first_role, 100, 20);
    case.pump();
    case.motion(1800, 400);
    case.release();
    let strips = case.manager.strips_summary();
    let secondary = strips
        .as_array()
        .unwrap()
        .iter()
        .find(|strip| strip["output"] == "secondary" && !strip["columns"][0].is_null())
        .expect("a column on the secondary");
    assert_eq!(secondary["columns"], serde_json::json!([[case.first_id]]));
}

#[test]
fn toplevel_drag_in_scroll_mode_keeps_the_window_at_the_pointer_while_the_edge_scrolls() {
    let mut case = StripDrag::start_with(&["b", "c", "d"], false);
    let parent = case.tabs_role.clone();
    let (_surface, _role, dialog) = case.dialog(&parent, "dialog");
    case.drag.attach(&case.tabs_role, 100, 20);
    case.pump();
    case.motion(2, 400);
    let held = (case.rect(case.tabs_id), case.rect(dialog));
    let first = case.rect(case.first_id);
    case.manager.set_client_dnd_edge(&case.comp.state, true);
    for _ in 0..30 {
        case.manager.step_strip_view(0.016);
    }
    assert!(case.rect(case.first_id).loc.x > first.loc.x, "scrolled");
    assert_eq!((case.rect(case.tabs_id), case.rect(dialog)), held);
}

#[test]
fn toplevel_drag_in_scroll_mode_passes_over_the_dialogs_of_the_lifted_window() {
    let mut case = StripDrag::start();
    let parent = case.tabs_role.clone();
    let (_surface, _role, dialog) = case.dialog(&parent, "dialog");
    let rect = case.rect(case.tabs_id);
    // Attached by its middle, where its dialog is.
    case.drag
        .attach(&case.tabs_role, rect.size.w / 2, rect.size.h / 2);
    case.pump();
    case.motion(600, 400);
    let over = case.rect(dialog);
    assert!(over.contains((600, 400)), "{over:?}");
    let target = case.manager.window_at((600.0, 400.0).into());
    assert!(
        target != Some(dialog) && target != Some(case.tabs_id),
        "{target:?}"
    );
}

#[test]
fn toplevel_drag_in_scroll_mode_leaves_a_dialog_on_its_parent() {
    // Dialogs of a column and of a floated window, shown or still to map.
    for floated in [false, true] {
        let mut case = StripDrag::start();
        if floated {
            assert!(case
                .manager
                .toggle_strip_float(&mut case.comp.state, case.tabs_id));
            case.pump();
            show(&mut case.d, &case.tabs, 400, 300);
            case.pump();
        }
        let parent = case.tabs_role.clone();
        let (_surface, role, dialog) = case.dialog(&parent, "dialog");
        let before = case.rect(dialog);
        case.drag.attach(&role, 40, 10);
        case.pump();
        case.drag_to(800, 580);
        assert_eq!(case.rect(dialog), before, "floated: {floated}");
        case.release();

        let mut case = StripDrag::start();
        if floated {
            assert!(case
                .manager
                .toggle_strip_float(&mut case.comp.state, case.tabs_id));
            case.pump();
            show(&mut case.d, &case.tabs, 400, 300);
            case.pump();
        }
        case.motion(800, 580);
        let (surface, role) = window(&mut case.d.peer, "late");
        role.set_parent(Some(&case.tabs_role));
        case.drag.attach(&role, 40, 10);
        case.pump();
        show(&mut case.d, &surface, 200, 150);
        let late = id_of(&case.manager, "late");
        case.pump();
        assert_ne!(loc_of(&case.manager, late), (760, 570), "on its parent");
        let before = case.rect(late);
        case.drag_to(300, 100);
        assert_eq!(case.rect(late), before, "floated: {floated}");
        case.release();
    }
}

#[test]
fn toplevel_drag_in_scroll_mode_keeps_hold_while_a_workspace_empties() {
    let mut case = StripDrag::start_with(&[], true);
    case.drag.attach(&case.tabs_role, 100, 20);
    case.pump();
    case.motion(600, 400);
    case.first_role.destroy();
    case.first.destroy();
    case.pump();
    let settle = |case: &mut StripDrag| {
        case.manager.reconcile_dynamic_workspaces(
            false,
            std::time::Duration::from_secs(1),
            (1280, 720),
            tuna_shell_control::motion::MotionPolicy::default(),
        );
        case.pump();
    };
    let workspace = |case: &StripDrag| case.manager.model().active_workspace();
    assert_eq!(workspace(&case), 1);
    // The workspace just left is kept for a second.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    settle(&mut case);
    case.motion(700, 420);
    assert_eq!(loc_of(&case.manager, case.tabs_id), (600, 400), "follows");
    case.release();
    settle(&mut case);
    assert_eq!(workspace(&case), 0, "compacted after the drop");
    assert_eq!(
        case.manager.window_layout(case.tabs_id),
        Some(WindowLayout::Strip)
    );
}

/// Mutter's two errors: a source takes one toplevel drag, and a toplevel
/// drag one live toplevel.
#[test]
fn toplevel_drag_protocol_errors_match_mutter() {
    let (mut comp, mut manager) = compositor();
    let mut d = dragger(&mut comp, &mut manager);
    let qh = d.peer.qh();
    let source = d.data.create_data_source(&qh, ());
    let _first = d.drags.get_xdg_toplevel_drag(&source, &qh, ());
    let _second = d.drags.get_xdg_toplevel_drag(&source, &qh, ());
    assert_eq!(
        drag_protocol_error(&mut comp, &mut manager, &mut d.peer),
        Some((
            "xdg_toplevel_drag_manager_v1".to_owned(),
            xdg_toplevel_drag_manager_v1::Error::InvalidSource as u32
        ))
    );

    for same in [false, true] {
        let (mut comp, mut manager) = compositor();
        let mut d = dragger(&mut comp, &mut manager);
        let (_, one) = window(&mut d.peer, "one");
        let (_, two) = window(&mut d.peer, "two");
        pump(&mut comp, &mut manager, &mut [&mut d.peer]);
        let qh = d.peer.qh();
        let source = d.data.create_data_source(&qh, ());
        let drag = d.drags.get_xdg_toplevel_drag(&source, &qh, ());
        drag.attach(&one, 0, 0);
        pump(&mut comp, &mut manager, &mut [&mut d.peer]);
        assert!(d.peer._conn.protocol_error().is_none());
        drag.attach(if same { &one } else { &two }, 0, 0);
        assert_eq!(
            drag_protocol_error(&mut comp, &mut manager, &mut d.peer),
            Some((
                "xdg_toplevel_drag_v1".to_owned(),
                xdg_toplevel_drag_v1::Error::ToplevelAttached as u32
            ))
        );
    }
}

/// GNOME's on-screen keyboard surrounding-text features (#1201, wire
/// 0.68): the Shift decision reaches a 0.68 shell once per field change
/// and never a 0.67 one; no decision is sent only to clear one. The
/// held-delete command is refused from a shell that cannot have sent it.
#[test]
fn osk_auto_shift_and_delete_respect_the_0_68_minor() {
    use std::io::Write;
    use tuna_shell_control::{CommandKind, CommandStatus, ErrorKind, OskInput};
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(
        dir.path(),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let path = dir.path().join("control.sock");
    let mut hub =
        ControlHub::bind(path.clone(), std::rc::Rc::new(TokenStore::new()), SEAT_NAME).unwrap();
    let mut model = StateModel::new();
    let mut shell = shell_peer(&mut hub, &mut model, &path, 68);
    let mut old_shell = shell_peer(&mut hub, &mut model, &path, 67);
    let shift = |shift| Message::OskAutoShift { shift };

    hub.set_osk_auto_shift(1, Some(true));
    hub.poll(&mut model);
    assert_eq!(shell_read(&mut shell), shift(Some(true)));
    // The same revision again: nothing; a new one, even unchanged: again.
    hub.set_osk_auto_shift(1, Some(true));
    hub.poll(&mut model);
    assert!(shell_quiet(&mut shell));
    hub.set_osk_auto_shift(2, Some(true));
    hub.poll(&mut model);
    assert_eq!(shell_read(&mut shell), shift(Some(true)));
    hub.set_osk_auto_shift(3, Some(false));
    hub.poll(&mut model);
    assert_eq!(shell_read(&mut shell), shift(Some(false)));
    // The field stops asking: cleared once, then quiet.
    hub.set_osk_auto_shift(4, None);
    hub.poll(&mut model);
    assert_eq!(shell_read(&mut shell), shift(None));
    hub.set_osk_auto_shift(5, None);
    hub.poll(&mut model);
    assert!(shell_quiet(&mut shell));
    assert!(shell_quiet(&mut old_shell), "a 0.67 shell cannot decode it");

    // A newcomer gets the current decision with its snapshot.
    hub.set_osk_auto_shift(6, Some(true));
    hub.poll(&mut model);
    assert_eq!(shell_read(&mut shell), shift(Some(true)));
    let mut late = shell_peer(&mut hub, &mut model, &path, 68);
    assert_eq!(shell_read(&mut late), shift(Some(true)));
    assert!(shell_quiet(&mut late));

    // `toggleDelete` from a 0.67 shell is an unknown command; from a
    // 0.68 shell it is applied.
    let delete = |id| Message::Command {
        id,
        kind: CommandKind::OskInput {
            input: OskInput::Delete { enabled: true },
        },
    };
    old_shell.write_all(&encode_frame(&delete(7))).unwrap();
    let outcome = hub.poll(&mut model);
    assert!(outcome.osk_inputs.is_empty());
    assert!(matches!(
        shell_read(&mut old_shell),
        Message::Error {
            kind: ErrorKind::UnknownCommand,
            ..
        }
    ));
    shell.write_all(&encode_frame(&delete(8))).unwrap();
    let outcome = hub.poll(&mut model);
    assert_eq!(outcome.osk_inputs, [OskInput::Delete { enabled: true }]);
    assert_eq!(
        shell_read(&mut shell),
        Message::CommandResult {
            id: 8,
            status: CommandStatus::Applied
        }
    );
}
