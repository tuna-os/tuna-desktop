//! Private-bus coverage of org.gnome.Mutter.InputCapture (#1040): who
//! may create sessions, and one session as the portal drives it: zones,
//! barriers, enable, the capture reaching an EIS receiver, release with
//! a warp, lock, and close; its clipboard, and layouts changed meanwhile.
use super::input_capture::{
    CaptureClipboard, CaptureSession, CaptureShared, InputCapture, Router, SessionSignals, Zones,
};
use super::remote_clipboard::{Effect, Registry};
use super::*;
use crate::windows::ManagerInput;
use std::io::{BufRead, BufReader, Read as _, Write as _};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use zbus::Connection;

const IC: &str = "org.gnome.Mutter.InputCapture";
const SESSION: &str = "org.gnome.Mutter.InputCapture.Session";
const CLIPBOARD: &str = "org.gnome.Mutter.Clipboard";
const PATH: &str = "/org/gnome/Mutter/InputCapture/Session/u1";

struct Bus(Child, String);
impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn bus() -> Bus {
    let mut child = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address=1"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("private test bus starts");
    let mut address = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    Bus(child, address.trim().to_owned())
}
fn connect(bus: &Bus) -> Connection {
    zbus::block_on(
        zbus::connection::Builder::address(bus.1.as_str())
            .method_timeout(Duration::from_secs(5))
            .build(),
    )
    .unwrap()
}
fn session<B>(conn: &Connection, method: &str, body: &B) -> zbus::Result<zbus::Message>
where
    B: serde::Serialize + zbus::DynamicType,
{
    zbus::block_on(conn.call_method(Some(IC), PATH, Some(SESSION), method, body))
}
fn clipboard<B>(conn: &Connection, method: &str, body: &B) -> zbus::Result<zbus::Message>
where
    B: serde::Serialize + zbus::DynamicType,
{
    zbus::block_on(conn.call_method(Some(IC), PATH, Some(CLIPBOARD), method, body))
}
/// zbus 6 reports fdo-named error replies as `Error::FDO`, any other
/// name as `Error::MethodError`.
#[track_caller]
fn assert_error(result: zbus::Result<zbus::Message>, name: &str) {
    let expected = format!("org.freedesktop.DBus.Error.{name}");
    match result {
        Err(zbus::Error::MethodError(error, _, _)) => {
            assert_eq!(error.as_str(), expected);
        }
        Err(zbus::Error::FDO(error)) => {
            assert_eq!(zbus::DBusError::name(&*error).as_str(), expected);
        }
        other => panic!("expected {name}, got {other:?}"),
    }
}
/// Every signal of `interface` `conn` receives, as (member, message).
fn signals(
    conn: &Connection,
    interface: &'static str,
) -> std::sync::mpsc::Receiver<(String, zbus::Message)> {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(interface)
        .build()
        .unwrap();
    let mut stream = zbus::block_on(zbus::MessageStream::for_match_rule(
        rule,
        conn,
        std::num::NonZeroUsize::new(64),
    ))
    .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use futures_lite::StreamExt as _;
        zbus::block_on(async {
            while let Some(message) = stream.next().await {
                let Ok(message) = message else {
                    continue;
                };
                let member = message
                    .header()
                    .member()
                    .map(|m| m.to_string())
                    .unwrap_or_default();
                if tx.send((member, message)).is_err() {
                    return;
                }
            }
        })
    });
    rx
}
fn monitor(connector: &str, x: i32) -> OutputSnapshot {
    OutputSnapshot {
        connector: connector.into(),
        make: String::new(),
        model: String::new(),
        width: 1920,
        height: 1080,
        refresh_mhz: 60_000,
        x,
        y: 0,
        scale: 1.0,
        primary: x == 0,
        transform: 0,
    }
}

