//! EIS file descriptors are delivered only to an authenticated, started remote grant.
use super::{
    remote_desktop::{self, Input, RemoteGrant},
    Keymap, Modifiers, Outputs, ToLoop,
};
use reis::{
    calloop::{EisRequestSource, EisRequestSourceEvent},
    eis,
    request::{Connection, DeviceCapability, EisRequest},
};
use smithay::input::keyboard::SerializedMods;
use std::{
    collections::{HashMap, HashSet},
    io::{self, Write},
    os::{fd::AsFd, unix::net::UnixStream},
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant},
};

/// Outputs and keymap changes closer together than this make one new
/// device.
const REFRESH_INTERVAL: Duration = Duration::from_millis(100);

/// One output as an EIS region, in logical layout coordinates.
#[derive(Debug, Clone, PartialEq)]
struct Region {
    connector: String,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    scale: f64,
}

/// The regions of a snapshot; none if it is empty or any output is invalid.
fn regions(outputs: &[super::OutputSnapshot]) -> Vec<Region> {
    let invalid = outputs.len() > 64
        || outputs.iter().any(|out| {
            out.width <= 0
                || out.height <= 0
                || out.width > 32768
                || out.height > 32768
                || !out.scale.is_finite()
                || out.scale < 0.25
                || out.scale > 8.0
                || out.x.abs_diff(0) > 1_000_000
                || out.y.abs_diff(0) > 1_000_000
        });
    if invalid {
        return Vec::new();
    }
    outputs
        .iter()
        .map(|out| {
            let (width, height) =
                crate::orientation::logical_extent(out.width, out.height, out.scale, out.transform);
            Region {
                connector: out.connector.clone(),
                x: out.x,
                y: out.y,
                width: width.max(1),
                height: height.max(1),
                scale: out.scale,
            }
        })
        .collect()
}

fn origin(regions: &[Region]) -> (i32, i32) {
    (
        regions.iter().map(|r| r.x).min().unwrap_or(0),
        regions.iter().map(|r| r.y).min().unwrap_or(0),
    )
}

struct Worker {
    grant: RemoteGrant,
    to_loop: calloop::channel::Sender<ToLoop>,
    capabilities: reis::enumflags2::BitFlags<DeviceCapability>,
    seat: Option<reis::request::Seat>,
    device: Option<reis::request::Device>,
    keymap: std::fs::File,
    keymap_len: u32,
    /// The text `keymap` holds, and where the runtime publishes the next.
    keymap_text: Arc<str>,
    seat_keymap: Keymap,
    /// Where the runtime publishes the seat's xkb state.
    modifiers: Modifiers,
    /// The xkb state the current keyboard was last told.
    sent_modifiers: SerializedMods,
    outputs: Outputs,
    regions: Vec<Region>,
    origin: (i32, i32),
    /// The capabilities the client has bound and not released.
    bound: reis::enumflags2::BitFlags<DeviceCapability>,
    refreshed: Instant,
    connection: Option<Connection>,
    disconnected: bool,
    bindings: u32,
    /// Held contacts: the client's touch id to this session's slot.
    touches: HashMap<u32, u32>,
    /// Keys and buttons this connection holds down.
    keys: HashSet<u32>,
    buttons: HashSet<u32>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.grant.stopped.store(true, Ordering::SeqCst);
        let _ = self.to_loop.send(ToLoop::RemoteStop {
            session_id: self.grant.id,
        });
    }
}
impl Worker {
    /// A device region position in layout coordinates, if it is on an
    /// output.
    fn position(&self, x: f32, y: f32) -> Option<(f64, f64)> {
        let x = f64::from(x) + f64::from(self.origin.0);
        let y = f64::from(y) + f64::from(self.origin.1);
        let on_output = self.regions.iter().any(|out| {
            x >= f64::from(out.x)
                && y >= f64::from(out.y)
                && x < f64::from(out.x) + f64::from(out.width)
                && y < f64::from(out.y) + f64::from(out.height)
        });
        (remote_desktop::finite_pair(x, y).is_ok() && on_output).then_some((x, y))
    }

    /// Queues `input`; false once the grant can take no more.
    fn queue(&self, input: Input) -> bool {
        // Mutter accepts ConnectToEIS before Start (grd connects first) and
        // input reaches nothing until the session runs.
        !self.grant.started.load(Ordering::SeqCst)
            || remote_desktop::queue_input(&self.grant, &self.to_loop, input).is_ok()
    }

    /// Lifts every held contact: its device is going away. A grant that
    /// ends instead has them lifted by the runtime.
    fn lift_touches(&mut self) -> bool {
        let slots: Vec<u32> = self.touches.drain().map(|(_, slot)| slot).collect();
        slots
            .into_iter()
            .all(|slot| self.queue(Input::TouchUp { slot }))
    }

    /// Releases everything this connection holds: its device is going
    /// away.
    fn release_held(&mut self) -> bool {
        let keys: Vec<u32> = self.keys.drain().collect();
        let buttons: Vec<u32> = self.buttons.drain().collect();
        self.lift_touches()
            && keys.into_iter().all(|evdev| {
                self.queue(Input::Key {
                    evdev,
                    pressed: false,
                })
            })
            && buttons.into_iter().all(|button| {
                self.queue(Input::Button {
                    button,
                    pressed: false,
                })
            })
    }

