//! libinput on a thread of its own (#1931, ADR 0015 slice (b2)), behind
//! `TUNA_HW_CURSOR=1`, and the one interface the backend has to it and to
//! the main loop's libinput otherwise.
//!
//! The `tuna-input` thread creates and owns the libinput context, its
//! devices and the [`DeviceTable`](super::devices::DeviceTable). Only owned
//! data crosses: [`ToThread`] and [`ToMain`]. libseat's session stays on the
//! main loop, so the thread asks it by message to open and close devices.
//!
//! The thread waits for the answer to an open. The main loop never waits for
//! the thread, except in [`start`], where it answers those requests until
//! the thread has assigned the seat; so the two cannot deadlock. Nothing
//! joins the thread: it ends once the main side's channels are gone.
//!
//! Everything one libinput dispatch gave arrives in one message, and the
//! main loop hands it over in one dispatch: the runtime relies on a button's
//! release and the removal of its device arriving together.
//!
//! The thread also moves the KMS cursor plane ([`SharedPointer::follow`]):
//! after each dispatch it records the motion, moves the plane, then sends the
//! batch, so the cursor does not wait for the main loop. The pointer itself
//! still moves on the main loop.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::error::Error;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;

use calloop::channel::{channel, Channel, Event as ChannelEvent, Sender};
use calloop::ping::Ping;
use calloop::{EventLoop, EventSource, Poll, PostAction, Readiness, Token, TokenFactory};
use smithay::backend::session::{AsErrno, Session};
use smithay::reexports::input::{Device, Libinput, LibinputInterface};
use smithay::reexports::rustix::fs::OFlags;

use super::cursor_thread::SharedPointer;
use super::devices::{DeviceCommand, SharedDeviceTable};
use super::input_drain::{Drain, Draining, LibinputSource};
use super::input_event::{DeviceId, SourceEvent};
use super::libinput;

/// The thread's name, as `/proc/PID/task/*/comm` shows it.
const THREAD_NAME: &str = "tuna-input";

/// What libinput itself reports of one device, for the state file.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceReadback {
    /// [`libinput::device_state`].
    pub state: serde_json::Value,
    pub calibration: Option<[f32; 6]>,
}

impl DeviceReadback {
    fn of(device: &Device) -> Self {
        Self {
            state: libinput::device_state(device),
            calibration: device.config_calibration_matrix(),
        }
    }
}

/// Every device present.
type Readbacks = BTreeMap<DeviceId, DeviceReadback>;

/// What the thread asks of the main loop's session.
enum DeviceRequest {
    Open {
        path: PathBuf,
        flags: i32,
        /// The device or an errno.
        reply: mpsc::Sender<Result<OwnedFd, i32>>,
    },
    Close(OwnedFd),
}

/// From the input thread to the main loop.
enum ToMain {
    Device(DeviceRequest),
    /// libinput has its seat; events and readbacks follow.
    Ready,
    /// All events of a dispatch, in order.
    Events(Vec<SourceEvent>),
    /// Replaces the last one: after an arrival, a removal or commands.
    Readback(Readbacks),
    /// The thread gave up; nothing follows.
    Failed(String),
}

/// From the main loop to the input thread, which ends when the channel
/// closes.
enum ToThread {
    Execute(Vec<DeviceCommand>),
    Suspend,
    Resume,
}

/// Only owned data may cross.
const _: () = {
    const fn crosses_threads<T: Send + 'static>() {}
    crosses_threads::<ToMain>();
    crosses_threads::<ToThread>();
};

/// What commands act on: libinput, or a double in tests.
trait Seat {
    fn execute(&mut self, commands: Vec<DeviceCommand>);
    fn suspend(&mut self);
    fn resume(&mut self);
    fn readbacks(&self) -> Readbacks;
}

/// A libinput context and its devices, on the thread that owns them.
pub struct LibinputSeat {
    context: Libinput,
    devices: SharedDeviceTable,
}

impl Seat for LibinputSeat {
    fn execute(&mut self, commands: Vec<DeviceCommand>) {
        self.devices.borrow_mut().execute(commands);
    }

    fn suspend(&mut self) {
        self.context.suspend();
    }

    fn resume(&mut self) {
        if self.context.resume().is_err() {
            eprintln!("tuna-compositor: drm: libinput resume failed");
        }
    }

    fn readbacks(&self) -> Readbacks {
        self.devices
            .borrow()
            .iter()
            .map(|(id, device)| (id, DeviceReadback::of(device)))
            .collect()
    }
}