#[test]
fn only_the_installed_portal_may_create_input_capture_sessions() {
    let bus = bus();
    let (to_loop, _from_dbus) = calloop::channel::channel();
    let authority = crate::capture_security::Authority::default();
    let sessions: input_capture::CaptureSessions = Default::default();
    let _server = zbus::block_on(
        zbus::connection::Builder::address(bus.1.as_str())
            .serve_at(
                "/org/gnome/Mutter/InputCapture",
                InputCapture {
                    authority: authority.clone(),
                    sessions: sessions.clone(),
                    outputs: Default::default(),
                    to_loop,
                    signals: crate::dbus_signals::SignalQueue::new("test-input-capture-signals"),
                    next_id: Arc::new(AtomicU64::new(1)),
                    scan: Default::default(),
                },
            )
            .name(IC)
            .build(),
    )
    .unwrap();
    let caller = connect(&bus);
    let create = || {
        zbus::block_on(caller.call_method(
            Some(IC),
            "/org/gnome/Mutter/InputCapture",
            Some(IC),
            "CreateSession",
            &(3u32,),
        ))
    };
    // SupportedCapabilities: keyboard and pointer, as the XML numbers them.
    let supported: OwnedVariant = zbus::block_on(caller.call_method(
        Some(IC),
        "/org/gnome/Mutter/InputCapture",
        Some("org.freedesktop.DBus.Properties"),
        "Get",
        &(IC, "SupportedCapabilities"),
    ))
    .unwrap()
    .body()
    .deserialize()
    .unwrap();
    assert_eq!(u32::try_from(supported).unwrap(), 3);
    assert_error(create(), "AccessDenied");
    // Owning the portal backend's name is not being the installed portal.
    zbus::block_on(caller.request_name("org.freedesktop.impl.portal.desktop.gnome")).unwrap();
    assert_error(create(), "AccessDenied");
    authority.publish(true, std::iter::empty());
    assert_error(create(), "AccessDenied");
    assert!(sessions.lock().unwrap().is_empty());
}

