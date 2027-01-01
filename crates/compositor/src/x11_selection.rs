//! The clipboard and the primary selection between X11 and Wayland
//! clients (P-SY-04), as Mutter 51 bridges them:
//! `src/x11/meta-x11-selection.c` with `meta-selection-source-x11.c` and
//! `meta-x11-selection-output-stream.c`.
//!
//! An X11 client that takes a selection becomes its owner for Wayland
//! clients, [`CompositorSelection::X11`]; a Wayland client, a RemoteDesktop
//! session, the clipboard history or the retained copy that takes one
//! becomes its owner on the X server, through the window manager's proxy
//! window. The data is only ever moved when the other side pastes. As in
//! Mutter, an X11 client may read a selection without having the keyboard
//! focus: X11 has no such rule, and Xwayland's clients share one server.
//!
//! Smithay's window manager does the X11 side of a transfer on the event
//! loop, whose handle [`State`] does not hold. Reads from an X11 owner are
//! therefore queued and started by [`State::start_x11_transfers`] after the
//! client dispatch that asked for them.

use std::os::fd::OwnedFd;

use smithay::reexports::calloop::LoopHandle;
use smithay::wayland::selection::data_device::{
    current_data_device_selection_userdata, request_data_device_client_selection,
    set_data_device_selection,
};
use smithay::wayland::selection::primary_selection::{
    clear_primary_selection, current_primary_selection_userdata, request_primary_client_selection,
    set_primary_selection,
};
use smithay::wayland::selection::{SelectionHandler, SelectionTarget};
use smithay::xwayland::xwm::XwmHandler;

use crate::clipboard_manager::CompositorSelection;
use crate::State;

/// Both selections as the bridge last saw them.
#[derive(Default)]
pub(crate) struct X11Selections {
    clipboard: Bridged,
    primary: Bridged,
    /// Reads from an X11 owner waiting for the event loop's handle.
    reads: Vec<(SelectionTarget, String, OwnedFd)>,
}

#[derive(Default)]
struct Bridged {
    /// What the Wayland side offers; kept without a server, which starts
    /// only for the first X11 client and then needs it.
    offered: Option<Vec<String>>,
    /// What the X11 owner offers, while it is the owner.
    x11: Vec<String>,
}

impl X11Selections {
    fn of(&mut self, ty: SelectionTarget) -> &mut Bridged {
        match ty {
            SelectionTarget::Clipboard => &mut self.clipboard,
            SelectionTarget::Primary => &mut self.primary,
        }
    }
}

const BOTH: [SelectionTarget; 2] = [SelectionTarget::Clipboard, SelectionTarget::Primary];

impl State {
    fn compositor_selection(&self, ty: SelectionTarget) -> Option<CompositorSelection> {
        match ty {
            SelectionTarget::Clipboard => {
                current_data_device_selection_userdata(&self.seat).map(|data| *data)
            }
            SelectionTarget::Primary => {
                current_primary_selection_userdata(&self.seat).map(|data| *data)
            }
        }
    }

    /// Whether an X11 client owns the selection.
    pub(crate) fn x11_owns_selection(&self, ty: SelectionTarget) -> bool {
        self.compositor_selection(ty) == Some(CompositorSelection::X11)
    }

    /// The Wayland side's selection changed: own it on the X server too,
    /// or give it up there.
    pub(crate) fn offer_selection_to_x11(
        &mut self,
        ty: SelectionTarget,
        mime_types: Option<Vec<String>>,
    ) {
        self.x11_selections.of(ty).offered.clone_from(&mime_types);
        if let Some(xwm) = &mut self.xwm {
            if let Err(error) = xwm.new_selection(ty, mime_types) {
                eprintln!("tuna-compositor: xwayland: {ty:?} selection not offered: {error}");
            }
        }
    }

    /// A server just started: it learns the selections made without it.
    pub(crate) fn offer_selections_to_x11(&mut self) {
        for ty in BOTH {
            if let Some(mime_types) = self.x11_selections.of(ty).offered.clone() {
                self.offer_selection_to_x11(ty, Some(mime_types));
            }
        }
    }

    /// An X11 client took the selection. Setting it for the Wayland clients
    /// does not come back as [`SelectionHandler::new_selection`], which
    /// Smithay calls only for a client's own request, so the X11 client is
    /// not offered its own copy and stays the owner on the X server.
    pub(crate) fn x11_selection_taken(&mut self, ty: SelectionTarget, mime_types: Vec<String>) {
        let bridged = self.x11_selections.of(ty);
        bridged.offered = None;
        bridged.x11.clone_from(&mime_types);
        match ty {
            SelectionTarget::Clipboard => {
                self.clipboard_manager.x11_selection(&mime_types);
                let generation = self.clipboard_manager.generation();
                self.clipboard_history
                    .client_selection(generation, Some(&mime_types));
                self.remote_clipboard
                    .client_selection(Some(mime_types.clone()));
                set_data_device_selection(
                    &self.dh,
                    &self.seat,
                    mime_types,
                    CompositorSelection::X11,
                );
            }
            SelectionTarget::Primary => {
                set_primary_selection(&self.dh, &self.seat, mime_types, CompositorSelection::X11);
            }
        }
    }