/// The backend's hold on libinput, wherever it runs.
pub enum InputControl {
    /// On the main loop.
    OnLoop {
        seat: LibinputSeat,
        /// Drains libinput's queue on the next dispatch: what a resume
        /// queued (the devices present again) does not make its fd readable.
        drain: Ping,
    },
    /// On the input thread ([`start`]).
    Thread(ThreadControl),
}

/// The main loop's end of the input thread.
pub struct ThreadControl {
    commands: Sender<ToThread>,
    /// The thread's latest, which [`ThreadSource`] replaces.
    readbacks: Rc<RefCell<Readbacks>>,
}

impl ThreadControl {
    /// A thread that is gone takes nothing; [`ThreadSource`] reports that.
    fn send(&self, message: ToThread) {
        let _ = self.commands.send(message);
    }
}

impl InputControl {
    /// Whether libinput runs on the input thread.
    pub fn on_thread(&self) -> bool {
        matches!(self, Self::Thread(_))
    }

    pub fn on_loop(context: Libinput, devices: SharedDeviceTable, drain: Ping) -> Self {
        Self::OnLoop {
            seat: LibinputSeat { context, devices },
            drain,
        }
    }

    /// Carry out `commands` in order, after those given before.
    pub fn execute(&mut self, commands: Vec<DeviceCommand>) {
        if commands.is_empty() {
            return;
        }
        match self {
            Self::OnLoop { seat, .. } => seat.execute(commands),
            Self::Thread(thread) => thread.send(ToThread::Execute(commands)),
        }
    }

    pub fn suspend(&mut self) {
        match self {
            Self::OnLoop { seat, .. } => seat.suspend(),
            Self::Thread(thread) => thread.send(ToThread::Suspend),
        }
    }

    /// Resume, and take the devices that re-adds on the next dispatch.
    pub fn resume(&mut self) {
        match self {
            Self::OnLoop { seat, drain } => {
                seat.resume();
                drain.ping();
            }
            Self::Thread(thread) => thread.send(ToThread::Resume),
        }
    }

    /// A device's live libinput state; from the input thread, the state it
    /// last sent.
    pub fn device_state(&self, id: DeviceId) -> Option<serde_json::Value> {
        match self {
            Self::OnLoop { seat, .. } => seat.devices.borrow().get(id).map(libinput::device_state),
            Self::Thread(thread) => {
                let readbacks = thread.readbacks.borrow();
                readbacks.get(&id).map(|readback| readback.state.clone())
            }
        }
    }

    /// A device's calibration matrix, read as [`Self::device_state`] is.
    pub fn calibration(&self, id: DeviceId) -> Option<[f32; 6]> {
        match self {
            Self::OnLoop { seat, .. } => seat.devices.borrow().get(id)?.config_calibration_matrix(),
            Self::Thread(thread) => thread.readbacks.borrow().get(&id)?.calibration,
        }
    }
}

/// libinput's way to the session on the main loop. Nothing here may panic:
/// libinput calls it from C.
struct RemoteSession(Sender<ToMain>);

impl LibinputInterface for RemoteSession {
    /// Waits for the main loop. It being gone is an error like any other.
    fn open_restricted(&mut self, path: &Path, flags: i32) -> Result<OwnedFd, i32> {
        let (reply, answer) = mpsc::channel();
        let request = DeviceRequest::Open {
            path: path.to_owned(),
            flags,
            reply,
        };
        self.0
            .send(ToMain::Device(request))
            .map_err(|_| libc::EIO)?;
        answer.recv().unwrap_or(Err(libc::EIO))
    }

    /// Without a main loop the fd is closed here.
    fn close_restricted(&mut self, fd: OwnedFd) {
        let _ = self.0.send(ToMain::Device(DeviceRequest::Close(fd)));
    }
}

/// Answer the thread from the main loop, as Smithay's
/// `LibinputSessionInterface` answers libinput.
fn serve_request<S: Session>(session: &mut S, request: DeviceRequest) {
    match request {
        DeviceRequest::Open { path, flags, reply } => {
            let opened = session
                .open(&path, OFlags::from_bits_truncate(flags as u32))
                .map_err(|error| error.as_errno().unwrap_or(libc::EPERM));
            if let Err(mpsc::SendError(Ok(fd))) = reply.send(opened) {
                let _ = session.close(fd);
            }
        }
        DeviceRequest::Close(fd) => {
            let _ = session.close(fd);
        }
    }
}

/// The thread's loop state.
struct Worker<S> {
    seat: S,
    pointer: SharedPointer,
    drain: Ping,
    batch: Vec<SourceEvent>,
    readback_due: bool,
    quit: bool,
}

impl<S: Seat> Worker<S> {
    fn event(&mut self, event: SourceEvent) {
        self.readback_due |= matches!(
            event,
            SourceEvent::DeviceAdded { .. } | SourceEvent::DeviceRemoved { .. }
        );
        self.batch.push(event);
    }