/// What the loop has and was asked for.
#[derive(Clone)]
struct Loop {
    warps: Arc<Mutex<Vec<(f64, f64)>>>,
    keymap: Keymap,
    registry: Arc<Mutex<Registry>>,
    /// The selections sessions took (or gave up).
    owned: Arc<Mutex<Vec<Option<Vec<String>>>>>,
    stop: Arc<AtomicBool>,
}
impl Drop for Loop {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// The loop's requests: warps, the keymap ConnectToEIS asks for, and the
/// clipboard, whose local owner answers reads with "local text".
fn loop_requests(from_dbus: calloop::channel::Channel<ToLoop>) -> Loop {
    let served = Loop {
        warps: Default::default(),
        keymap: Arc::new(Mutex::new("xkb_keymap { };".into())),
        registry: Default::default(),
        owned: Default::default(),
        stop: Default::default(),
    };
    std::thread::spawn({
        let (warps, keymap) = (served.warps.clone(), served.keymap.clone());
        let (registry, owned) = (served.registry.clone(), served.owned.clone());
        let stop = served.stop.clone();
        move || {
            let mut event_loop: calloop::EventLoop<()> = calloop::EventLoop::try_new().unwrap();
            event_loop
                .handle()
                .insert_source(from_dbus, move |event, _, _| match event {
                    calloop::channel::Event::Msg(ToLoop::InputCaptureWarp { x, y }) => {
                        warps.lock().unwrap().push((x, y));
                    }
                    calloop::channel::Event::Msg(ToLoop::RemoteKeymap { reply }) => {
                        let _ = reply.send((keymap.clone(), Default::default()));
                    }
                    calloop::channel::Event::Msg(ToLoop::RemoteClipboard(request)) => {
                        let effect = registry.lock().unwrap().handle(request);
                        match effect {
                            Effect::Own { mime_types, .. } => {
                                owned.lock().unwrap().push(Some(mime_types));
                            }
                            Effect::Clear => owned.lock().unwrap().push(None),
                            Effect::Read { fd, reply, .. } => {
                                std::fs::File::from(fd).write_all(b"local text").unwrap();
                                reply.send(Ok(())).unwrap();
                            }
                            Effect::None => {}
                        }
                    }
                    _ => {}
                })
                .unwrap();
            while !stop.load(Ordering::SeqCst) {
                event_loop
                    .dispatch(Some(Duration::from_millis(20)), &mut ())
                    .unwrap();
            }
        }
    });
    served
}

/// Session 1 of `owner`, served on `bus`.
fn serve(
    bus: &Bus,
    owner: &Connection,
    outputs: &Outputs,
    authority: &crate::capture_security::Authority,
    router: &Router,
    to_loop: calloop::channel::Sender<ToLoop>,
) -> Connection {
    let owner = owner.unique_name().unwrap().to_string();
    let server =
        zbus::block_on(zbus::connection::Builder::address(bus.1.as_str()).build()).unwrap();
    let emitter = SignalEmitter::new(&server, PATH)
        .unwrap()
        .to_owned()
        .set_destination(zbus::names::BusName::try_from(owner.clone()).unwrap());
    let shared = Arc::new(CaptureShared::new(
        1,
        owner,
        Zones::from_outputs(&outputs.lock().unwrap()),
        Some(SessionSignals {
            emitter,
            queue: crate::dbus_signals::SignalQueue::new("test-input-capture-signals"),
            to_loop: to_loop.clone(),
        }),
    ));
    router.sessions().lock().unwrap().insert(1, shared.clone());
    zbus::block_on(server.object_server().at(
        PATH,
        CaptureClipboard {
            shared: shared.clone(),
            authority: authority.clone(),
            to_loop: to_loop.clone(),
        },
    ))
    .unwrap();
    zbus::block_on(server.object_server().at(
        PATH,
        CaptureSession {
            shared,
            sessions: router.sessions(),
            authority: authority.clone(),
            outputs: outputs.clone(),
            to_loop,
        },
    ))
    .unwrap();
    // The name only once the session is served: an object server added to a
    // built connection (`object_server().at`) starts listening in the
    // background, and a call through a name it already owned could arrive
    // before it does and go unanswered. Taking the name afterwards is the
    // order zbus's `Connection::object_server` documents as safe.
    zbus::block_on(server.request_name(IC)).unwrap();
    server
}

#[track_caller]
fn wait_for(what: &str, done: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn keymap_text(keymap: &reis::event::Keymap) -> String {
    let mut file = std::fs::File::from(keymap.fd.try_clone().unwrap());
    let mut text = String::new();
    file.read_to_string(&mut text).unwrap();
    text.trim_end_matches('\0').to_owned()
}

/// A receiver EIS client on `fd` that binds everything and reports
/// what it receives.
fn eis_receiver(fd: zbus::OwnedFd) -> std::sync::mpsc::Receiver<String> {
    use reis::event::{DeviceCapability, EiEvent};
    let stream = std::os::unix::net::UnixStream::from(std::os::fd::OwnedFd::from(fd));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let context = reis::ei::Context::new(stream).unwrap();
        let (_connection, events) = context
            .handshake_blocking(
                "input-capture-test",
                reis::ei::handshake::ContextType::Receiver,
            )
            .unwrap();
        for event in events {
            let Ok(event) = event else {
                return;
            };
            let line = match event {
                EiEvent::SeatAdded(added) => {
                    added.seat.bind_capabilities(
                        DeviceCapability::Pointer
                            | DeviceCapability::Button
                            | DeviceCapability::Scroll
                            | DeviceCapability::Keyboard,
                    );
                    let _ = context.flush();
                    continue;
                }
                EiEvent::DeviceAdded(added) => {
                    let name = added.device.name().unwrap_or_default();
                    match added.device.keymap() {
                        Some(keymap) => format!("added {name}: {}", keymap_text(keymap)),
                        None => format!("added {name}"),
                    }
                }
                EiEvent::DeviceRemoved(removed) => {
                    format!("removed {}", removed.device.name().unwrap_or_default())
                }
                EiEvent::DeviceStartEmulating(start) => format!("start {}", start.sequence),
                EiEvent::DeviceStopEmulating(_) => "stop".to_owned(),
                EiEvent::PointerMotion(motion) => format!("motion {} {}", motion.dx, motion.dy),
                EiEvent::KeyboardKey(key) => format!("key {} {:?}", key.key, key.state),
                _ => continue,
            };
            if tx.send(line).is_err() {
                return;
            }
        }
    });
    rx
}