    /// Takes the latest outputs and keymap. Returns the capabilities whose
    /// device description they changed.
    fn sync(&mut self) -> reis::enumflags2::BitFlags<DeviceCapability> {
        let mut changed = reis::enumflags2::BitFlags::empty();
        let latest = self.outputs.lock().ok().map(|outputs| regions(&outputs));
        if let Some(latest) = latest.filter(|latest| *latest != self.regions) {
            self.origin = origin(&latest);
            self.regions = latest;
            changed |= DeviceCapability::PointerAbsolute | DeviceCapability::Touch;
        }
        let text = self.seat_keymap.lock().ok().map(|text| text.clone());
        if let Some(text) = text.filter(|text| !Arc::ptr_eq(text, &self.keymap_text)) {
            if text != self.keymap_text {
                // A keymap that cannot be sealed leaves the old one.
                if let Ok((file, len)) = sealed_keymap("tuna-remote-keymap", &text) {
                    (self.keymap, self.keymap_len) = (file, len);
                    changed |= DeviceCapability::Keyboard;
                }
            }
            self.keymap_text = text;
        }
        changed
    }

    /// Replaces the device if the outputs or keymap it describes changed,
    /// as mutter does (meta-eis-client.c `on_keymap_changed`,
    /// `update_viewports`). False ends the connection.
    fn refresh(&mut self) -> bool {
        if self.refreshed.elapsed() < REFRESH_INTERVAL {
            return true;
        }
        if !(self.sync() & self.bound).is_empty() {
            self.refreshed = Instant::now();
            if !self.replace_device() {
                return false;
            }
            return self
                .connection
                .as_ref()
                .is_none_or(|connection| connection.flush().is_ok());
        }
        true
    }

    fn seat_modifiers(&self) -> SerializedMods {
        self.modifiers
            .lock()
            .map_or(self.sent_modifiers, |mods| *mods)
    }

    /// Tells the current keyboard `mods` (mutter's
    /// `send_keyboard_modifiers`). Nothing without a keyboard, or once the
    /// grant is revoked.
    fn send_modifiers(&mut self, mods: SerializedMods) {
        if self.grant.stopped.load(Ordering::SeqCst) {
            return;
        }
        let keyboard = self
            .device
            .as_ref()
            .and_then(|device| device.interface::<eis::Keyboard>());
        let Some((keyboard, connection)) = keyboard.zip(self.connection.as_ref()) else {
            return;
        };
        // The wire order is depressed, locked, latched.
        connection.with_next_serial(|serial| {
            keyboard.modifiers(
                serial,
                mods.depressed,
                mods.locked,
                mods.latched,
                mods.layout_effective,
            );
        });
        self.sent_modifiers = mods;
    }

    /// Reports a changed xkb state on the live keyboard. It replaces no
    /// device, so neither coalescing nor the rebind limit applies. False
    /// ends the connection.
    fn report_modifiers(&mut self) -> bool {
        let latest = self.seat_modifiers();
        if latest == self.sent_modifiers {
            return true;
        }
        self.send_modifiers(latest);
        self.connection
            .as_ref()
            .is_none_or(|connection| connection.flush().is_ok())
    }

    /// Removes the device, if any, and adds one for what the client has
    /// bound. False ends the connection.
    fn replace_device(&mut self) -> bool {
        if !self.release_held() {
            return false;
        }
        if let Some(device) = self.device.take() {
            device.remove();
        }
        let mut capabilities = self.bound;
        if self.regions.is_empty() {
            capabilities.remove(DeviceCapability::PointerAbsolute | DeviceCapability::Touch);
        }
        let Some(seat) = self.seat.as_ref().filter(|_| !capabilities.is_empty()) else {
            return true;
        };
        if capabilities.contains(DeviceCapability::Touch) {
            // Before the device, so clients have bound wl_touch by its
            // first contact.
            let _ = self.to_loop.send(ToLoop::RemoteTouchscreen {
                session_id: self.grant.id,
                grant: self.grant.stopped.clone(),
            });
        }
        let device = seat.add_device(
            Some("Tuna Desktop remote input"),
            eis::device::DeviceType::Virtual,
            capabilities,
            |device| {
                if let Some(keyboard) = device.interface::<eis::Keyboard>() {
                    send_keymap(&keyboard, &self.keymap, self.keymap_len);
                }
                if device.has_capability(DeviceCapability::PointerAbsolute)
                    || device.has_capability(DeviceCapability::Touch)
                {
                    for region in &self.regions {
                        // ei_device v2: the mapping id pairing this
                        // region with the linked monitor stream.
                        if device.device().version() >= 2 {
                            device
                                .device()
                                .region_mapping_id(&super::output_mapping_id(&region.connector));
                        }
                        device.device().region(
                            (region.x - self.origin.0) as u32,
                            (region.y - self.origin.1) as u32,
                            region.width as u32,
                            region.height as u32,
                            region.scale as f32,
                        );
                    }
                }
            },
        );
        device.resumed();
        self.device = Some(device);
        // Every new keyboard is told, changed or not.
        self.send_modifiers(self.seat_modifiers());
        true
    }