    fn command(&mut self, event: ChannelEvent<ToThread>) {
        match event {
            ChannelEvent::Msg(ToThread::Execute(commands)) => {
                self.seat.execute(commands);
                self.readback_due = true;
            }
            ChannelEvent::Msg(ToThread::Suspend) => self.seat.suspend(),
            ChannelEvent::Msg(ToThread::Resume) => {
                self.seat.resume();
                self.drain.ping();
            }
            ChannelEvent::Closed => self.quit = true,
        }
    }

    /// Move the cursor by what the dispatch left, then send it.
    fn flush(&mut self, main: &Sender<ToMain>) -> Result<(), mpsc::SendError<ToMain>> {
        if !self.batch.is_empty() {
            self.pointer.follow(&self.batch);
            main.send(ToMain::Events(std::mem::take(&mut self.batch)))?;
        }
        if std::mem::take(&mut self.readback_due) {
            main.send(ToMain::Readback(self.seat.readbacks()))?;
        }
        Ok(())
    }
}

/// Run `source` and `seat` on this thread until the main side is gone.
fn serve<I, S>(
    source: I,
    seat: S,
    pointer: SharedPointer,
    commands: Channel<ToThread>,
    main: &Sender<ToMain>,
) -> Result<(), String>
where
    I: Drain<Event = SourceEvent, Metadata = (), Ret = ()> + 'static,
    I::Error: Into<Box<dyn Error + Send + Sync>>,
    S: Seat + 'static,
{
    let failed =
        |what: &str, error: &dyn std::fmt::Display| format!("input thread: {what}: {error}");
    let mut event_loop: EventLoop<'_, Worker<S>> =
        EventLoop::try_new().map_err(|e| failed("event loop", &e))?;
    let (source, drain) = Draining::new(source).map_err(|e| failed("drain ping", &e))?;
    let handle = event_loop.handle();
    handle
        .insert_source(source, |event, _, worker: &mut Worker<S>| {
            worker.event(event);
        })
        .map_err(|e| failed("libinput source", &e))?;
    handle
        .insert_source(commands, |event, _, worker: &mut Worker<S>| {
            worker.command(event);
        })
        .map_err(|e| failed("command source", &e))?;
    let mut worker = Worker {
        seat,
        pointer,
        drain,
        batch: Vec::new(),
        readback_due: false,
        quit: main.send(ToMain::Ready).is_err(),
    };
    while !worker.quit {
        event_loop
            .dispatch(None, &mut worker)
            .map_err(|e| failed("dispatch", &e))?;
        if worker.flush(main).is_err() {
            break;
        }
    }
    Ok(())
}

/// The thread's work: libinput on `seat`, created here so that nothing of
/// it ever leaves.
fn run_libinput(
    seat: &str,
    pointer: SharedPointer,
    commands: Channel<ToThread>,
    main: &Sender<ToMain>,
) -> Result<(), String> {
    let mut context = Libinput::new_with_udev(RemoteSession(main.clone()));
    context
        .udev_assign_seat(seat)
        .map_err(|()| format!("libinput: cannot assign seat {seat}"))?;
    let source = LibinputSource::new(context.clone());
    let devices = source.devices();
    let seat = LibinputSeat { context, devices };
    serve(source, seat, pointer, commands, main)
}

/// The input thread's messages on the main loop, as the [`SourceEvent`]s
/// the on-loop source gives.
pub struct ThreadSource<S> {
    messages: Channel<ToMain>,
    session: S,
    readbacks: Rc<RefCell<Readbacks>>,
}

impl<S: Session> ThreadSource<S> {
    /// Answer the thread until libinput has its seat.
    fn wait_ready(&mut self) -> Result<(), String> {
        loop {
            match self.messages.recv() {
                Ok(ToMain::Device(request)) => serve_request(&mut self.session, request),
                Ok(ToMain::Ready) => return Ok(()),
                Ok(ToMain::Failed(error)) => return Err(error),
                // It sends these only once it is ready.
                Ok(ToMain::Events(_) | ToMain::Readback(_)) => {
                    return Err("input thread: events before it was ready".to_owned())
                }
                Err(mpsc::RecvError) => return Err("input thread: ended at startup".to_owned()),
            }
        }
    }
}

impl<S: Session> EventSource for ThreadSource<S> {
    type Event = SourceEvent;
    type Metadata = ();
    type Ret = ();
    type Error = Box<dyn Error + Send + Sync>;