#[test]
fn an_input_capture_session_follows_mutter_from_barrier_to_release() {
    let bus = bus();
    let owner = connect(&bus);
    let foreign = connect(&bus);
    let authority = crate::capture_security::Authority::default();
    let outputs: Outputs = Arc::new(Mutex::new(vec![monitor("DP-1", 0), monitor("DP-2", 1920)]));
    let (to_loop, from_dbus) = calloop::channel::channel();
    let served = loop_requests(from_dbus);
    let mut router = Router::default();
    let _server = serve(&bus, &owner, &outputs, &authority, &router, to_loop);
    let mine = signals(&owner, SESSION);
    let theirs = signals(&foreign, SESSION);
    let next = |member: &str| loop {
        let (name, message) = mine.recv_timeout(Duration::from_secs(5)).unwrap();
        if name == member {
            return message;
        }
    };

    // Only the owner, and zones as mutter lists them: (width, height, x, y).
    assert_error(session(&foreign, "GetZones", &()), "AccessDenied");
    let (serial, zones): (u32, Vec<(u32, u32, i32, i32)>) = session(&owner, "GetZones", &())
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert_eq!(serial, 0);
    assert_eq!(zones, vec![(1920, 1080, 0, 0), (1920, 1080, 1920, 0)]);

    // AddBarrier: stale serial, then geometry, then a left-edge barrier.
    assert_error(
        session(&owner, "AddBarrier", &(1u32, (0i32, 0i32, 0i32, 1079i32))),
        "BadAddress",
    );
    assert_error(
        session(
            &owner,
            "AddBarrier",
            &(0u32, (1920i32, 0i32, 1920i32, 1079i32)),
        ),
        "AccessDenied",
    );
    let id: u32 = session(&owner, "AddBarrier", &(0u32, (0i32, 0i32, 0i32, 1079i32)))
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert_eq!(id, 1);
    assert_error(
        session(&owner, "Release", &(HashMap::<&str, Variant>::new(),)),
        "AccessDenied",
    );
    assert_error(session(&owner, "Disable", &()), "Failed");
    assert_error(session(&foreign, "Enable", &()), "AccessDenied");
    // Locked: nothing, not even for the owner.
    authority.publish(true, std::iter::empty());
    assert_error(session(&owner, "Enable", &()), "AccessDenied");
    authority.publish(false, std::iter::empty());
    session(&owner, "Enable", &()).unwrap();
    assert_error(session(&owner, "Enable", &()), "Failed");

    // A receiver EIS client gets a pointer and a keyboard.
    let fd: zbus::OwnedFd = session(&owner, "ConnectToEIS", &())
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    let eis = eis_receiver(fd);
    let mut added: Vec<String> = (0..2)
        .map(|_| eis.recv_timeout(Duration::from_secs(5)).unwrap())
        .collect();
    added.sort();
    assert_eq!(
        added,
        [
            "added captured keyboard: xkb_keymap { };",
            "added captured relative pointer"
        ]
    );

    // The pointer crosses the left edge: Activated to the owner alone,
    // and the devices start emulating for activation 1.
    let motion = |dx: f64| {
        vec![
            ManagerInput::Motion {
                pos: (0.0, 10.0).into(),
                time: 1,
            },
            ManagerInput::RelativeMotion {
                delta: (dx, 0.0).into(),
                delta_unaccel: (dx, 0.0).into(),
                utime: 1000,
            },
        ]
    };
    let routed = router.route(motion(-6.0), (1.0, 10.0).into(), false, true);
    assert_eq!(routed.deliver.len(), 1);
    let activated: (u32, u32, (f64, f64)) = next("Activated").body().deserialize().unwrap();
    assert_eq!(activated, (1, 1, (0.0, 10.0)));
    assert_eq!(eis.recv_timeout(Duration::from_secs(5)).unwrap(), "start 1");
    assert_eq!(eis.recv_timeout(Duration::from_secs(5)).unwrap(), "start 1");
    // Captured input reaches the receiver, not the seat.
    assert!(router
        .route(motion(4.0), (0.0, 10.0).into(), false, true)
        .deliver
        .is_empty());
    let key = vec![ManagerInput::Key {
        keycode: 30,
        pressed: true,
        time: 2,
    }];
    assert!(router
        .route(key, (0.0, 10.0).into(), false, true)
        .deliver
        .is_empty());
    assert_eq!(
        eis.recv_timeout(Duration::from_secs(5)).unwrap(),
        "motion 4 0"
    );
    assert_eq!(
        eis.recv_timeout(Duration::from_secs(5)).unwrap(),
        "key 30 Press"
    );

    // Release: a malformed position is refused; a good one deactivates,
    // stops emulating and warps the pointer.
    let position = |value: Variant<'static>| HashMap::from([("cursor_position", value)]);
    assert_error(
        session(&owner, "Release", &(position(Variant::from(7u32)),)),
        "InvalidArgs",
    );
    session(
        &owner,
        "Release",
        &(position(Variant::from((100.0, 200.0))),),
    )
    .unwrap();
    let deactivated: u32 = next("Deactivated").body().deserialize().unwrap();
    assert_eq!(deactivated, 1);
    assert_eq!(eis.recv_timeout(Duration::from_secs(5)).unwrap(), "stop");
    wait_for("the warp", || !served.warps.lock().unwrap().is_empty());
    assert_eq!(*served.warps.lock().unwrap(), vec![(100.0, 200.0)]);
    assert_error(
        session(&owner, "Release", &(HashMap::<&str, Variant>::new(),)),
        "AccessDenied",
    );
    // The foreign connection heard none of it.
    assert!(theirs.try_recv().is_err());

    // A second client is refused while the first is connected.
    assert_error(session(&owner, "ConnectToEIS", &()), "LimitsExceeded");

    // Disable, re-arm, and close: Closed goes out and the object goes.
    session(&owner, "Disable", &()).unwrap();
    session(&owner, "ClearBarriers", &()).unwrap();
    assert_error(session(&foreign, "Close", &()), "AccessDenied");
    session(&owner, "Close", &()).unwrap();
    next("Closed");
    assert!(session(&owner, "GetZones", &()).is_err());
    assert!(router.sessions().lock().unwrap().is_empty());
}

