//! EIS file descriptors are delivered only to an authenticated, started remote grant.
use super::{
    remote_desktop::{self, Input, RemoteGrant},
    Outputs, ToLoop,
};
use reis::{
    calloop::{EisRequestSource, EisRequestSourceEvent},
    eis,
    request::{Connection, DeviceCapability, EisRequest},
};
use std::{
    collections::HashMap,
    io::{self, Write},
    os::{fd::AsFd, unix::net::UnixStream},
    sync::atomic::Ordering,
    time::Duration,
};

struct Worker {
    grant: RemoteGrant,
    to_loop: calloop::channel::Sender<ToLoop>,
    capabilities: reis::enumflags2::BitFlags<DeviceCapability>,
    seat: Option<reis::request::Seat>,
    device: Option<reis::request::Device>,
    keymap: std::fs::File,
    keymap_len: u32,
    outputs: Vec<super::OutputSnapshot>,
    origin: (i32, i32),
    connection: Option<Connection>,
    disconnected: bool,
    bindings: u32,
    /// Held contacts: the client's touch id to this session's slot.
    touches: HashMap<u32, u32>,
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
        let on_output = self.outputs.iter().any(|out| {
            x >= f64::from(out.x)
                && y >= f64::from(out.y)
                && x < f64::from(out.x) + f64::from(out.width) / out.scale
                && y < f64::from(out.y) + f64::from(out.height) / out.scale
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
                if !self.lift_touches() {
                    self.disconnected = true;
                    return calloop::PostAction::Remove;
                }
                if let Some(device) = self.device.take() {
                    device.remove();
                }
                let capabilities = request.capabilities & self.capabilities;
                if !capabilities.is_empty() {
                    if capabilities.contains(DeviceCapability::Touch) {
                        // Before the device, so clients have bound
                        // wl_touch by its first contact.
                        let _ = self.to_loop.send(ToLoop::RemoteTouchscreen {
                            session_id: self.grant.id,
                            grant: self.grant.stopped.clone(),
                        });
                    }
                    let device = request.seat.add_device(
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
                                for output in &self.outputs {
                                    let width =
                                        (f64::from(output.width) / output.scale).round().max(1.0)
                                            as u32;
                                    let height =
                                        (f64::from(output.height) / output.scale).round().max(1.0)
                                            as u32;
                                    // ei_device v2: the mapping id pairing this
                                    // region with the linked monitor stream.
                                    if device.device().version() >= 2 {
                                        device.device().region_mapping_id(
                                            &super::output_mapping_id(&output.connector),
                                        );
                                    }
                                    device.device().region(
                                        (output.x - self.origin.0) as u32,
                                        (output.y - self.origin.1) as u32,
                                        width,
                                        height,
                                        output.scale as f32,
                                    );
                                }
                            }
                        },
                    );
                    device.resumed();
                    self.device = Some(device);
                }
            }
            EisRequestSourceEvent::Request(EisRequest::DeviceClosed(_)) => {
                if !self.lift_touches() {
                    self.disconnected = true;
                    return calloop::PostAction::Remove;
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
    keymap: String,
    outputs: Outputs,
    to_loop: calloop::channel::Sender<ToLoop>,
) -> io::Result<()> {
    let (file, keymap_len) = sealed_keymap("tuna-remote-keymap", &keymap)?;
    let outputs = outputs
        .lock()
        .map_err(|_| io::Error::other("output registry unavailable"))?
        .clone();
    if outputs.is_empty()
        || outputs.len() > 64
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
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid EIS output regions",
        ));
    }
    let origin = (
        outputs.iter().map(|o| o.x).min().unwrap_or(0),
        outputs.iter().map(|o| o.y).min().unwrap_or(0),
    );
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
                outputs,
                origin,
                connection: None,
                disconnected: false,
                bindings: 0,
                touches: HashMap::new(),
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
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Instant;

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
            "xkb_keymap { };".into(),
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
            "xkb_keymap { };".into(),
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
}