    /// The thread ending is an error, as libinput's failure on the main
    /// loop is.
    fn process_events<F>(
        &mut self,
        readiness: Readiness,
        token: Token,
        mut callback: F,
    ) -> Result<PostAction, Self::Error>
    where
        F: FnMut(SourceEvent, &mut ()),
    {
        let Self {
            messages,
            session,
            readbacks,
        } = self;
        let mut failure = None;
        let action =
            messages.process_events(readiness, token, |message, &mut ()| match message {
                ChannelEvent::Msg(ToMain::Device(request)) => serve_request(session, request),
                ChannelEvent::Msg(ToMain::Events(batch)) => {
                    for event in batch {
                        callback(event, &mut ());
                    }
                }
                // The wake for this message also rewrites the state file.
                ChannelEvent::Msg(ToMain::Readback(latest)) => {
                    readbacks.replace(latest);
                }
                ChannelEvent::Msg(ToMain::Ready) => {}
                ChannelEvent::Msg(ToMain::Failed(error)) => failure = Some(error),
                ChannelEvent::Closed => {
                    failure.get_or_insert_with(|| "input thread: ended".to_owned());
                }
            })?;
        match failure {
            Some(error) => Err(error.into()),
            None => Ok(action),
        }
    }

    fn register(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        self.messages.register(poll, factory)
    }

    fn reregister(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        self.messages.reregister(poll, factory)
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        self.messages.unregister(poll)
    }
}

/// Start the input thread for `seat`, whose devices `session` opens and whose
/// motion moves `pointer`'s cursor planes. This is the one place that waits
/// for the thread, answering it meanwhile.
pub fn start<S: Session>(
    seat: String,
    session: S,
    pointer: SharedPointer,
) -> Result<(ThreadControl, ThreadSource<S>), String> {
    start_with(session, move |commands, main| {
        run_libinput(&seat, pointer, commands, main)
    })
}

fn start_with<S: Session>(
    session: S,
    work: impl FnOnce(Channel<ToThread>, &Sender<ToMain>) -> Result<(), String> + Send + 'static,
) -> Result<(ThreadControl, ThreadSource<S>), String> {
    let (commands, from_main) = channel();
    let (main, messages) = channel();
    std::thread::Builder::new()
        .name(THREAD_NAME.to_owned())
        .spawn(move || {
            if let Err(error) = work(from_main, &main) {
                let _ = main.send(ToMain::Failed(error));
            }
        })
        .map_err(|e| format!("input thread: {e}"))?;
    let readbacks = Rc::default();
    let mut source = ThreadSource {
        messages,
        session,
        readbacks: Rc::clone(&readbacks),
    };
    source.wait_ready()?;
    Ok((
        ThreadControl {
            commands,
            readbacks,
        },
        source,
    ))
}

/// The main loop's input source, wherever libinput runs.
pub enum InputSource<S> {
    /// Drains what libinput queued for the devices already present on the
    /// loop's first dispatch, as the input thread's own loop does.
    OnLoop(Draining<LibinputSource>),
    Thread(ThreadSource<S>),
}

impl<S: Session> EventSource for InputSource<S> {
    type Event = SourceEvent;
    type Metadata = ();
    type Ret = ();
    type Error = Box<dyn Error + Send + Sync>;

    fn process_events<F>(
        &mut self,
        readiness: Readiness,
        token: Token,
        callback: F,
    ) -> Result<PostAction, Self::Error>
    where
        F: FnMut(SourceEvent, &mut ()),
    {
        match self {
            Self::OnLoop(source) => source.process_events(readiness, token, callback),
            Self::Thread(source) => source.process_events(readiness, token, callback),
        }
    }

    fn register(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        match self {
            Self::OnLoop(source) => source.register(poll, factory),
            Self::Thread(source) => source.register(poll, factory),
        }
    }