/// mutter's `on_keymap_changed`: the layouts change while the other
/// computer is being used, and the keyboard is replaced by one with the new
/// keymap that carries on in the same activation.
#[test]
fn a_captured_keyboard_follows_the_layouts() {
    let bus = bus();
    let owner = connect(&bus);
    let authority = crate::capture_security::Authority::default();
    let outputs: Outputs = Arc::new(Mutex::new(vec![monitor("DP-1", 0)]));
    let (to_loop, from_dbus) = calloop::channel::channel();
    let served = loop_requests(from_dbus);
    let mut router = Router::default();
    let _server = serve(&bus, &owner, &outputs, &authority, &router, to_loop);
    session(&owner, "AddBarrier", &(0u32, (0i32, 0i32, 0i32, 1079i32))).unwrap();
    session(&owner, "Enable", &()).unwrap();
    let fd: zbus::OwnedFd = session(&owner, "ConnectToEIS", &())
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    let eis = eis_receiver(fd);
    let next = || eis.recv_timeout(Duration::from_secs(5)).unwrap();
    let mut added = [next(), next()];
    added.sort();
    assert_eq!(added[0], "added captured keyboard: xkb_keymap { };");

    // Between captures: a new keyboard, not yet emulating.
    *served.keymap.lock().unwrap() = "xkb_keymap { second };".into();
    assert_eq!(next(), "removed captured keyboard");
    assert_eq!(next(), "added captured keyboard: xkb_keymap { second };");

    let motion = |x: f64| ManagerInput::Motion {
        pos: (x, 10.0).into(),
        time: 1,
    };
    let relative = ManagerInput::RelativeMotion {
        delta: (-6.0, 0.0).into(),
        delta_unaccel: (-6.0, 0.0).into(),
        utime: 1000,
    };
    router.route(vec![motion(0.0), relative], (1.0, 10.0).into(), false, true);
    assert_eq!([next(), next()], ["start 1", "start 1"]);

    // During one: the new keyboard emulates for the same activation, and
    // keys reach it.
    *served.keymap.lock().unwrap() = "xkb_keymap { third };".into();
    assert_eq!(next(), "removed captured keyboard");
    assert_eq!(next(), "added captured keyboard: xkb_keymap { third };");
    assert_eq!(next(), "start 1");
    let key = ManagerInput::Key {
        keycode: 30,
        pressed: true,
        time: 2,
    };
    router.route(vec![key], (0.0, 10.0).into(), false, true);
    assert_eq!(next(), "key 30 Press");

    // The same keymap again changes nothing.
    *served.keymap.lock().unwrap() = "xkb_keymap { third };".into();
    assert!(eis.recv_timeout(Duration::from_millis(400)).is_err());
}