    fn event(
        &mut self,
        event: EisRequestSourceEvent,
        connection: &Connection,
    ) -> calloop::PostAction {
        if self.grant.stopped.load(Ordering::SeqCst) {
            return calloop::PostAction::Remove;
        }
        self.connection = Some(connection.clone());
        match event {
            EisRequestSourceEvent::Connected => {
                if connection.context_type() != eis::handshake::ContextType::Sender {
                    self.disconnected = true;
                    return calloop::PostAction::Remove;
                }
                self.seat =
                    Some(connection.add_seat(Some("Tuna Desktop remote seat"), self.capabilities));
            }
            EisRequestSourceEvent::Request(EisRequest::Disconnect) => {
                self.disconnected = true;
                return calloop::PostAction::Remove;
            }
            EisRequestSourceEvent::Request(EisRequest::Bind(request)) => {
                // Rebinding emits device objects and keymap FDs. Bound churn
                // even if a malicious client never acknowledges old objects.
                self.bindings += 1;
                if self.bindings > 32 {
                    self.disconnected = true;
                    return calloop::PostAction::Remove;
                }
                self.sync();
                self.bound = request.capabilities & self.capabilities;
                if !self.replace_device() {
                    self.disconnected = true;
                    return calloop::PostAction::Remove;
                }
            }
            EisRequestSourceEvent::Request(EisRequest::DeviceClosed(closed)) => {
                if !self.release_held() {
                    self.disconnected = true;
                    return calloop::PostAction::Remove;
                }
                // A released device stays gone until the client rebinds.
                if self.device.as_ref() == Some(&closed.device) {
                    closed.device.remove();
                    self.device = None;
                    self.bound = reis::enumflags2::BitFlags::empty();
                }
            }
            EisRequestSourceEvent::Request(request) => {
                let input = match request {
                    EisRequest::KeyboardKey(event)
                        if remote_desktop::valid_key(event.key).is_ok() =>
                    {
                        Some(Input::Key {
                            evdev: event.key,
                            pressed: event.state == eis::keyboard::KeyState::Press,
                        })
                    }
                    EisRequest::Button(event)
                        if remote_desktop::valid_button(event.button as i32).is_ok() =>
                    {
                        Some(Input::Button {
                            button: event.button,
                            pressed: event.state == eis::button::ButtonState::Press,
                        })
                    }
                    EisRequest::PointerMotion(event)
                        if remote_desktop::finite_pair(
                            f64::from(event.dx),
                            f64::from(event.dy),
                        )
                        .is_ok() =>
                    {
                        Some(Input::Relative {
                            dx: f64::from(event.dx),
                            dy: f64::from(event.dy),
                        })
                    }
                    EisRequest::PointerMotionAbsolute(event) => self
                        .position(event.dx_absolute, event.dy_absolute)
                        .map(|(x, y)| Input::Absolute { x, y }),
                    // A contact is tracked only once its down is queued, so
                    // one begun before Start stays unknown.
                    EisRequest::TouchDown(event) if self.grant.started.load(Ordering::SeqCst) => {
                        self.position(event.x, event.y).map(|(x, y)| {
                            let mut slot = remote_desktop::EIS_TOUCH_SLOTS;
                            while self.touches.values().any(|held| *held == slot) {
                                slot += 1;
                            }
                            self.touches.insert(event.touch_id, slot);
                            Input::TouchDown { slot, x, y }
                        })
                    }
                    EisRequest::TouchMotion(event) => self
                        .touches
                        .get(&event.touch_id)
                        .copied()
                        .zip(self.position(event.x, event.y))
                        .map(|(slot, (x, y))| Input::TouchMotion { slot, x, y }),
                    EisRequest::TouchUp(event) => self
                        .touches
                        .remove(&event.touch_id)
                        .map(|slot| Input::TouchUp { slot }),
                    // mutter 51 lifts a cancelled contact like any other
                    // (libei reports it as a touch up).
                    EisRequest::TouchCancel(event) => self
                        .touches
                        .remove(&event.touch_id)
                        .map(|slot| Input::TouchUp { slot }),
                    EisRequest::ScrollDelta(event)
                        if remote_desktop::finite_pair(
                            f64::from(event.dx),
                            f64::from(event.dy),
                        )
                        .is_ok() =>
                    {
                        Some(Input::Axis {
                            dx: f64::from(event.dx),
                            dy: f64::from(event.dy),
                            wheel: false,
                        })
                    }
                    EisRequest::ScrollDiscrete(event)
                        if event.discrete_dx.unsigned_abs() <= 120_000
                            && event.discrete_dy.unsigned_abs() <= 120_000 =>
                    {
                        Some(Input::Axis {
                            dx: f64::from(event.discrete_dx),
                            dy: f64::from(event.discrete_dy),
                            wheel: true,
                        })
                    }
                    _ => None,
                };
                // Input before Start is dropped, so it holds nothing.
                if self.grant.started.load(Ordering::SeqCst) {
                    match input {
                        Some(Input::Key { evdev, pressed }) => {
                            if pressed {
                                self.keys.insert(evdev);
                            } else {
                                self.keys.remove(&evdev);
                            }
                        }
                        Some(Input::Button { button, pressed }) => {
                            if pressed {
                                self.buttons.insert(button);
                            } else {
                                self.buttons.remove(&button);
                            }
                        }
                        _ => {}
                    }
                }
                if input.is_some_and(|input| !self.queue(input)) {
                    self.disconnected = true;
                    return calloop::PostAction::Remove;
                }
            }
        }
        if connection.flush().is_err() {
            self.disconnected = true;
            return calloop::PostAction::Remove;
        }
        calloop::PostAction::Continue
    }
}

/// A sealed memfd holding `keymap` and its terminating NUL, the form
/// libei keymaps take (mutter's `mtk_anonymous_file_new`), and its size.
pub(super) fn sealed_keymap(name: &str, keymap: &str) -> io::Result<(std::fs::File, u32)> {
    if keymap.is_empty() || keymap.len() > 1_048_576 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid EIS keymap",
        ));
    }
    let fd = rustix::fs::memfd_create(
        name,
        rustix::fs::MemfdFlags::CLOEXEC | rustix::fs::MemfdFlags::ALLOW_SEALING,
    )?;
    let mut file = std::fs::File::from(fd);
    file.write_all(keymap.as_bytes())?;
    file.write_all(&[0])?;
    rustix::fs::fcntl_add_seals(
        &file,
        rustix::fs::SealFlags::GROW
            | rustix::fs::SealFlags::SHRINK
            | rustix::fs::SealFlags::WRITE
            | rustix::fs::SealFlags::SEAL,
    )?;
    Ok((file, keymap.len() as u32 + 1))
}