    /// The X server has no owner any more. It says so for the
    /// compositor's own withdrawal too, which changes nothing here.
    pub(crate) fn x11_selection_cleared(&mut self, ty: SelectionTarget) {
        if !self.x11_owns_selection(ty) {
            // An X11 client took the selection from the Wayland side and
            // left without saying what it offers.
            let offered = self.x11_selections.of(ty).offered.clone();
            if offered.as_ref().is_some_and(|types| !types.is_empty()) {
                self.offer_selection_to_x11(ty, offered);
            }
            return;
        }
        match ty {
            // `retain_clipboard` takes over with the copy, or clears it.
            SelectionTarget::Clipboard => self.clipboard_manager.x11_owner_gone(),
            SelectionTarget::Primary => clear_primary_selection(&self.dh, &self.seat),
        }
    }

    /// A client or the compositor reads the X11 owner's selection into
    /// `fd`. False (and `fd` closed) when it does not offer `mime_type`.
    pub(crate) fn read_x11_selection(
        &mut self,
        ty: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
    ) -> bool {
        let offered = self.x11_selections.of(ty).x11.contains(&mime_type);
        if offered {
            self.x11_selections.reads.push((ty, mime_type, fd));
        }
        offered
    }

    /// Start the queued reads. Without a server their pipes close and the
    /// readers see end of file.
    pub(crate) fn start_x11_transfers<D: XwmHandler + 'static>(
        &mut self,
        handle: &LoopHandle<'_, D>,
    ) {
        for (ty, mime_type, fd) in std::mem::take(&mut self.x11_selections.reads) {
            let Some(xwm) = &mut self.xwm else {
                continue;
            };
            if let Err(error) = xwm.send_selection(ty, mime_type, fd, handle.clone()) {
                eprintln!("tuna-compositor: xwayland: {ty:?} selection not read: {error}");
            }
        }
    }

    /// An X11 client pastes the Wayland side's selection into `fd`.
    pub(crate) fn send_selection_to_x11(
        &mut self,
        ty: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
    ) {
        // Smithay's pipe is nonblocking at both ends; the writer is
        // another program, which expects an ordinary pipe.
        if let Err(error) = rustix::fs::fcntl_setfl(&fd, rustix::fs::OFlags::empty()) {
            eprintln!("tuna-compositor: xwayland: selection pipe left nonblocking: {error}");
        }
        match self.compositor_selection(ty) {
            Some(CompositorSelection::X11) => {}
            Some(data) => {
                let seat = self.seat.clone();
                SelectionHandler::send_selection(self, ty, mime_type, fd, seat, &data);
            }
            // A refused type closes the pipe: the X11 client pastes nothing.
            None => match ty {
                SelectionTarget::Clipboard => {
                    let _ = request_data_device_client_selection(&self.seat, mime_type, fd);
                }
                SelectionTarget::Primary => {
                    let _ = request_primary_client_selection(&self.seat, mime_type, fd);
                }
            },
        }
    }

    /// The X server is gone or going: end its transfers, whose event
    /// sources would otherwise call back into the missing window manager,
    /// and its clients' selections.
    pub(crate) fn drop_xwm<D: XwmHandler + 'static>(&mut self, handle: &LoopHandle<'_, D>) -> bool {
        let Some(mut xwm) = self.xwm.take() else {
            return false;
        };
        // Before the pipes close: a copy cut short ends like a whole one.
        self.clipboard_manager.abandon_x11_copy();
        xwm.abort_selection_transfers(handle);
        drop(xwm);
        self.x11_selections.reads.clear();
        for ty in BOTH {
            self.x11_selection_cleared(ty);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;
    use std::time::Instant;

    use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface as ServerSurface;
    use smithay::utils::SERIAL_COUNTER;
    use wayland_client::globals::{registry_queue_init, GlobalListContents};
    use wayland_client::protocol::{
        wl_compositor::WlCompositor, wl_data_device, wl_data_device::WlDataDevice,
        wl_data_device_manager::WlDataDeviceManager, wl_data_offer, wl_data_offer::WlDataOffer,
        wl_data_source, wl_data_source::WlDataSource, wl_registry::WlRegistry, wl_seat::WlSeat,
        wl_surface::WlSurface,
    };
    use wayland_client::{
        delegate_noop, event_created_child, Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    };
    use wayland_protocols::wp::primary_selection::zv1::client::{
        zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1,
        zwp_primary_selection_device_v1,
        zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1,
        zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1,
        zwp_primary_selection_source_v1,
        zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1,
    };
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{
        Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask,
        PropMode, Property, SelectionNotifyEvent, SelectionRequestEvent, WindowClass,
        SELECTION_NOTIFY_EVENT,
    };
    use x11rb::protocol::Event;
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;
    use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE};

    use super::{SelectionTarget, BOTH};
    use crate::clipboard_history::{Settings, SENSITIVE_HINT};
    use crate::xwayland_grab::xwayland_tests::{Session, LIMIT};
    use crate::ClientState;
    use tuna_shell_control::ClipKind;

    const TEXT: &str = "text/plain;charset=utf-8";
    const PNG: &[u8] = b"\x89PNG not really";

    /// An X11 client that owns and reads selections as toolkits do.
    struct XClient {
        x: RustConnection,
        window: u32,
        targets: Atom,
        utf8: Atom,
        png: Atom,
        property: Atom,
        clipboard: Atom,
        /// What it serves while it owns a selection.
        text: Vec<u8>,
        /// Also offer KDE's password manager hint.
        secret: bool,
        /// Refuse everything but `TARGETS`.
        refuse: bool,
        /// Send data in pieces of this size (ICCCM's INCR).
        incr: Option<usize>,
        /// The INCR transfers under way: requestor, property and the rest.
        sending: Vec<(u32, Atom, Vec<u8>)>,
        /// Leave `TARGETS` requests unanswered here.
        slow: bool,
        unanswered: Vec<SelectionRequestEvent>,
        /// Selections it was told it lost.
        lost: usize,
        /// Property contents read after a finished conversion; `None`
        /// when the owner refused.
        converted: Option<Option<Vec<u8>>>,
    }

    impl XClient {
        fn connect(session: &Session) -> Self {
            let (x, _) = RustConnection::connect(Some(&session.display_name)).unwrap();
            let window = x.generate_id().unwrap();
            let screen = &x.setup().roots[0];
            x.create_window(
                COPY_DEPTH_FROM_PARENT,
                window,
                screen.root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                screen.root_visual,
                &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )
            .unwrap();
            let atom = |name: &[u8]| x.intern_atom(false, name).unwrap().reply().unwrap().atom;
            let (targets, utf8, png, property, clipboard) = (
                atom(b"TARGETS"),
                atom(b"UTF8_STRING"),
                atom(b"image/png"),
                atom(b"TUNA_TEST"),
                atom(b"CLIPBOARD"),
            );
            x.flush().unwrap();
            Self {
                x,
                window,
                targets,
                utf8,
                png,
                property,
                clipboard,
                text: Vec::new(),
                secret: false,
                refuse: false,
                incr: None,
                sending: Vec::new(),
                slow: false,
                unanswered: Vec::new(),
                lost: 0,
                converted: None,
            }
        }

        fn own(&mut self, selection: Atom, text: &[u8]) {
            self.text = text.to_vec();
            self.x
                .set_selection_owner(self.window, selection, CURRENT_TIME)
                .unwrap();
            self.x.flush().unwrap();
        }

        fn request(&mut self, selection: Atom, target: Atom) {
            self.converted = None;
            self.x
                .convert_selection(self.window, selection, target, self.property, CURRENT_TIME)
                .unwrap();
            self.x.flush().unwrap();
        }

        fn answer(&mut self, request: &SelectionRequestEvent) {
            let (x, w, p) = (&self.x, request.requestor, request.property);
            let mut property = p;
            if request.target == self.targets {
                let mut targets = vec![self.targets, self.utf8, self.png];
                if self.secret {
                    let hint = SENSITIVE_HINT.0.as_bytes();
                    targets.push(x.intern_atom(false, hint).unwrap().reply().unwrap().atom);
                }
                x.change_property32(PropMode::REPLACE, w, p, AtomEnum::ATOM, &targets)
                    .unwrap();
            } else if self.refuse {
                property = NONE;
            } else if request.target == self.utf8 && self.incr.is_some() {
                let events =
                    ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
                x.change_window_attributes(w, &events).unwrap();
                let incr = x.intern_atom(false, b"INCR").unwrap().reply().unwrap();
                let size = u32::try_from(self.text.len()).unwrap();
                x.change_property32(PropMode::REPLACE, w, p, incr.atom, &[size])
                    .unwrap();
                self.sending.push((w, p, self.text.clone()));
            } else if request.target == self.utf8 {
                x.change_property8(PropMode::REPLACE, w, p, self.utf8, &self.text)
                    .unwrap();
            } else if request.target == self.png {
                x.change_property8(PropMode::REPLACE, w, p, self.png, PNG)
                    .unwrap();
            } else {
                property = NONE;
            }
            let notify = SelectionNotifyEvent {
                response_type: SELECTION_NOTIFY_EVENT,
                sequence: 0,
                time: request.time,
                requestor: w,
                selection: request.selection,
                target: request.target,
                property,
            };
            x.send_event(false, w, EventMask::NO_EVENT, notify).unwrap();
        }

        /// The reader took the last piece: write the next, an empty one at
        /// the end.
        fn send_piece(&mut self, window: u32, property: Atom) {
            let Some(at) = self
                .sending
                .iter()
                .position(|(w, p, _)| (*w, *p) == (window, property))
            else {
                return;
            };
            let rest = &mut self.sending[at].2;
            let piece = rest.split_off(self.incr.unwrap().min(rest.len()));
            let piece = std::mem::replace(rest, piece);
            self.x
                .change_property8(PropMode::REPLACE, window, property, self.utf8, &piece)
                .unwrap();
            if piece.is_empty() {
                self.sending.remove(at);
            }
        }

        /// Answer the `TARGETS` requests left waiting.
        fn answer_late(&mut self) {
            for request in std::mem::take(&mut self.unanswered) {
                self.answer(&request);
            }
            self.x.flush().unwrap();
        }

        fn serve(&mut self) {
            while let Some(event) = self.x.poll_for_event().unwrap() {
                match event {
                    Event::SelectionRequest(request) => {
                        if self.slow && request.target == self.targets {
                            self.unanswered.push(request);
                        } else {
                            self.answer(&request);
                        }
                    }
                    Event::PropertyNotify(n) if n.state == Property::DELETE => {
                        self.send_piece(n.window, n.atom);
                    }
                    Event::SelectionNotify(notify) => {
                        self.converted = Some((notify.property != NONE).then(|| {
                            self.x
                                .get_property(
                                    true,
                                    self.window,
                                    self.property,
                                    AtomEnum::ANY,
                                    0,
                                    1 << 20,
                                )
                                .unwrap()
                                .reply()
                                .unwrap()
                                .value
                        }));
                    }
                    Event::SelectionClear(_) => self.lost += 1,
                    _ => {}
                }
            }
            self.x.flush().unwrap();
        }
    }

    /// A Wayland client with both selection devices.
    #[derive(Default)]
    struct WClient {
        text: Vec<u8>,
        /// Leave a paste's pipe open instead of answering it.
        stall: bool,
        stalled: Vec<OwnedFd>,
        mimes: Vec<String>,
        clipboard: Option<WlDataOffer>,
        primary: Option<ZwpPrimarySelectionOfferV1>,
        /// Its sources that were told they lost their selection.
        cancelled: usize,
    }

    impl WClient {
        fn send(&mut self, fd: OwnedFd) {
            if self.stall {
                self.stalled.push(fd);
            } else {
                std::io::Write::write_all(&mut std::fs::File::from(fd), &self.text).unwrap();
            }
        }
    }

    impl Dispatch<WlRegistry, GlobalListContents> for WClient {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: <WlRegistry as Proxy>::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    delegate_noop!(WClient: ignore WlCompositor);
    delegate_noop!(WClient: ignore WlSurface);
    delegate_noop!(WClient: ignore WlSeat);
    delegate_noop!(WClient: ignore WlDataDeviceManager);
    delegate_noop!(WClient: ignore ZwpPrimarySelectionDeviceManagerV1);
    delegate_noop!(WClient: ignore ZwpPrimarySelectionOfferV1);

    impl Dispatch<WlDataOffer, ()> for WClient {
        fn event(
            state: &mut Self,
            _: &WlDataOffer,
            event: wl_data_offer::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_data_offer::Event::Offer { mime_type } = event {
                state.mimes.push(mime_type);
            }
        }
    }
    impl Dispatch<WlDataDevice, ()> for WClient {
        fn event(
            state: &mut Self,
            _: &WlDataDevice,
            event: wl_data_device::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                wl_data_device::Event::DataOffer { .. } => state.mimes.clear(),
                wl_data_device::Event::Selection { id } => state.clipboard = id,
                _ => {}
            }
        }
        event_created_child!(WClient, WlDataDevice, [
            wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
        ]);
    }
    impl Dispatch<WlDataSource, ()> for WClient {
        fn event(
            state: &mut Self,
            _: &WlDataSource,
            event: wl_data_source::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                wl_data_source::Event::Send { fd, .. } => state.send(fd),
                wl_data_source::Event::Cancelled => state.cancelled += 1,
                _ => {}
            }
        }
    }
    impl Dispatch<ZwpPrimarySelectionDeviceV1, ()> for WClient {
        fn event(
            state: &mut Self,
            _: &ZwpPrimarySelectionDeviceV1,
            event: zwp_primary_selection_device_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let zwp_primary_selection_device_v1::Event::Selection { id } = event {
                state.primary = id;
            }
        }
        event_created_child!(WClient, ZwpPrimarySelectionDeviceV1, [
            zwp_primary_selection_device_v1::EVT_DATA_OFFER_OPCODE => (ZwpPrimarySelectionOfferV1, ()),
        ]);
    }
    impl Dispatch<ZwpPrimarySelectionSourceV1, ()> for WClient {
        fn event(
            state: &mut Self,
            _: &ZwpPrimarySelectionSourceV1,
            event: zwp_primary_selection_source_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                zwp_primary_selection_source_v1::Event::Send { fd, .. } => state.send(fd),
                zwp_primary_selection_source_v1::Event::Cancelled => state.cancelled += 1,
                _ => {}
            }
        }
    }

    /// Everything on one thread: the compositor, Xwayland's window
    /// manager, one X11 client and one focused Wayland client.
    struct Desk {
        x: XClient,
        w: WClient,
        queue: EventQueue<WClient>,
        conn: Connection,
        manager: WlDataDeviceManager,
        device: WlDataDevice,
        primary_manager: ZwpPrimarySelectionDeviceManagerV1,
        primary_device: ZwpPrimarySelectionDeviceV1,
        session: Session,
    }

    impl Desk {
        fn start() -> Self {
            let mut session = Session::start();
            let x = XClient::connect(&session);
            let (near, far) = UnixStream::pair().unwrap();
            let server = session
                .display
                .handle()
                .insert_client(far, Arc::new(ClientState::default()))
                .unwrap();
            let conn = Connection::from_socket(near).unwrap();
            // The registry handshake blocks, so it gets a thread while the
            // compositor runs here.
            let handshake = std::thread::spawn({
                let conn = conn.clone();
                move || registry_queue_init::<WClient>(&conn).unwrap()
            });
            session.until("the registry", |_| handshake.is_finished());
            let (globals, queue) = handshake.join().unwrap();
            let qh = queue.handle();
            let compositor: WlCompositor = globals.bind(&qh, 1..=4, ()).unwrap();
            let seat: WlSeat = globals.bind(&qh, 1..=1, ()).unwrap();
            let manager: WlDataDeviceManager = globals.bind(&qh, 1..=3, ()).unwrap();
            let primary_manager: ZwpPrimarySelectionDeviceManagerV1 =
                globals.bind(&qh, 1..=1, ()).unwrap();
            let device = manager.get_data_device(&seat, &qh, ());
            let primary_device = primary_manager.get_device(&seat, &qh, ());
            let surface = compositor.create_surface(&qh, ());
            conn.flush().unwrap();
            let dh = session.display.handle();
            let mut found = None;
            session.until("the client's surface", |_| {
                found = server
                    .object_from_protocol_id::<ServerSurface>(&dh, surface.id().protocol_id())
                    .ok();
                found.is_some()
            });
            let keyboard = session.state.seat.get_keyboard().unwrap();
            keyboard.set_focus(
                &mut session.state,
                found.clone(),
                SERIAL_COUNTER.next_serial(),
            );
            session.state.sync_selection_focus(found.as_ref());
            Self {
                x,
                w: WClient::default(),
                queue,
                conn,
                manager,
                device,
                primary_manager,
                primary_device,
                session,
            }
        }

        fn step(&mut self) {
            self.conn.flush().unwrap();
            self.session.pump();
            self.x.serve();
            if let Some(guard) = self.conn.prepare_read() {
                let _ = guard.read();
            }
            self.queue.dispatch_pending(&mut self.w).unwrap();
        }

        fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
            let deadline = Instant::now() + LIMIT;
            while !done(self) {
                assert!(Instant::now() < deadline, "timed out waiting for {what}");
                self.step();
            }
        }

        /// Let everything already sent arrive and be handled.
        fn settle(&mut self) {
            for _ in 0..20 {
                self.step();
            }
        }

        fn x_owner(&self, selection: Atom) -> u32 {
            let owner = self.x.x.get_selection_owner(selection).unwrap();
            owner.reply().unwrap().owner
        }

        fn atom(&self, ty: SelectionTarget) -> Atom {
            match ty {
                SelectionTarget::Clipboard => self.x.clipboard,
                SelectionTarget::Primary => AtomEnum::PRIMARY.into(),
            }
        }

        /// The focused Wayland client takes the primary selection.
        fn select(&mut self, text: &[u8]) -> ZwpPrimarySelectionSourceV1 {
            self.w.text = text.to_vec();
            let source = self.primary_manager.create_source(&self.queue.handle(), ());
            source.offer(TEXT.to_owned());
            self.primary_device.set_selection(Some(&source), 0);
            source
        }

        /// The focused Wayland client copies `text`.
        fn copy(&mut self, text: &[u8]) -> WlDataSource {
            self.w.text = text.to_vec();
            let source = self.manager.create_data_source(&self.queue.handle(), ());
            source.offer(TEXT.to_owned());
            self.device.set_selection(Some(&source), 0);
            source
        }

        /// The focused Wayland client pastes `mime` from the clipboard.
        fn paste(&mut self, mime: &str) -> Vec<u8> {
            let (mut read, write) = UnixStream::pair().unwrap();
            self.w
                .clipboard
                .as_ref()
                .expect("no clipboard offer")
                .receive(mime.to_owned(), write.as_fd());
            self.conn.flush().unwrap();
            drop(write);
            self.collect(&mut read)
        }

        fn collect(&mut self, read: &mut UnixStream) -> Vec<u8> {
            read.set_nonblocking(true).unwrap();
            let mut data = Vec::new();
            let mut chunk = [0; 4096];
            self.until("the pasted bytes", |_| loop {
                match read.read(&mut chunk) {
                    Ok(0) => return true,
                    Ok(n) => data.extend_from_slice(&chunk[..n]),
                    Err(_) => return false,
                }
            });
            data
        }

        /// The X11 client pastes `target` of `selection`; `None` when refused.
        fn x_paste(&mut self, selection: Atom, target: Atom) -> Option<Vec<u8>> {
            self.x.request(selection, target);
            self.until("the X11 paste", |desk| desk.x.converted.is_some());
            self.x.converted.take().unwrap()
        }
    }

    #[test]
    fn the_clipboard_crosses_between_x11_and_wayland() {
        let mut desk = Desk::start();
        let clipboard = desk.x.clipboard;
        let (targets, utf8) = (desk.x.targets, desk.x.utf8);

        // X11 to Wayland: text and an image type.
        desk.x.own(clipboard, b"from x11");
        desk.until("the X11 copy's offer", |desk| {
            desk.w.clipboard.is_some() && desk.w.mimes.iter().any(|mime| mime == TEXT)
        });
        assert_eq!(desk.paste(TEXT), b"from x11");
        assert_eq!(desk.paste("image/png"), PNG);

        // Wayland to X11: the X11 owner is told it lost the clipboard.
        let _source = desk.copy(b"from wayland");
        desk.until("the X11 owner's loss", |desk| desk.x.lost == 1);
        let offered = desk.x_paste(clipboard, targets).unwrap();
        assert!(
            offered
                .as_chunks::<4>()
                .0
                .iter()
                .any(|atom| u32::from_ne_bytes(*atom) == utf8),
            "TARGETS lacks UTF8_STRING: {offered:?}"
        );
        assert_eq!(
            desk.x_paste(clipboard, utf8).as_deref(),
            Some(&b"from wayland"[..])
        );
    }

    #[test]
    fn the_primary_selection_crosses_between_x11_and_wayland() {
        let mut desk = Desk::start();
        let primary = Atom::from(AtomEnum::PRIMARY);
        desk.x.own(primary, b"x11 primary");
        desk.until("the X11 selection's offer", |desk| desk.w.primary.is_some());
        let (mut read, write) = UnixStream::pair().unwrap();
        desk.w
            .primary
            .as_ref()
            .unwrap()
            .receive(TEXT.to_owned(), write.as_fd());
        desk.conn.flush().unwrap();
        drop(write);
        assert_eq!(desk.collect(&mut read), b"x11 primary");

        let _source = desk.select(b"wayland primary");
        desk.until("the X11 owner's loss", |desk| desk.x.lost == 1);
        let utf8 = desk.x.utf8;
        assert_eq!(
            desk.x_paste(primary, utf8).as_deref(),
            Some(&b"wayland primary"[..])
        );
    }

    /// Bridging a selection must not take it from the client that made it,
    /// nor may the compositor's own copy of it.
    #[test]
    fn a_client_keeps_the_selection_it_took() {
        for ty in BOTH {
            let mut desk = Desk::start();
            let atom = desk.atom(ty);
            let copied = |desk: &mut Desk| {
                ty == SelectionTarget::Primary
                    || desk.session.state.clipboard_manager.finished().is_some()
            };
            desk.x.own(atom, b"mine");
            desk.until("the X11 client's selection", |desk| {
                desk.session.state.x11_owns_selection(ty)
            });
            desk.until("the compositor's copy", copied);
            desk.settle();
            assert_eq!(desk.x.lost, 0, "{ty:?}: the X11 client lost its own copy");
            assert_eq!(desk.x_owner(atom), desk.x.window, "{ty:?}");
            assert!(desk.session.state.x11_selections.of(ty).offered.is_none());

            let _source = match ty {
                SelectionTarget::Clipboard => desk.copy(b"theirs").id(),
                SelectionTarget::Primary => desk.select(b"theirs").id(),
            };
            desk.until("the X11 owner's loss", |desk| desk.x.lost == 1);
            desk.until("the compositor's copy", copied);
            desk.settle();
            assert_eq!(
                desk.w.cancelled, 0,
                "{ty:?}: the Wayland client lost its own"
            );
            assert!(!desk.session.state.x11_owns_selection(ty));
        }
    }

    /// Mutter's clipboard manager keeps an X11 application's copy too.
    #[test]
    fn an_x11_copy_outlives_its_application() {
        let mut desk = Desk::start();
        let clipboard = desk.x.clipboard;
        desk.x.own(clipboard, b"kept");
        desk.until("the retained copy", |desk| {
            desk.session.state.clipboard_manager.finished().is_some()
        });
        desk.x = XClient::connect(&desk.session);
        desk.until("the compositor's take-over", |desk| {
            desk.w.clipboard.is_some() && desk.w.mimes == [TEXT]
        });
        assert_eq!(desk.paste(TEXT), b"kept");
        // The retained copy pastes into X11 again.
        let utf8 = desk.x.utf8;
        assert_eq!(desk.x_paste(clipboard, utf8).as_deref(), Some(&b"kept"[..]));
    }

    /// Xwayland starts for its first client, often after the first copy.
    #[test]
    fn a_copy_made_before_the_server_started_pastes_into_x11() {
        let mut desk = Desk::start();
        // Nothing the server already sent may ask for the window manager.
        desk.settle();
        let xwm = desk.session.state.xwm.take();
        let _source = desk.copy(b"copied first");
        desk.until("the copy", |desk| {
            desk.session.state.clipboard_manager.finished().is_some()
        });
        desk.session.state.xwm = xwm;
        desk.session.state.offer_selections_to_x11();
        let (clipboard, utf8) = (desk.x.clipboard, desk.x.utf8);
        // The server takes the offer on another connection than the paste.
        desk.until("the X server's new owner", |desk| {
            desk.x_owner(clipboard) != NONE
        });
        assert_eq!(
            desk.x_paste(clipboard, utf8).as_deref(),
            Some(&b"copied first"[..])
        );
    }

    /// Xwayland dying in the middle of pastes both ways leaves the
    /// compositor and its Wayland clients running, and the X11 client's
    /// copy on the clipboard.
    #[test]
    fn a_server_lost_mid_transfer_leaves_the_session_running() {
        let mut desk = Desk::start();
        let (clipboard, utf8) = (desk.x.clipboard, desk.x.utf8);
        // An X11 client waits for a Wayland owner that has not answered.
        let _source = desk.copy(b"never sent");
        desk.until("the first copy request", |desk| {
            desk.session.state.clipboard_manager.finished().is_some()
        });
        desk.w.stall = true;
        desk.x.request(clipboard, utf8);
        desk.until("the X11 paste's request", |desk| !desk.w.stalled.is_empty());
        let handle = desk.session.event_loop.handle();
        assert!(desk.session.state.drop_xwm(&handle));
        assert!(!desk.session.state.drop_xwm(&handle));
        // Its answer now has no reader; nothing may call into the X11
        // window manager, which would panic.
        desk.w.stalled.clear();
        desk.settle();
        assert!(desk.w.clipboard.is_some(), "the Wayland copy was lost");
    }

    /// Events the lost server sent before it went are still queued.
    #[test]
    fn events_of_a_lost_server_are_ignored() {
        let mut desk = Desk::start();
        for _ in 0..20 {
            desk.x.x.map_window(desk.x.window).unwrap();
        }
        desk.x.x.get_input_focus().unwrap().reply().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let handle = desk.session.event_loop.handle();
        assert!(desk.session.state.drop_xwm(&handle));
        desk.settle();
    }

    #[test]
    fn an_x11_copy_outlives_its_server() {
        let mut desk = Desk::start();
        let clipboard = desk.x.clipboard;
        desk.x.own(clipboard, b"kept");
        desk.until("the retained copy", |desk| {
            desk.session.state.clipboard_manager.finished().is_some()
        });
        let handle = desk.session.event_loop.handle();
        desk.session.state.drop_xwm(&handle);
        desk.until("the compositor's take-over", |desk| {
            desk.w.clipboard.is_some() && desk.w.mimes == [TEXT]
        });
        assert_eq!(desk.paste(TEXT), b"kept");
    }

    /// A password manager's mark reaches the clipboard history and the
    /// Wayland clients, and stays on the copy that outlives the manager.
    #[test]
    fn a_password_copied_in_an_x11_app_stays_sensitive() {
        let mut desk = Desk::start();
        desk.session
            .state
            .clipboard_history
            .set_settings(Settings::from_wire(true, 25, 3600, 300), Instant::now());
        let clipboard = desk.x.clipboard;
        desk.x.secret = true;
        desk.x.own(clipboard, b"hunter2");
        desk.until("the X11 copy's offer", |desk| {
            desk.w.clipboard.is_some() && desk.w.mimes.iter().any(|mime| mime == TEXT)
        });
        assert!(
            desk.w.mimes.iter().any(|mime| mime == SENSITIVE_HINT.0),
            "the hint was not offered: {:?}",
            desk.w.mimes
        );
        assert!(!desk.w.mimes.iter().any(|mime| mime == "TARGETS"));
        desk.until("the retained copy", |desk| {
            desk.session.state.clipboard_manager.finished().is_some()
        });
        desk.until("the history's entry", |desk| {
            desk.session
                .state
                .clipboard_history
                .current_item()
                .is_some()
        });
        let current = desk.session.state.clipboard_history.current_item().unwrap();
        assert_eq!(current.kind, ClipKind::Sensitive);
        assert_eq!(current.preview, "");

        desk.x = XClient::connect(&desk.session);
        desk.until("the compositor's take-over", |desk| {
            desk.w.clipboard.is_some() && desk.w.mimes == [TEXT, SENSITIVE_HINT.0]
        });
        assert_eq!(desk.paste(TEXT), b"hunter2");
        assert_eq!(desk.paste(SENSITIVE_HINT.0), SENSITIVE_HINT.1);
        // An X11 clipboard manager is warned too.
        let hint = desk.x.x.intern_atom(false, SENSITIVE_HINT.0.as_bytes());
        let hint = hint.unwrap().reply().unwrap().atom;
        assert_eq!(
            desk.x_paste(clipboard, hint).as_deref(),
            Some(SENSITIVE_HINT.1)
        );
    }

    /// An X11 client that answers `TARGETS` only after a Wayland client
    /// took the selection has lost it, however far the news has got.
    #[test]
    fn a_late_x11_answer_does_not_replace_a_newer_wayland_copy() {
        for ty in BOTH {
            for settled in [true, false] {
                let mut desk = Desk::start();
                let atom = desk.atom(ty);
                desk.x.slow = true;
                desk.x.own(atom, b"older");
                desk.until("the TARGETS request", |desk| !desk.x.unanswered.is_empty());
                if settled {
                    let _source = match ty {
                        SelectionTarget::Clipboard => desk.copy(b"newer").id(),
                        SelectionTarget::Primary => desk.select(b"newer").id(),
                    };
                    desk.until("the X11 owner's loss", |desk| desk.x.lost == 1);
                    desk.settle();
                    desk.x.answer_late();
                } else {
                    // The answer is in the window manager's queue before
                    // the news of the compositor's own claim.
                    desk.x.answer_late();
                    desk.x.x.get_input_focus().unwrap().reply().unwrap();
                    let types = Some(vec![TEXT.to_owned()]);
                    desk.session.state.offer_selection_to_x11(ty, types);
                }
                desk.settle();
                assert!(
                    !desk.session.state.x11_owns_selection(ty),
                    "{ty:?}: the late answer won (settled: {settled})"
                );
                if settled {
                    let utf8 = desk.x.utf8;
                    assert_eq!(
                        desk.x_paste(atom, utf8).as_deref(),
                        Some(&b"newer"[..]),
                        "{ty:?}"
                    );
                }
                // A copy made after that is the newest again.
                desk.x.slow = false;
                desk.x.own(atom, b"newest");
                desk.until("the X11 client's next copy", |desk| {
                    desk.session.state.x11_owns_selection(ty)
                });
            }
        }
    }

    /// Nor does the late answer of an X11 client that gave the selection
    /// up, or lost it to another X11 client.
    #[test]
    fn a_late_answer_counts_only_for_the_current_x11_owner() {
        let mut desk = Desk::start();
        let clipboard = desk.x.clipboard;
        desk.x.slow = true;
        desk.x.own(clipboard, b"older");
        desk.until("the TARGETS request", |desk| !desk.x.unanswered.is_empty());
        // Both timestamps name the X server's milliseconds.
        std::thread::sleep(std::time::Duration::from_millis(5));
        let mut second = XClient::connect(&desk.session);
        second.secret = true;
        std::mem::swap(&mut desk.x, &mut second);
        desk.x.own(clipboard, b"newer");
        let hinted = |desk: &mut Desk| desk.w.mimes.iter().any(|mime| mime == SENSITIVE_HINT.0);
        desk.until("the second copy's offer", hinted);
        second.answer_late();
        desk.settle();
        assert!(hinted(&mut desk), "the first client's answer won");

        // The second one gives the clipboard up before it answers.
        desk.x.slow = true;
        desk.x.own(clipboard, b"unanswered");
        desk.until("the TARGETS request", |desk| !desk.x.unanswered.is_empty());
        desk.x
            .x
            .set_selection_owner(NONE, clipboard, CURRENT_TIME)
            .unwrap();
        desk.x.x.flush().unwrap();
        desk.settle();
        desk.x.answer_late();
        desk.settle();
        let ty = SelectionTarget::Clipboard;
        assert!(!desk.session.state.x11_owns_selection(ty));
    }

    /// An X11 client that takes the clipboard and goes before it says what
    /// it offers leaves X11 clients the Wayland copy they had.
    #[test]
    fn a_wayland_copy_survives_an_x11_owner_that_never_answered() {
        let mut desk = Desk::start();
        let (clipboard, utf8) = (desk.x.clipboard, desk.x.utf8);
        let _source = desk.copy(b"still here");
        desk.until("the X server's new owner", |desk| {
            desk.x_owner(clipboard) != NONE
        });
        desk.x.slow = true;
        desk.x.own(clipboard, b"never offered");
        desk.until("the TARGETS request", |desk| !desk.x.unanswered.is_empty());
        let gone = desk.x.window;
        desk.x = XClient::connect(&desk.session);
        desk.until("the compositor's new claim", |desk| {
            ![NONE, gone].contains(&desk.x_owner(clipboard))
        });
        assert_eq!(
            desk.x_paste(clipboard, utf8).as_deref(),
            Some(&b"still here"[..])
        );
    }

    /// Toolkits send large copies in pieces.
    #[test]
    fn a_large_x11_copy_arrives_whole() {
        let mut desk = Desk::start();
        let clipboard = desk.x.clipboard;
        let text: Vec<u8> = (0..300_000u32).map(|i| b'a' + (i % 23) as u8).collect();
        desk.x.incr = Some(50_000);
        desk.x.own(clipboard, &text);
        desk.until("the X11 copy's offer", |desk| {
            desk.w.clipboard.is_some() && desk.w.mimes.iter().any(|mime| mime == TEXT)
        });
        let pasted = desk.paste(TEXT);
        assert_eq!(pasted.len(), text.len());
        assert!(pasted == text, "the pasted bytes differ");
        desk.until("the retained copy", |desk| {
            desk.session.state.clipboard_manager.finished().is_some()
        });
        let saved = desk.session.state.clipboard_manager.finished().unwrap();
        assert!(*saved.data == *text, "the retained bytes differ");
    }

    /// Xwayland dying while its client's copy is being read must not leave
    /// the part that arrived as the clipboard.
    #[test]
    fn an_unfinished_x11_copy_is_not_retained() {
        let mut desk = Desk::start();
        let clipboard = desk.x.clipboard;
        desk.x.incr = Some(4);
        desk.x.own(clipboard, b"cut short");
        desk.until("the first piece", |desk| {
            desk.x.sending.iter().any(|(_, _, rest)| rest.len() < 9)
        });
        // Its next pieces never come.
        desk.x.sending.clear();
        desk.settle();
        let handle = desk.session.event_loop.handle();
        assert!(desk.session.state.drop_xwm(&handle));
        std::thread::sleep(std::time::Duration::from_millis(100));
        desk.settle();
        assert!(desk.session.state.clipboard_manager.finished().is_none());
        assert!(desk.w.clipboard.is_none(), "a truncated copy was offered");
    }

    /// Nor is a refused read an empty copy.
    #[test]
    fn a_refused_x11_copy_is_not_retained() {
        let mut desk = Desk::start();
        let clipboard = desk.x.clipboard;
        desk.x.refuse = true;
        desk.x.own(clipboard, b"no");
        desk.until("the X11 copy's offer", |desk| desk.w.clipboard.is_some());
        assert_eq!(desk.paste(TEXT), b"");
        desk.settle();
        desk.x = XClient::connect(&desk.session);
        desk.until("the empty clipboard", |desk| desk.w.clipboard.is_none());
    }
    /// A password an extension of the shell got for the user (the
    /// `secret_clipboard` feature) is pasted like any other copy, says it is
    /// a secret, is in no history, and goes when its time is up, when the
    /// session locks, or when something else is copied.
    #[test]
    fn a_secret_from_the_shell_is_pasted_and_goes_again() {
        let mut desk = Desk::start();
        let history = Settings::from_wire(true, 25, 3600, 300);
        let state = &mut desk.session.state;
        state
            .clipboard_history
            .set_settings(history, Instant::now());
        let clipboard = desk.x.clipboard;
        let now = Instant::now();
        let until = now + std::time::Duration::from_secs(45);
        let offered =
            |desk: &Desk| desk.w.clipboard.is_some() && desk.w.mimes == [TEXT, SENSITIVE_HINT.0];
        for (at, locked) in [(until, false), (now, true)] {
            desk.session.state.copy_secret("hunter2".into(), until);
            desk.until("the secret's offer", |desk| offered(desk));
            assert_eq!(desk.w.mimes, [TEXT, SENSITIVE_HINT.0]);
            assert_eq!(desk.paste(TEXT), b"hunter2");
            assert_eq!(desk.paste(SENSITIVE_HINT.0), SENSITIVE_HINT.1);
            // One window for each paste: Smithay fails the first again at the second.
            desk.x = XClient::connect(&desk.session);
            let utf8 = desk.x.utf8;
            assert_eq!(
                desk.x_paste(clipboard, utf8).as_deref(),
                Some(&b"hunter2"[..])
            );
            let history = &desk.session.state.clipboard_history;
            assert_eq!(history.current_item().unwrap().kind, ClipKind::Sensitive);
            assert!(history.items().is_empty());

            desk.session.state.expire_secret(now, false);
            assert!(desk
                .session
                .state
                .clipboard_manager
                .secret_deadline()
                .is_some());
            desk.session.state.expire_secret(at, locked);
            desk.until("the empty clipboard", |desk| desk.w.clipboard.is_none());
            assert!(desk
                .session
                .state
                .clipboard_manager
                .secret_deadline()
                .is_none());
        }

        desk.session.state.copy_secret("hunter2".into(), until);
        desk.until("the secret's offer", |desk| offered(desk));
        desk.x.own(clipboard, b"something else");
        desk.until("the other copy", |desk| {
            !offered(desk) && desk.w.clipboard.is_some()
        });
        desk.session.state.expire_secret(until, false);
        assert_eq!(desk.paste(TEXT), b"something else");
    }
}