/// org.gnome.Mutter.Clipboard on the session: for its owner alone, both
/// ways, and gone with the lock and with the session.
#[test]
fn an_input_capture_session_shares_the_clipboard_with_its_owner_only() {
    let bus = bus();
    let owner = connect(&bus);
    let foreign = connect(&bus);
    let authority = crate::capture_security::Authority::default();
    let outputs: Outputs = Arc::new(Mutex::new(vec![monitor("DP-1", 0)]));
    let (to_loop, from_dbus) = calloop::channel::channel();
    let served = loop_requests(from_dbus);
    let router = Router::default();
    let _server = serve(&bus, &owner, &outputs, &authority, &router, to_loop);
    let mine = signals(&owner, CLIPBOARD);
    let theirs = signals(&foreign, CLIPBOARD);
    let next = |member: &str| {
        let (name, message) = mine.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(name, member);
        message
    };
    let none = || (HashMap::<&str, Variant>::new(),);
    let types = |types: &[&str]| {
        let types: Vec<String> = types.iter().map(|t| t.to_string()).collect();
        (HashMap::from([("mime-types", Variant::from(types))]),)
    };
    // (mime-types, session-is-owner); `as` here, not RemoteDesktop's `(as)`.
    let changed = |message: zbus::Message| -> (Vec<String>, bool) {
        let options: HashMap<String, OwnedVariant> = message.body().deserialize().unwrap();
        (
            options["mime-types"]
                .try_clone()
                .unwrap()
                .try_into()
                .unwrap(),
            (&options["session-is-owner"]).try_into().unwrap(),
        )
    };
    let file = |reply: zbus::Result<zbus::Message>| {
        let fd: zbus::OwnedFd = reply.unwrap().body().deserialize().unwrap();
        std::fs::File::from(std::os::fd::OwnedFd::from(fd))
    };

    // Another caller, a locked session and a clipboard not enabled.
    assert_error(clipboard(&foreign, "Enable", &none()), "AccessDenied");
    authority.publish(true, std::iter::empty());
    assert_error(clipboard(&owner, "Enable", &none()), "AccessDenied");
    authority.publish(false, std::iter::empty());
    assert_error(clipboard(&owner, "SetSelection", &none()), "Failed");
    assert_error(
        clipboard(&owner, "SelectionRead", &("text/plain",)),
        "Failed",
    );
    assert_error(clipboard(&owner, "Disable", &()), "Failed");
    assert_error(clipboard(&owner, "Enable", &types(&[])), "InvalidArgs");
    clipboard(&owner, "Enable", &none()).unwrap();
    assert_error(clipboard(&owner, "Enable", &none()), "Failed");

    // Copied here, pasted there.
    served
        .registry
        .lock()
        .unwrap()
        .client_selection(Some(vec!["text/plain".into()]));
    assert_eq!(
        changed(next("SelectionOwnerChanged")),
        (vec!["text/plain".to_owned()], false)
    );
    assert_error(
        clipboard(&foreign, "SelectionRead", &("text/plain",)),
        "AccessDenied",
    );
    let mut text = String::new();
    file(clipboard(&owner, "SelectionRead", &("text/plain",)))
        .read_to_string(&mut text)
        .unwrap();
    assert_eq!(text, "local text");

    // Copied there, pasted here.
    clipboard(&owner, "SetSelection", &types(&["text/html"])).unwrap();
    assert_eq!(
        changed(next("SelectionOwnerChanged")),
        (vec!["text/html".to_owned()], true)
    );
    let (mut local, pasting) = std::io::pipe().unwrap();
    served
        .registry
        .lock()
        .unwrap()
        .transfer(1, "text/html", pasting.into());
    let (mime, serial): (String, u32) = next("SelectionTransfer").body().deserialize().unwrap();
    assert_eq!(mime, "text/html");
    assert_error(
        clipboard(&foreign, "SelectionWrite", &(serial,)),
        "AccessDenied",
    );
    let mut sink = file(clipboard(&owner, "SelectionWrite", &(serial,)));
    sink.write_all(b"remote text").unwrap();
    drop(sink);
    let mut text = String::new();
    local.read_to_string(&mut text).unwrap();
    assert_eq!(text, "remote text");
    clipboard(&owner, "SelectionWriteDone", &(serial, true)).unwrap();

    // Locked: refused, also to the owner.
    authority.publish(true, std::iter::empty());
    for result in [
        clipboard(&owner, "SetSelection", &types(&["text/plain"])),
        clipboard(&owner, "SelectionRead", &("text/plain",)),
        clipboard(&owner, "SelectionWrite", &(serial,)),
        clipboard(&owner, "Disable", &()),
    ] {
        assert_error(result, "AccessDenied");
    }
    authority.publish(false, std::iter::empty());

    // The lock closes every session (`Router::revoke_all`): a paste left
    // waiting ends, and the selection the session owned is cleared.
    let (mut waiting, pasting) = std::io::pipe().unwrap();
    served
        .registry
        .lock()
        .unwrap()
        .transfer(1, "text/html", pasting.into());
    next("SelectionTransfer");
    let mut router = router;
    router.revoke_all();
    let mut text = String::new();
    waiting.read_to_string(&mut text).unwrap();
    assert_eq!(text, "");
    wait_for("the selection is given up", || {
        served.owned.lock().unwrap().last() == Some(&None)
    });
    assert!(served.registry.lock().unwrap().sessions().is_empty());
    assert_error(clipboard(&owner, "Enable", &none()), "AccessDenied");
    // Closing takes the clipboard off the bus with the session.
    session(&owner, "Close", &()).unwrap();
    assert_error(clipboard(&owner, "Enable", &none()), "UnknownObject");
    assert!(theirs.try_recv().is_err());
}