    fn reregister(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        match self {
            Self::OnLoop(source) => source.reregister(poll, factory),
            Self::Thread(source) => source.reregister(poll, factory),
        }
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        match self {
            Self::OnLoop(source) => source.unregister(poll),
            Self::Thread(source) => source.unregister(poll),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drm::cursor_thread::{MovePlane, Show};
    use crate::drm::devices::DeviceInfo;
    use crate::drm::input_event::{InputRecord, RecordDevice};
    use crate::keyboard_leds::LedMask;
    use calloop::ping::{make_ping, PingSource};
    use std::os::fd::AsRawFd;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    const PATIENCE: Duration = Duration::from_secs(10);

    fn key(keycode: u32) -> SourceEvent {
        SourceEvent::Input(InputRecord::Key {
            keycode,
            pressed: true,
            time: 0,
        })
    }

    fn added(id: u64) -> SourceEvent {
        SourceEvent::DeviceAdded {
            id: DeviceId(id),
            info: DeviceInfo::default(),
            tablet: None,
        }
    }

    fn removed(id: u64) -> SourceEvent {
        SourceEvent::DeviceRemoved { id: DeviceId(id) }
    }

    /// One word per event, in order.
    fn words(events: &[SourceEvent]) -> Vec<String> {
        events
            .iter()
            .map(|event| match event {
                SourceEvent::Input(InputRecord::Key { keycode, .. }) => format!("key {keycode}"),
                SourceEvent::DeviceAdded { id, .. } => format!("added {}", id.0),
                SourceEvent::DeviceRemoved { id } => format!("removed {}", id.0),
                other => format!("{other:?}"),
            })
            .collect()
    }

    fn leds(id: u64) -> Vec<DeviceCommand> {
        vec![DeviceCommand::SetLeds {
            id: DeviceId(id),
            leds: LedMask::default(),
        }]
    }

    fn readback(name: &str) -> DeviceReadback {
        DeviceReadback {
            state: serde_json::json!({ "name": name }),
            calibration: Some([1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
        }
    }

    /// The device side as the test holds it, from its own thread.
    #[derive(Clone)]
    struct Hardware {
        queue: Arc<Mutex<Vec<SourceEvent>>>,
        ping: Ping,
        log: Arc<Mutex<Vec<String>>>,
        readbacks: Arc<Mutex<Readbacks>>,
    }

    impl Hardware {
        fn new() -> (Self, FakeSource) {
            let (ping, ready) = make_ping().unwrap();
            let queue = Arc::<Mutex<Vec<SourceEvent>>>::default();
            let hardware = Self {
                queue: Arc::clone(&queue),
                ping,
                log: Arc::default(),
                readbacks: Arc::default(),
            };
            (hardware, FakeSource { queue, ready })
        }

        /// Queue `events`, then make the device side readable once.
        fn emit(&self, events: impl IntoIterator<Item = SourceEvent>) {
            self.queue.lock().unwrap().extend(events);
            self.ping.ping();
        }

        fn log(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }
    }

    struct FakeSource {
        queue: Arc<Mutex<Vec<SourceEvent>>>,
        ready: PingSource,
    }

    impl EventSource for FakeSource {
        type Event = SourceEvent;
        type Metadata = ();
        type Ret = ();
        type Error = std::io::Error;

        fn process_events<F>(
            &mut self,
            readiness: Readiness,
            token: Token,
            mut callback: F,
        ) -> std::io::Result<PostAction>
        where
            F: FnMut(SourceEvent, &mut ()),
        {
            let mut ready = false;
            let action = self
                .ready
                .process_events(readiness, token, |(), &mut ()| ready = true)
                .map_err(std::io::Error::other)?;
            if ready {
                self.drain(&mut callback)?;
            }
            Ok(action)
        }

        fn register(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
            self.ready.register(poll, factory)
        }

        fn reregister(
            &mut self,
            poll: &mut Poll,
            factory: &mut TokenFactory,
        ) -> calloop::Result<()> {
            self.ready.reregister(poll, factory)
        }

        fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
            self.ready.unregister(poll)
        }
    }

    impl Drain for FakeSource {
        fn drain<F>(&mut self, mut callback: F) -> std::io::Result<()>
        where
            F: FnMut(SourceEvent, &mut ()),
        {
            let queued = std::mem::take(&mut *self.queue.lock().unwrap());
            for event in queued {
                callback(event, &mut ());
            }
            Ok(())
        }
    }

    /// Resuming queues device 7 again without making the source readable,
    /// as libinput does.
    struct FakeSeat(Hardware);

    impl Seat for FakeSeat {
        fn execute(&mut self, commands: Vec<DeviceCommand>) {
            let mut log = self.0.log.lock().unwrap();
            for command in commands {
                match command {
                    DeviceCommand::SetLeds { id, .. } => log.push(format!("leds {}", id.0)),
                    other => log.push(format!("{other:?}")),
                }
            }
        }

        fn suspend(&mut self) {
            self.0.log.lock().unwrap().push("suspend".to_owned());
        }

        fn resume(&mut self) {
            self.0.log.lock().unwrap().push("resume".to_owned());
            self.0.queue.lock().unwrap().push(added(7));
        }

        fn readbacks(&self) -> Readbacks {
            self.0.readbacks.lock().unwrap().clone()
        }
    }

    #[derive(Debug)]
    struct Refused(Option<i32>);

    impl AsErrno for Refused {
        fn as_errno(&self) -> Option<i32> {
            self.0
        }
    }

    /// Opens `/dev/null` for any path but `/refused` and `/lost`.
    #[derive(Clone, Default)]
    struct FakeSession(Rc<RefCell<Vec<String>>>);

    impl Session for FakeSession {
        type Error = Refused;

        fn open(&mut self, path: &Path, flags: OFlags) -> Result<OwnedFd, Refused> {
            match path.to_str() {
                Some("/refused") => Err(Refused(Some(libc::ENODEV))),
                Some("/lost") => Err(Refused(None)),
                _ => {
                    let fd = OwnedFd::from(std::fs::File::open("/dev/null").unwrap());
                    self.0.borrow_mut().push(format!(
                        "open {} {:#x} as {}",
                        path.display(),
                        flags.bits(),
                        fd.as_raw_fd()
                    ));
                    Ok(fd)
                }
            }
        }

        fn close(&mut self, fd: OwnedFd) -> Result<(), Refused> {
            self.0
                .borrow_mut()
                .push(format!("close {}", fd.as_raw_fd()));
            Ok(())
        }

        fn change_vt(&mut self, _: i32) -> Result<(), Refused> {
            Ok(())
        }

        fn is_active(&self) -> bool {
            true
        }

        fn seat(&self) -> String {
            "seat0".to_owned()
        }
    }

    /// The thread's next message, never waiting forever.
    fn next(messages: &Channel<ToMain>) -> ToMain {
        let deadline = Instant::now() + PATIENCE;
        loop {
            match messages.try_recv() {
                Ok(message) => return message,
                Err(mpsc::TryRecvError::Disconnected) => panic!("the thread ended"),
                Err(mpsc::TryRecvError::Empty) => {
                    assert!(Instant::now() < deadline, "no message from the thread");
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }

    fn next_events(messages: &Channel<ToMain>) -> Vec<String> {
        loop {
            match next(messages) {
                ToMain::Events(batch) => return words(&batch),
                ToMain::Readback(_) | ToMain::Ready => {}
                _ => panic!("not events"),
            }
        }
    }

    /// A served double: its hardware, both channels and the thread.
    type Served = (
        Hardware,
        Sender<ToThread>,
        Channel<ToMain>,
        std::thread::JoinHandle<Result<(), String>>,
    );

    fn no_outputs() -> SharedPointer {
        SharedPointer::new((0.0, 0.0).into(), Vec::new())
    }

    /// `serve` on a thread, with `present` queued before its loop starts.
    fn served(present: Vec<SourceEvent>) -> Served {
        served_with(present, no_outputs())
    }

    fn served_with(present: Vec<SourceEvent>, pointer: SharedPointer) -> Served {
        let (hardware, source) = Hardware::new();
        hardware.queue.lock().unwrap().extend(present);
        let (commands, from_main) = channel();
        let (main, messages) = channel();
        let seat = FakeSeat(hardware.clone());
        let thread = std::thread::spawn(move || serve(source, seat, pointer, from_main, &main));
        assert!(matches!(next(&messages), ToMain::Ready));
        (hardware, commands, messages, thread)
    }

    #[test]
    fn input_thread_opens_and_closes_devices_through_the_main_loops_session() {
        let session = FakeSession::default();
        let (answers, answered) = mpsc::channel();
        let (_control, source) = start_with(session.clone(), move |commands, main| {
            // libinput opens devices as the seat is assigned ...
            let mut remote = RemoteSession(main.clone());
            let fd = remote.open_restricted(Path::new("/event0"), libc::O_RDWR);
            answers
                .send(fd.map(|fd| {
                    let number = fd.as_raw_fd();
                    remote.close_restricted(fd);
                    number
                }))
                .unwrap();
            for path in ["/refused", "/lost"] {
                let fd = remote.open_restricted(Path::new(path), libc::O_RDWR);
                answers.send(fd.map(|fd| fd.as_raw_fd())).unwrap();
            }
            main.send(ToMain::Ready).unwrap();
            // ... and on a hotplug, when the main loop runs.
            let fd = remote.open_restricted(Path::new("/event1"), libc::O_RDONLY);
            answers.send(fd.map(|fd| fd.as_raw_fd())).unwrap();
            while commands.recv().is_ok() {}
            Ok(())
        })
        .unwrap();
        let fd = answered.recv().unwrap().unwrap();
        assert_eq!(
            session.0.take(),
            [
                format!("open /event0 {:#x} as {fd}", libc::O_RDWR),
                format!("close {fd}")
            ]
        );
        assert_eq!(answered.recv().unwrap(), Err(libc::ENODEV));
        // Smithay's default for an error without an errno.
        assert_eq!(answered.recv().unwrap(), Err(libc::EPERM));

        let mut event_loop: EventLoop<'_, ()> = EventLoop::try_new().unwrap();
        event_loop
            .handle()
            .insert_source(source, |_, _, ()| {})
            .unwrap();
        let deadline = Instant::now() + PATIENCE;
        let fd = loop {
            event_loop
                .dispatch(Some(Duration::from_millis(10)), &mut ())
                .unwrap();
            if let Ok(fd) = answered.try_recv() {
                break fd.unwrap();
            }
            assert!(Instant::now() < deadline, "the open was never answered");
        };
        assert_eq!(session.0.take(), [format!("open /event1 0x0 as {fd}")]);
    }

    #[test]
    fn input_thread_takes_a_dropped_open_reply_as_an_errno() {
        let (main, messages) = channel();
        let opener = std::thread::spawn(move || {
            let mut remote = RemoteSession(main);
            [(); 2].map(|()| {
                remote
                    .open_restricted(Path::new("/event0"), libc::O_RDWR)
                    .map(|_| ())
            })
        });
        // The first request is dropped unanswered, the second never read.
        assert!(matches!(
            next(&messages),
            ToMain::Device(DeviceRequest::Open { .. })
        ));
        drop(messages);
        assert_eq!(opener.join().unwrap(), [Err(libc::EIO); 2]);
    }

    #[test]
    fn input_thread_closes_a_device_nobody_waits_for() {
        let mut session = FakeSession::default();
        let (reply, answer) = mpsc::channel();
        drop(answer);
        serve_request(
            &mut session,
            DeviceRequest::Open {
                path: "/event0".into(),
                flags: 0,
                reply,
            },
        );
        assert_eq!(session.0.borrow().len(), 2);
        assert!(session.0.borrow()[1].starts_with("close "));
    }

    #[test]
    fn input_thread_that_fails_or_dies_at_startup_is_an_error() {
        let failed = start_with(FakeSession::default(), |_, _| {
            Err("libinput: cannot assign seat seat9".to_owned())
        });
        assert_eq!(
            failed.err().as_deref(),
            Some("libinput: cannot assign seat seat9")
        );
        assert!(start_with(FakeSession::default(), |_, _| Ok(())).is_err());
    }

    #[test]
    fn input_thread_sends_one_dispatch_as_one_batch_in_order() {
        // What libinput queued before the loop started comes first.
        let (hardware, _commands, messages, _thread) = served(vec![added(0), added(1)]);
        assert_eq!(next_events(&messages), ["added 0", "added 1"]);
        hardware.emit([key(1), key(2), removed(0)]);
        assert_eq!(next_events(&messages), ["key 1", "key 2", "removed 0"]);
    }

    #[test]
    fn input_thread_moves_the_cursor_plane_before_it_sends_the_motion() {
        #[derive(Clone, Default)]
        struct Moves(Arc<Mutex<Vec<(i32, i32)>>>);
        impl MovePlane for Moves {
            fn move_to(&self, position: (i32, i32)) -> std::io::Result<()> {
                self.0.lock().unwrap().push(position);
                Ok(())
            }
        }
        let motion = |x: f64, y: f64| {
            SourceEvent::Input(InputRecord::RelativeMotion {
                device: RecordDevice {
                    id: DeviceId(0),
                    touch: false,
                },
                delta: (x, y).into(),
                delta_unaccel: (x, y).into(),
                time: 0,
            })
        };
        let output = smithay::utils::Rectangle::from_size((800, 600).into());
        let pointer = SharedPointer::new((100.0, 100.0).into(), vec![output]);
        let moves = Moves::default();
        let plane = pointer.attach(Box::new(moves.clone()));
        let show = Show {
            pointer: (100.0, 100.0).into(),
            output,
            scale: 1.0,
            hotspot: (0.0, 0.0),
            anew: true,
        };
        plane.show(show, || Ok(())).unwrap();
        // The main loop takes nothing: a message is there only to tell that
        // the thread is done with the dispatch.
        let (hardware, _commands, messages, _thread) = served_with(Vec::new(), pointer);
        hardware.emit([motion(5.0, 0.0), key(1), motion(5.0, 5.0)]);
        assert_eq!(next_events(&messages).len(), 3);
        assert_eq!(*moves.0.lock().unwrap(), [(100, 100), (110, 105)]);
    }

    #[test]
    fn input_thread_batch_reaches_the_callback_in_one_main_loop_dispatch() {
        // The runtime holds a strip-owning release until the dispatch ends
        // and drops it when its device's removal comes first.
        let (main, messages) = channel();
        let source = ThreadSource {
            messages,
            session: FakeSession::default(),
            readbacks: Rc::default(),
        };
        let mut event_loop: EventLoop<'_, Vec<String>> = EventLoop::try_new().unwrap();
        let handle = event_loop.handle();
        event_loop
            .handle()
            .insert_source(source, move |event, _, seen: &mut Vec<String>| {
                if seen.is_empty() {
                    handle.insert_idle(|seen| seen.push("dispatch ended".to_owned()));
                }
                seen.extend(words(&[event]));
            })
            .unwrap();
        main.send(ToMain::Events(vec![key(1), removed(0)])).unwrap();
        let mut seen = Vec::new();
        event_loop.dispatch(Some(PATIENCE), &mut seen).unwrap();
        assert_eq!(seen, ["key 1", "removed 0", "dispatch ended"]);
    }

    #[test]
    fn input_thread_runs_commands_in_order_and_drains_after_a_resume() {
        let (hardware, commands, messages, _thread) = served(Vec::new());
        commands.send(ToThread::Execute(leds(1))).unwrap();
        commands.send(ToThread::Execute(leds(2))).unwrap();
        commands.send(ToThread::Suspend).unwrap();
        commands.send(ToThread::Resume).unwrap();
        // The device the resume queued arrives without readiness.
        assert_eq!(next_events(&messages), ["added 7"]);
        assert_eq!(hardware.log(), ["leds 1", "leds 2", "suspend", "resume"]);
    }

    #[test]
    fn input_thread_ends_when_the_main_side_closes() {
        let (_hardware, commands, messages, thread) = served(Vec::new());
        drop(commands);
        let deadline = Instant::now() + PATIENCE;
        while !thread.is_finished() {
            assert!(Instant::now() < deadline, "the thread is still running");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(thread.join().unwrap(), Ok(()));
        drop(messages);
    }

    #[test]
    fn input_thread_readback_replaces_the_cache_and_drops_devices_that_left() {
        let (hardware, source) = Hardware::new();
        let readbacks = Arc::clone(&hardware.readbacks);
        let set = |present: &[(u64, &str)]| {
            *readbacks.lock().unwrap() = present
                .iter()
                .map(|(id, name)| (DeviceId(*id), readback(name)))
                .collect();
        };
        let seat = FakeSeat(hardware.clone());
        let (control, source) = start_with(FakeSession::default(), move |commands, main| {
            serve(source, seat, no_outputs(), commands, main)
        })
        .unwrap();
        let mut control = InputControl::Thread(control);
        let mut event_loop: EventLoop<'_, ()> = EventLoop::try_new().unwrap();
        event_loop
            .handle()
            .insert_source(source, |_, _, ()| {})
            .unwrap();
        // No other input: only the thread's message wakes this loop.
        let mut until = |control: &InputControl, id: u64, name: Option<&str>| {
            let deadline = Instant::now() + PATIENCE;
            let want = name.map(|name| readback(name).state);
            while control.device_state(DeviceId(id)) != want {
                assert!(Instant::now() < deadline, "device {id} never read {name:?}");
                event_loop
                    .dispatch(Some(Duration::from_millis(100)), &mut ())
                    .unwrap();
            }
        };

        set(&[(0, "mouse"), (1, "pen")]);
        hardware.emit([added(0), added(1)]);
        until(&control, 0, Some("mouse"));
        assert_eq!(
            control.calibration(DeviceId(1)),
            readback("pen").calibration
        );
        // A command, not a device event, refreshes it too.
        set(&[(0, "mouse, configured"), (1, "pen")]);
        control.execute(leds(0));
        until(&control, 0, Some("mouse, configured"));
        set(&[(0, "mouse, configured")]);
        hardware.emit([removed(1)]);
        until(&control, 1, None);
        assert_eq!(control.calibration(DeviceId(1)), None);
        assert!(control.device_state(DeviceId(0)).is_some());
    }

    #[test]
    fn input_thread_that_ends_later_fails_the_main_loops_dispatch() {
        let (_control, source) = start_with(FakeSession::default(), |_, main| {
            main.send(ToMain::Ready).unwrap();
            Err("input thread: dispatch: gone".to_owned())
        })
        .unwrap();
        let mut event_loop: EventLoop<'_, ()> = EventLoop::try_new().unwrap();
        event_loop
            .handle()
            .insert_source(source, |_, _, ()| {})
            .unwrap();
        // The wake of `Ready`, which `start_with` has read, may come first.
        let deadline = Instant::now() + PATIENCE;
        let error = loop {
            assert!(Instant::now() < deadline, "the dispatch never failed");
            if let Err(error) = event_loop.dispatch(Some(Duration::from_millis(100)), &mut ()) {
                break error;
            }
        };
        assert!(format!("{error:?}").contains("gone"), "{error:?}");
    }
}