/// Send a sealed keymap on a fresh read-only description at offset 0
/// for every send: grd read()s the keymap (grd-session.c
/// setup_xkb_keymap) instead of mapping it, and the writer left the
/// file's offset at the end.
pub(super) fn send_keymap(keyboard: &eis::Keyboard, keymap: &std::fs::File, len: u32) {
    use std::os::fd::AsRawFd;
    if let Ok(fresh) = std::fs::File::open(format!("/proc/self/fd/{}", keymap.as_raw_fd())) {
        keyboard.keymap(eis::keyboard::KeymapType::Xkb, len, fresh.as_fd());
    }
}

pub(crate) fn start(
    socket: UnixStream,
    grant: RemoteGrant,
    types: u32,
    seat_keymap: Keymap,
    modifiers: Modifiers,
    outputs: Outputs,
    to_loop: calloop::channel::Sender<ToLoop>,
) -> io::Result<()> {
    let text = seat_keymap
        .lock()
        .map_err(|_| io::Error::other("keyboard unavailable"))?
        .clone();
    let (file, keymap_len) = sealed_keymap("tuna-remote-keymap", &text)?;
    let initial = regions(
        &outputs
            .lock()
            .map_err(|_| io::Error::other("output registry unavailable"))?,
    );
    if initial.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid EIS output regions",
        ));
    }
    let mut capabilities = reis::enumflags2::BitFlags::empty();
    if types & remote_desktop::DEVICE_KEYBOARD != 0 {
        capabilities |= DeviceCapability::Keyboard;
    }
    if types & remote_desktop::DEVICE_TOUCHSCREEN != 0 {
        capabilities |= DeviceCapability::Touch;
    }
    if types & remote_desktop::DEVICE_POINTER != 0 {
        capabilities |= DeviceCapability::Pointer
            | DeviceCapability::PointerAbsolute
            | DeviceCapability::Button
            | DeviceCapability::Scroll;
    }
    let context = eis::Context::new(socket)?;
    let thread_grant = grant.clone();
    std::thread::Builder::new()
        .name(format!("tuna-eis-{}", grant.id))
        .stack_size(256 * 1024)
        .spawn(move || {
            let mut worker = Worker {
                grant: thread_grant.clone(),
                to_loop: to_loop.clone(),
                capabilities,
                seat: None,
                device: None,
                keymap: file,
                keymap_len,
                keymap_text: text,
                seat_keymap,
                modifiers,
                sent_modifiers: SerializedMods::default(),
                outputs,
                origin: origin(&initial),
                regions: initial,
                bound: reis::enumflags2::BitFlags::empty(),
                refreshed: Instant::now(),
                connection: None,
                disconnected: false,
                bindings: 0,
                touches: HashMap::new(),
                keys: HashSet::new(),
                buttons: HashSet::new(),
            };
            let Ok(mut event_loop) = calloop::EventLoop::<Worker>::try_new() else {
                thread_grant.stopped.store(true, Ordering::SeqCst);
                return;
            };
            if event_loop
                .handle()
                .insert_source(
                    EisRequestSource::new(context, 1),
                    |event, connection, worker| {
                        Ok(match event {
                            Ok(event) => worker.event(event, connection),
                            Err(_) => {
                                worker.disconnected = true;
                                calloop::PostAction::Remove
                            }
                        })
                    },
                )
                .is_err()
            {
                thread_grant.stopped.store(true, Ordering::SeqCst);
                return;
            }
            while !thread_grant.stopped.load(Ordering::SeqCst) && !worker.disconnected {
                if event_loop
                    .dispatch(Duration::from_millis(20), &mut worker)
                    .is_err()
                {
                    break;
                }
                if !thread_grant.stopped.load(Ordering::SeqCst)
                    && !worker.disconnected
                    && !(worker.refresh() && worker.report_modifiers())
                {
                    break;
                }
            }
            thread_grant.stopped.store(true, Ordering::SeqCst);
            if let Some(connection) = worker.connection.take() {
                connection.disconnected(reis::ei::connection::DisconnectReason::Disconnected, None);
            }
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use reis::event::{DeviceCapability as Capability, EiEvent};
    use std::sync::{mpsc, Mutex};

    fn keymap(text: &str) -> Keymap {
        Arc::new(Mutex::new(text.into()))
    }

    /// A delivered EIS client hears `ei_connection.disconnected`, then end
    /// of file, once its RemoteDesktop grant is revoked: the lock and
    /// owner-loss scan, Stop and Close all revoke by setting `stopped`.
    /// The worker then asks the loop to end the session.
    #[test]
    fn a_delivered_eis_client_is_disconnected_when_its_grant_is_revoked() {
        let (server, client) = UnixStream::pair().unwrap();
        let grant = RemoteGrant::new(
            7,
            ":1.7".into(),
            crate::capture_security::CaptureCaller::RemoteDesktopDaemon,
        );
        grant.started.store(true, Ordering::SeqCst);
        let outputs: Outputs = Arc::new(Mutex::new(vec![super::super::OutputSnapshot {
            connector: "DP-1".into(),
            make: String::new(),
            model: String::new(),
            width: 1920,
            height: 1080,
            refresh_mhz: 60_000,
            x: 0,
            y: 0,
            scale: 1.0,
            primary: true,
            transform: 0,
        }]));
        let (to_loop, from_worker) = calloop::channel::channel();
        start(
            server,
            grant.clone(),
            3,
            keymap("xkb_keymap { };"),
            Default::default(),
            outputs,
            to_loop,
        )
        .unwrap();

        let (tx, events) = mpsc::channel();
        let client_thread = std::thread::spawn(move || {
            let context = reis::ei::Context::new(client).unwrap();
            let (_connection, iterator) = context
                .handshake_blocking(
                    "remote-eis-revocation-test",
                    reis::ei::handshake::ContextType::Sender,
                )
                .unwrap();
            for event in iterator {
                let line = match event {
                    Ok(EiEvent::SeatAdded(added)) => {
                        added
                            .seat
                            .bind_capabilities(Capability::Keyboard | Capability::Pointer);
                        let _ = context.flush();
                        "seat"
                    }
                    Ok(EiEvent::DeviceResumed(_)) => "resumed",
                    Ok(EiEvent::Disconnected(_)) => "disconnected",
                    Ok(_) => continue,
                    Err(_) => break,
                };
                if tx.send(line).is_err() {
                    return;
                }
            }
            let _ = tx.send("end of file");
        });
        let next = || {
            events
                .recv_timeout(Duration::from_secs(5))
                .expect("EIS client event")
        };
        assert_eq!(next(), "seat");
        assert_eq!(next(), "resumed");
        assert!(!grant.stopped.load(Ordering::SeqCst), "a live grant stays");

        grant.stopped.store(true, Ordering::SeqCst);
        assert_eq!(next(), "disconnected");
        assert_eq!(next(), "end of file");
        client_thread.join().unwrap();

        let mut event_loop = calloop::EventLoop::<Vec<u64>>::try_new().unwrap();
        event_loop
            .handle()
            .insert_source(from_worker, |event, _, stops| {
                if let calloop::channel::Event::Msg(ToLoop::RemoteStop { session_id }) = event {
                    stops.push(session_id);
                }
            })
            .unwrap();
        let mut stops = Vec::new();
        let end = Instant::now() + Duration::from_secs(5);
        while stops.is_empty() && Instant::now() < end {
            event_loop
                .dispatch(Some(Duration::from_millis(20)), &mut stops)
                .unwrap();
        }
        assert_eq!(stops, vec![7]);
    }

    /// What the scripted EIS client of [`touch_session`] does once it has
    /// its device.
    #[derive(Clone, Copy)]
    enum Script {
        Nothing,
        /// Down, motion and up, then a contact ended by cancel, then one
        /// outside every output.
        Tap,
        /// Hold one contact, then bind the seat again without touch.
        Rebind,
    }

    /// A grant of `types` on one output away from the layout origin, and
    /// a libei sender binding every capability. Returns whether its
    /// device has a touchscreen, with its regions, what the worker queued
    /// for the loop, and whether it told the seat of a touchscreen.
    fn touch_session(types: u32, script: Script) -> (bool, Vec<(u32, u32)>, Vec<Input>, bool) {
        let (server, client) = UnixStream::pair().unwrap();
        let grant = RemoteGrant::new(
            9,
            ":1.9".into(),
            crate::capture_security::CaptureCaller::Portal,
        );
        grant.started.store(true, Ordering::SeqCst);
        let output = |connector: &str, x, y| super::super::OutputSnapshot {
            connector: connector.into(),
            make: String::new(),
            model: String::new(),
            width: 800,
            height: 600,
            refresh_mhz: 60_000,
            x,
            y,
            scale: 1.0,
            primary: true,
            transform: 0,
        };
        let outputs: Outputs = Arc::new(Mutex::new(vec![output("DP-1", -800, 50)]));
        let (to_loop, from_worker) = calloop::channel::channel();
        start(
            server,
            grant.clone(),
            types,
            keymap("xkb_keymap { };"),
            Default::default(),
            outputs,
            to_loop,
        )
        .unwrap();

        let (tx, device) = mpsc::channel();
        std::thread::spawn(move || {
            let context = reis::ei::Context::new(client).unwrap();
            let (_connection, iterator) = context
                .handshake_blocking(
                    "remote-eis-touch-test",
                    reis::ei::handshake::ContextType::Sender,
                )
                .unwrap();
            let mut seat = None;
            let mut reported = false;
            for event in iterator {
                match event {
                    Ok(EiEvent::SeatAdded(added)) => {
                        added.seat.bind_capabilities(
                            Capability::Keyboard | Capability::PointerAbsolute | Capability::Touch,
                        );
                        seat = Some(added.seat);
                    }
                    Ok(EiEvent::DeviceResumed(resumed)) if !reported => {
                        reported = true;
                        let touch = resumed.device.interface::<reis::ei::Touchscreen>();
                        let regions = resumed
                            .device
                            .regions()
                            .iter()
                            .map(|region| (region.x, region.y))
                            .collect::<Vec<_>>();
                        if let Some(touch) = &touch {
                            let frame = || resumed.device.device().frame(resumed.serial, 1);
                            resumed.device.device().start_emulating(resumed.serial, 1);
                            match script {
                                Script::Nothing => {}
                                Script::Tap => {
                                    touch.down(40, 10.0, 20.0);
                                    frame();
                                    touch.motion(40, 30.0, 40.0);
                                    frame();
                                    touch.up(40);
                                    frame();
                                    touch.down(41, 5.0, 5.0);
                                    frame();
                                    touch.cancel(41);
                                    frame();
                                    touch.down(42, 5000.0, 5.0);
                                    frame();
                                    touch.up(42);
                                    frame();
                                }
                                Script::Rebind => {
                                    touch.down(7, 1.0, 2.0);
                                    frame();
                                    seat.as_ref()
                                        .unwrap()
                                        .bind_capabilities(Capability::Keyboard.into());
                                }
                            }
                        }
                        let _ = tx.send((touch.is_some(), regions));
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
                let _ = context.flush();
            }
        });
        let (touch, regions) = device
            .recv_timeout(Duration::from_secs(5))
            .expect("EIS device");

        let mut event_loop = calloop::EventLoop::<(Vec<Input>, bool)>::try_new().unwrap();
        event_loop
            .handle()
            .insert_source(from_worker, |event, _, seen| match event {
                calloop::channel::Event::Msg(ToLoop::RemoteInput { input, .. }) => {
                    seen.0.push(input);
                }
                calloop::channel::Event::Msg(ToLoop::RemoteTouchscreen { .. }) => {
                    assert!(seen.0.is_empty(), "the seat hears before any contact");
                    seen.1 = true;
                }
                _ => {}
            })
            .unwrap();
        let mut seen = (Vec::new(), false);
        let end = Instant::now() + Duration::from_millis(500);
        while Instant::now() < end {
            event_loop
                .dispatch(Some(Duration::from_millis(20)), &mut seen)
                .unwrap();
        }
        grant.stopped.store(true, Ordering::SeqCst);
        (touch, regions, seen.0, seen.1)
    }

    #[test]
    fn only_a_grant_with_touchscreen_gets_a_touch_device() {
        let (touch, _, inputs, announced) = touch_session(3, Script::Tap);
        assert!(!touch && !announced, "keyboard and pointer grant");
        assert!(inputs.is_empty(), "{inputs:?}");
        let (touch, regions, _, announced) = touch_session(4, Script::Nothing);
        assert!(touch && announced, "touchscreen grant");
        assert_eq!(regions, vec![(0, 0)], "the output's logical region");
    }

    #[test]
    fn eis_touches_are_translated_by_the_layout_origin_and_lifted() {
        let (_, _, inputs, _) = touch_session(7, Script::Tap);
        let seen: Vec<String> = inputs.iter().map(|input| format!("{input:?}")).collect();
        let slot = 0x1_0000;
        let expected = [
            Input::TouchDown {
                slot,
                x: -790.0,
                y: 70.0,
            },
            Input::TouchMotion {
                slot,
                x: -770.0,
                y: 90.0,
            },
            Input::TouchUp { slot },
            Input::TouchDown {
                slot,
                x: -795.0,
                y: 55.0,
            },
            Input::TouchUp { slot },
        ]
        .map(|input| format!("{input:?}"));
        assert_eq!(seen, expected);
    }

    #[test]
    fn rebinding_the_seat_lifts_held_eis_contacts() {
        let (_, _, inputs, _) = touch_session(4, Script::Rebind);
        let seen: Vec<String> = inputs.iter().map(|input| format!("{input:?}")).collect();
        let slot = 0x1_0000;
        let expected = [
            Input::TouchDown {
                slot,
                x: -799.0,
                y: 52.0,
            },
            Input::TouchUp { slot },
        ]
        .map(|input| format!("{input:?}"));
        assert_eq!(seen, expected);
    }

    /// One device as the refresh tests' EIS client was handed it.
    #[derive(Debug)]
    struct Seen {
        keyboard: bool,
        absolute: bool,
        touch: bool,
        keymap: Option<String>,
        /// x, y, width, height of each region.
        regions: Vec<(u32, u32, u32, u32)>,
    }

    fn output(connector: &str, x: i32, width: i32) -> super::super::OutputSnapshot {
        super::super::OutputSnapshot {
            connector: connector.into(),
            make: String::new(),
            model: String::new(),
            width,
            height: 600,
            refresh_mhz: 60_000,
            x,
            y: 0,
            scale: 1.0,
            primary: true,
            transform: 0,
        }
    }

    /// A started grant of every device type with a libei sender that holds
    /// a key, a button and a contact on its first device.
    struct Live {
        grant: RemoteGrant,
        outputs: Outputs,
        keymap: Keymap,
        modifiers: Modifiers,
        devices: mpsc::Receiver<Seen>,
        /// Every `ei_keyboard.modifiers` as (depressed, locked, latched,
        /// group).
        reported: mpsc::Receiver<(u32, u32, u32, u32)>,
        inputs: calloop::EventLoop<'static, Vec<String>>,
        queued: Vec<String>,
    }

    impl Drop for Live {
        fn drop(&mut self) {
            self.grant.stopped.store(true, Ordering::SeqCst);
        }
    }

    impl Live {
        fn new() -> Self {
            Self::with(7, SerializedMods::default())
        }

        fn with(types: u32, initial: SerializedMods) -> Self {
            let modifiers: Modifiers = Arc::new(Mutex::new(initial));
            let (server, client) = UnixStream::pair().unwrap();
            let grant = RemoteGrant::new(
                11,
                ":1.11".into(),
                crate::capture_security::CaptureCaller::Portal,
            );
            grant.started.store(true, Ordering::SeqCst);
            let outputs: Outputs = Arc::new(Mutex::new(vec![output("DP-1", 0, 800)]));
            let keymap = keymap("xkb_keymap { one };");
            let (to_loop, from_worker) = calloop::channel::channel();
            start(
                server,
                grant.clone(),
                types,
                keymap.clone(),
                modifiers.clone(),
                outputs.clone(),
                to_loop,
            )
            .unwrap();
            let (tx, devices) = mpsc::channel();
            let (state, reported) = mpsc::channel();
            std::thread::spawn(move || scripted_sender(client, &tx, &state));
            let inputs = calloop::EventLoop::<Vec<String>>::try_new().unwrap();
            inputs
                .handle()
                .insert_source(from_worker, |event, _, seen| {
                    if let calloop::channel::Event::Msg(ToLoop::RemoteInput { input, .. }) = event {
                        seen.push(format!("{input:?}"));
                    }
                })
                .unwrap();
            Self {
                grant,
                outputs,
                keymap,
                modifiers,
                devices,
                reported,
                inputs,
                queued: Vec::new(),
            }
        }

        fn device(&self) -> Seen {
            self.devices
                .recv_timeout(Duration::from_secs(5))
                .expect("a new EIS device")
        }

        /// No device arrives: several dispatch periods and coalescing
        /// intervals pass.
        fn no_new_device(&self) {
            let seen = self.devices.recv_timeout(Duration::from_millis(400));
            assert!(
                matches!(seen, Err(mpsc::RecvTimeoutError::Timeout)),
                "{seen:?}"
            );
        }

        /// The inputs queued for the runtime, once there are `count`.
        fn take_inputs(&mut self, count: usize) -> Vec<String> {
            let end = Instant::now() + Duration::from_secs(5);
            while self.queued.len() < count && Instant::now() < end {
                self.inputs
                    .dispatch(Some(Duration::from_millis(20)), &mut self.queued)
                    .unwrap();
            }
            std::mem::take(&mut self.queued)
        }

        fn set_outputs(&self, outputs: Vec<super::super::OutputSnapshot>) {
            *self.outputs.lock().unwrap() = outputs;
        }
    }

    fn scripted_sender(
        client: UnixStream,
        tx: &mpsc::Sender<Seen>,
        state: &mpsc::Sender<(u32, u32, u32, u32)>,
    ) {
        use std::io::{Read, Seek};
        let context = reis::ei::Context::new(client).unwrap();
        let (_connection, iterator) = context
            .handshake_blocking(
                "remote-eis-refresh-test",
                reis::ei::handshake::ContextType::Sender,
            )
            .unwrap();
        let mut held = false;
        for event in iterator {
            match event {
                Ok(EiEvent::SeatAdded(added)) => added.seat.bind_capabilities(
                    Capability::Keyboard
                        | Capability::PointerAbsolute
                        | Capability::Button
                        | Capability::Touch,
                ),
                Ok(EiEvent::DeviceResumed(resumed)) => {
                    let device = &resumed.device;
                    let keyboard = device.interface::<reis::ei::Keyboard>();
                    let button = device.interface::<reis::ei::Button>();
                    let touch = device.interface::<reis::ei::Touchscreen>();
                    let keymap = device.keymap().map(|keymap| {
                        let mut file = std::fs::File::from(keymap.fd.try_clone().unwrap());
                        file.rewind().unwrap();
                        let mut text = vec![0; keymap.size as usize];
                        file.read_exact(&mut text).unwrap();
                        text.pop();
                        String::from_utf8(text).unwrap()
                    });
                    let seen = Seen {
                        keyboard: keyboard.is_some(),
                        absolute: device.has_capability(Capability::PointerAbsolute),
                        touch: touch.is_some(),
                        keymap,
                        regions: device
                            .regions()
                            .iter()
                            .map(|r| (r.x, r.y, r.width, r.height))
                            .collect(),
                    };
                    if let Some(keyboard) = keyboard.filter(|_| !std::mem::replace(&mut held, true))
                    {
                        device.device().start_emulating(resumed.serial, 1);
                        keyboard.key(30, reis::ei::keyboard::KeyState::Press);
                        button
                            .expect("button")
                            .button(0x110, reis::ei::button::ButtonState::Press);
                        touch.expect("touch").down(7, 1.0, 2.0);
                        device.device().frame(resumed.serial, 1);
                    }
                    if tx.send(seen).is_err() {
                        return;
                    }
                }
                Ok(EiEvent::KeyboardModifiers(mods)) => {
                    let _ = state.send((mods.depressed, mods.locked, mods.latched, mods.group));
                }
                Ok(_) => {}
                Err(_) => break,
            }
            let _ = context.flush();
        }
    }

    /// A live connection with its first device and everything held.
    fn holding() -> (Live, Seen) {
        let mut live = Live::new();
        let first = live.device();
        assert_eq!(live.take_inputs(3).len(), 3, "key, button and contact");
        (live, first)
    }

    fn releases() -> Vec<String> {
        let mut releases = [
            Input::TouchUp {
                slot: remote_desktop::EIS_TOUCH_SLOTS,
            },
            Input::Key {
                evdev: 30,
                pressed: false,
            },
            Input::Button {
                button: 0x110,
                pressed: false,
            },
        ]
        .map(|input| format!("{input:?}"))
        .to_vec();
        releases.sort();
        releases
    }

    fn sorted(mut inputs: Vec<String>) -> Vec<String> {
        inputs.sort();
        inputs
    }

    #[test]
    fn an_output_change_replaces_the_eis_device_and_releases_what_it_held() {
        let (mut live, first) = holding();
        assert_eq!(first.regions, vec![(0, 0, 800, 600)]);
        live.set_outputs(vec![output("DP-1", -1024, 1024), output("DP-2", 0, 800)]);
        let second = live.device();
        assert_eq!(second.regions, vec![(0, 0, 1024, 600), (1024, 0, 800, 600)]);
        assert!(second.keyboard && second.absolute && second.touch);
        assert_eq!(sorted(live.take_inputs(3)), releases());
        assert!(!live.grant.stopped.load(Ordering::SeqCst));
    }

    #[test]
    fn a_rotated_output_has_a_rotated_eis_region() {
        let (live, _) = holding();
        let mut rotated = output("DP-1", 0, 800);
        rotated.transform = 1;
        live.set_outputs(vec![rotated]);
        assert_eq!(live.device().regions, vec![(0, 0, 600, 800)]);
    }

    #[test]
    fn a_keymap_change_replaces_the_eis_keyboard_with_the_new_keymap() {
        let (mut live, first) = holding();
        assert_eq!(first.keymap.as_deref(), Some("xkb_keymap { one };"));
        *live.keymap.lock().unwrap() = "xkb_keymap { two };".into();
        assert_eq!(live.device().keymap.as_deref(), Some("xkb_keymap { two };"));
        assert_eq!(sorted(live.take_inputs(3)), releases());
    }

    #[test]
    fn an_unchanged_eis_snapshot_adds_no_device() {
        let (mut live, _) = holding();
        // A refresh rate or primary switch changes neither regions nor keys.
        let mut same = output("DP-1", 0, 800);
        same.refresh_mhz = 144_000;
        same.primary = false;
        live.set_outputs(vec![same]);
        *live.keymap.lock().unwrap() = "xkb_keymap { one };".into();
        live.no_new_device();
        assert!(live.take_inputs(0).is_empty(), "nothing was released");
    }

    #[test]
    fn an_empty_or_invalid_snapshot_leaves_no_eis_regions_until_a_valid_one() {
        let (live, _) = holding();
        for outputs in [Vec::new(), vec![output("DP-1", 0, -1)]] {
            live.set_outputs(outputs);
            let bare = live.device();
            assert!(bare.keyboard && !bare.absolute && !bare.touch, "{bare:?}");
            assert!(bare.regions.is_empty(), "{bare:?}");
            assert!(!live.grant.stopped.load(Ordering::SeqCst));
            live.set_outputs(vec![output("DP-2", 0, 640)]);
            let back = live.device();
            assert!(back.absolute && back.touch, "{back:?}");
            assert_eq!(back.regions, vec![(0, 0, 640, 600)]);
        }
    }

    impl Live {
        fn reported(&self) -> (u32, u32, u32, u32) {
            self.reported
                .recv_timeout(Duration::from_secs(5))
                .expect("ei_keyboard.modifiers")
        }

        fn nothing_reported(&self) {
            let seen = self.reported.recv_timeout(Duration::from_millis(400));
            assert!(
                matches!(seen, Err(mpsc::RecvTimeoutError::Timeout)),
                "{seen:?}"
            );
        }

        fn set_modifiers(&self, mods: SerializedMods) {
            *self.modifiers.lock().unwrap() = mods;
        }
    }

    /// The core Lock and Mod2 (Num Lock) masks.
    const CAPS: u32 = 1 << 1;
    const NUM: u32 = 1 << 4;

    fn locked(locked: u32) -> SerializedMods {
        SerializedMods {
            locked,
            ..Default::default()
        }
    }

    #[test]
    fn a_new_eis_keyboard_reports_the_locks_already_on() {
        for mask in [0, CAPS, NUM, CAPS | NUM] {
            let live = Live::with(7, locked(mask));
            assert!(live.device().keyboard);
            assert_eq!(live.reported(), (0, mask, 0, 0));
        }
    }

    /// Every field has its own place on the wire.
    #[test]
    fn eis_modifiers_are_sent_in_the_wire_order() {
        let live = Live::with(
            7,
            SerializedMods {
                depressed: 1,
                latched: 4,
                locked: CAPS,
                layout_effective: 3,
            },
        );
        assert_eq!(live.reported(), (1, CAPS, 4, 3));
    }

    #[test]
    fn eis_lock_and_layout_changes_are_reported_on_the_live_keyboard() {
        let (live, _) = holding();
        assert_eq!(live.reported(), (0, 0, 0, 0));
        live.set_modifiers(locked(CAPS));
        assert_eq!(live.reported(), (0, CAPS, 0, 0));
        live.set_modifiers(locked(0));
        assert_eq!(live.reported(), (0, 0, 0, 0));
        live.set_modifiers(SerializedMods {
            layout_effective: 1,
            ..Default::default()
        });
        assert_eq!(live.reported(), (0, 0, 0, 1));
        live.no_new_device();
    }

    #[test]
    fn unchanged_eis_modifiers_send_nothing() {
        let (live, _) = holding();
        live.reported();
        live.set_modifiers(SerializedMods::default());
        live.nothing_reported();
    }

    #[test]
    fn eis_modifier_changes_do_not_use_up_the_clients_rebinds() {
        let (live, _) = holding();
        live.reported();
        for round in 0..40 {
            let mask = if round % 2 == 0 { CAPS } else { 0 };
            live.set_modifiers(locked(mask));
            assert_eq!(live.reported(), (0, mask, 0, 0));
        }
        live.no_new_device();
        assert!(!live.grant.stopped.load(Ordering::SeqCst));
    }

    #[test]
    fn a_replaced_eis_keyboard_is_told_the_modifiers_again() {
        let live = Live::with(7, locked(NUM));
        live.device();
        assert_eq!(live.reported(), (0, NUM, 0, 0));
        *live.keymap.lock().unwrap() = "xkb_keymap { two };".into();
        live.device();
        assert_eq!(live.reported(), (0, NUM, 0, 0));
    }

    #[test]
    fn an_eis_client_without_a_keyboard_is_told_no_modifiers() {
        let live = Live::with(2, locked(CAPS));
        assert!(!live.device().keyboard);
        live.set_modifiers(locked(NUM));
        live.nothing_reported();
        assert!(!live.grant.stopped.load(Ordering::SeqCst));
    }

    #[test]
    fn compositor_refreshes_do_not_use_up_the_clients_rebinds() {
        let (live, _) = holding();
        for round in 0..40 {
            live.set_outputs(vec![output("DP-1", 0, 900 + round)]);
            assert_eq!(live.device().regions[0].2, 900 + round as u32);
        }
        assert!(!live.grant.stopped.load(Ordering::SeqCst));
    }
}
