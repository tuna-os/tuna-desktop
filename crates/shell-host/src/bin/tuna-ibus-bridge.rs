//! tuna-ibus-bridge: Tuna Desktop's IBus client, the part GNOME Shell plays
//! for text input (ibusManager.js, inputMethod.js).
//!
//! It joins the session as the input method (input-method-v2) on the
//! private socket the compositor hands it (`WAYLAND_SOCKET`). While an
//! app has a text field focused it grabs the keyboard and sends each
//! key to an IBus input context (`ProcessKeyEvent`); IBus's preedit and
//! commits go to the app, and keys IBus does not take go back through
//! the virtual keyboard only this client is allowed. Without IBus in the
//! session it brings the daemon up with exactly one owner: the session's
//! `IBus Daemon for GNOME` user unit when there is one (the bridge waits
//! for it, or asks the manager to start it), else an `ibus-daemon
//! --panel disable` child of its own, as GNOME Shell does. The
//! compositor starts ibus-x11 separately once its own XWayland is ready,
//! so XIM never connects to the inherited host DISPLAY. One
//! GLib main loop drives both the Wayland socket and IBus's bus.
//!
//! IBus also hears what GNOME Shell tells it about the field: the text
//! around the cursor (`SetSurroundingText`, and the engine's
//! `DeleteSurroundingText` back), its content type, and where the text
//! cursor is on screen (`SetCursorLocation`, so a candidate window
//! lands at the caret). input-method-v2 gives an input method the
//! cursor only through an input popup surface, in the text field's
//! surface coordinates; the bridge holds one such popup (never drawn)
//! and the compositor follows each rectangle it reports to the bridge,
//! and only to it, with the same rectangle in global coordinates. The
//! last rectangle before a `done` is therefore the global one.
//!
//! The candidate window is not the bridge's: as in GNOME, the shell is
//! IBus's panel. `--panel disable` only stops the daemon spawning its
//! own panel (ibus-ui-gtk3); the daemon routes panel calls to whoever
//! owns `org.freedesktop.IBus.Panel` on its bus, which the GTK shell
//! takes (crates/shell-gtk/src/ibus_panel.rs). Because the bridge's
//! capabilities leave out lookup tables and auxiliary text, the
//! engine's candidates go there, with the cursor location it sends.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::os::fd::AsFd;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gio::glib;
use gio::prelude::*;
use tuna_ibus::{
    address as ibus_address, daemon_plan, debug, parse_unit, restart_owned, session_unit,
    text as ibus_text, text_variant as ibus_text_variant, Daemon, Unit, SESSION_INITIALIZED_TARGET,
};
use tuna_shell_host::eprintln;
use wayland_client::protocol::{wl_compositor, wl_registry, wl_seat, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_keyboard_grab_v2::{self, ZwpInputMethodKeyboardGrabV2},
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
    zwp_input_method_v2::{self, ZwpInputMethodV2},
    zwp_input_popup_surface_v2::{self, ZwpInputPopupSurfaceV2},
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use xkbcommon::xkb;

#[allow(dead_code, unused_imports, non_camel_case_types, clippy::all)]
mod osk_protocol {
    use wayland_client;
    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../compositor/protocols/tuna-osk-input-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("../compositor/protocols/tuna-osk-input-v1.xml");
}
use osk_protocol::tuna_osk_input_v1::{self, TunaOskInputV1};

#[path = "tuna-ibus-bridge/repeat.rs"]
mod repeat;
use repeat::KeyRepeat;

const IBUS: &str = "org.freedesktop.IBus";
const IBUS_PATH: &str = "/org/freedesktop/IBus";
const CONTEXT: &str = "org.freedesktop.IBus.InputContext";
/// IBus capabilities: preedit text, focus and surrounding text
/// (IBUS_CAP_PREEDIT_TEXT, IBUS_CAP_FOCUS, IBUS_CAP_SURROUNDING_TEXT),
/// as GNOME Shell's input method sets.
const CAPABILITIES: u32 = 1 | 8 | 32;
/// IBUS_RELEASE_MASK.
const RELEASE: u32 = 1 << 30;
/// How long a key may wait on IBus before it goes to the app anyway.
const CALL_TIMEOUT_MS: i32 = 2_000;
/// After IBus leaves, the first and the longest wait between looks for
/// a returned daemon.
const IBUS_RETRY_MIN: Duration = Duration::from_millis(250);
const IBUS_RETRY_MAX: Duration = Duration::from_secs(5);

/// What IBus tells the bridge.
enum FromIbus {
    Commit(String),
    Preedit {
        text: String,
        cursor: u32,
        visible: bool,
    },
    HidePreedit,
    Forward {
        keyval: u32,
        keycode: u32,
        state: u32,
    },
    /// Delete `nchars` characters starting `offset` characters from
    /// the cursor.
    DeleteSurrounding {
        offset: i32,
        nchars: u32,
    },
}

/// Text around the cursor as input-method-v2 gives it: offsets in bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Surrounding {
    text: String,
    cursor: u32,
    anchor: u32,
}

/// Release version stamped at build time, as in every Tuna Desktop binary.
fn release_version() -> &'static str {
    match option_env!("TUNA_VERSION") {
        Some(v) if !v.is_empty() => v.strip_prefix('v').unwrap_or(v),
        _ => env!("CARGO_PKG_VERSION"),
    }
}

fn main() {
    if std::env::args_os()
        .skip(1)
        .any(|arg| arg == "--version" || arg == "-V")
    {
        println!("tuna-ibus-bridge {}", release_version());
        return;
    }
    if let Err(e) = run() {
        eprintln!("tuna-ibus-bridge: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let (bus, daemon) = ibus_connection()?;
    let context = IbusContext::create(bus.clone())?;

    let conn = Connection::connect_to_env()?;
    let mut queue: EventQueue<Bridge> = conn.new_event_queue();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    let mut bridge = Bridge {
        ibus: Some(bus),
        context: Some(context),
        daemon,
        ..Bridge::default()
    };
    queue.roundtrip(&mut bridge)?;
    let (Some(seat), Some(manager)) = (bridge.seat.clone(), bridge.im_manager.clone()) else {
        return Err("the compositor offers no seat or input-method-v2".into());
    };
    let im = manager.get_input_method(&seat, &qh, ());
    // The popup that hears where the text cursor is.
    if let Some(compositor) = &bridge.compositor {
        let surface = compositor.create_surface(&qh, ());
        let popup = im.get_input_popup_surface(&surface, &qh, ());
        bridge._popup = Some((surface, popup));
    }
    bridge.im = Some(im);
    if let Some(vk_manager) = &bridge.vk_manager {
        bridge.vk = Some(vk_manager.create_virtual_keyboard(&seat, &qh, ()));
    }
    queue.roundtrip(&mut bridge)?;
    eprintln!("tuna-ibus-bridge: ready");

    // The Wayland socket and GLib (IBus's signals, the bus closing) drive
    // the loop together; it sleeps until one of them has something, or
    // until a look for a departed IBus is due.
    let main = glib::MainContext::default();
    let _owner = main.acquire()?;
    loop {
        queue.flush()?;
        if let Some(guard) = queue.prepare_read() {
            // Asleep until a look for IBus or a key repeat is due.
            let now = Instant::now();
            let limit = [
                bridge.ibus_retry.map(|(at, _)| at),
                bridge.repeat.deadline(now),
            ]
            .into_iter()
            .flatten()
            .min()
            .map(|at| at.saturating_duration_since(now));
            if wait(&main, guard.connection_fd(), limit)? {
                let _ = guard.read();
            }
        }
        queue.dispatch_pending(&mut bridge)?;
        // Popup rectangles also arrive independently of input-method done:
        // moving a parent must update IBus without another text edit.
        bridge.sync_cursor();
        bridge.apply_incoming();
        bridge.follow_ibus();
        let now = Instant::now();
        if bridge.repeat.deadline(now).is_some_and(|at| at <= now) {
            // Like Mutter's native repeat callback, serve queued input first.
            // A synchronous initial key call may have let its release/focus-out
            // arrive on the socket before the repeat deadline was checked.
            loop {
                let Some(guard) = queue.prepare_read() else {
                    queue.dispatch_pending(&mut bridge)?;
                    continue;
                };
                let fd = guard.connection_fd();
                let mut ready = [rustix::event::PollFd::new(
                    &fd,
                    rustix::event::PollFlags::IN,
                )];
                rustix::event::poll(
                    &mut ready,
                    Some(&rustix::event::Timespec {
                        tv_sec: 0,
                        tv_nsec: 0,
                    }),
                )?;
                if !ready[0].revents().contains(rustix::event::PollFlags::IN) {
                    break;
                }
                let _ = guard.read();
                queue.dispatch_pending(&mut bridge)?;
                bridge.apply_incoming();
            }
        }
        bridge.repeat_keys();
        if bridge.gone {
            return Ok(());
        }
    }
}

/// One `poll` over the Wayland socket and the descriptors of GLib's
/// default context (which `main` must be acquired for), with GLib's own
/// timeout capped at `limit`, then GLib's dispatch: the external-loop
/// recipe of GLib's documentation (`g_main_context_prepare`, `query`,
/// `check`, `dispatch`). An IBus signal or the bus closing wakes GLib's
/// descriptors, so nothing but an event or `limit` ends the wait; the
/// loop used to wake every 50 ms to look (#503). Returns whether the
/// socket has something to read (or hung up).
fn wait(
    main: &glib::MainContext,
    wayland: std::os::fd::BorrowedFd<'_>,
    limit: Option<Duration>,
) -> rustix::io::Result<bool> {
    use glib::ffi;
    use glib::translate::ToGlibPtr;
    use rustix::event::{PollFd, PollFlags, Timespec};
    let context: *mut ffi::GMainContext = main.to_glib_none().0;
    let mut priority = 0;
    let mut timeout_ms = -1;
    let mut fds: Vec<ffi::GPollFD> = Vec::new();
    // SAFETY: the caller owns `main` (acquired); `fds` holds as many
    // entries as `query` is told, and GLib writes no more than that.
    unsafe {
        ffi::g_main_context_prepare(context, &mut priority);
        loop {
            let capacity = fds.len();
            let needed = ffi::g_main_context_query(
                context,
                priority,
                &mut timeout_ms,
                fds.as_mut_ptr(),
                capacity as std::ffi::c_int,
            ) as usize;
            if needed <= capacity {
                fds.truncate(needed);
                break;
            }
            fds.resize(
                needed,
                ffi::GPollFD {
                    fd: -1,
                    events: 0,
                    revents: 0,
                },
            );
        }
    }
    let glib_timeout = u64::try_from(timeout_ms).ok().map(Duration::from_millis);
    let timeout = match (glib_timeout, limit) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    let timeout = timeout.map(|t| Timespec {
        tv_sec: t.as_secs().try_into().unwrap_or(i64::MAX),
        tv_nsec: t.subsec_nanos().into(),
    });
    let mut polls = Vec::with_capacity(fds.len() + 1);
    polls.push(PollFd::from_borrowed_fd(wayland, PollFlags::IN));
    for fd in &fds {
        // SAFETY: GLib's descriptors stay open until the dispatch below.
        let borrowed = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd.fd) };
        polls.push(PollFd::from_borrowed_fd(
            borrowed,
            PollFlags::from_bits_retain(fd.events),
        ));
    }
    match rustix::event::poll(&mut polls, timeout.as_ref()) {
        Ok(_) => {}
        Err(rustix::io::Errno::INTR) => polls.iter_mut().for_each(|p| p.clear_revents()),
        Err(e) => return Err(e),
    }
    for (fd, poll) in fds.iter_mut().zip(&polls[1..]) {
        fd.revents = poll.revents().bits();
    }
    // SAFETY: as above; `fds` carries the revents of this poll.
    unsafe {
        if ffi::g_main_context_check(
            context,
            priority,
            fds.as_mut_ptr(),
            fds.len() as std::ffi::c_int,
        ) != 0
        {
            ffi::g_main_context_dispatch(context);
        }
    }
    Ok(polls[0]
        .revents()
        .intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR))
}

/// A connection to the IBus bus at `address`.
fn ibus_bus(address: &str) -> Result<gio::DBusConnection, glib::Error> {
    gio::DBusConnection::for_address_sync(
        address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        None::<&gio::Cancellable>,
    )
}

/// How long the session's IBus unit may take to bring the daemon up
/// (the session manager starts it with the session).
const UNIT_WAIT: Duration = Duration::from_secs(60);
/// How long a daemon the bridge itself started may take to publish its
/// bus: what GNOME's session gives the same `ibus-daemon --panel disable`
/// (`org.freedesktop.IBus.session.GNOME.service` is `Type=dbus`, so
/// systemd's 90 s `DefaultTimeoutStartSec`). A loaded host has taken
/// longer than 10 s; giving up sooner killed a daemon that was coming up
/// and spent one of the compositor's few bridge restarts on starting over.
const CHILD_WAIT: Duration = Duration::from_secs(90);
/// How long a stopped daemon gets to quit before it is killed.
const DAEMON_STOP_GRACE: Duration = Duration::from_millis(1500);

/// An `ibus-daemon` the bridge started because the session has no unit
/// for it, and supervises: not daemonized, so it stays the bridge's child
/// (it still leads its own process group, as `ibus-daemon` always does,
/// which the compositor retires with the bridge's at session end), and it
/// dies with the bridge.
struct OwnedDaemon {
    child: std::process::Child,
}

impl OwnedDaemon {
    /// GNOME Shell's `ibus-daemon --panel disable`, minus `--daemonize`.
    fn spawn() -> std::io::Result<Self> {
        use std::os::unix::process::CommandExt;
        use std::process::Stdio;
        let mut command = std::process::Command::new("ibus-daemon");
        command
            .args(["--panel", "disable"])
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        if !debug() {
            command.stderr(Stdio::null());
        }
        let parent = rustix::process::getpid();
        // SAFETY: prctl(2) and getppid(2) are async-signal-safe; nothing
        // else runs between fork and exec.
        unsafe {
            command.pre_exec(move || {
                rustix::process::set_parent_process_death_signal(Some(
                    rustix::process::Signal::TERM,
                ))
                .map_err(std::io::Error::from)?;
                // The bridge died before the setting took hold.
                if rustix::process::getppid() != Some(parent) {
                    return Err(rustix::io::Errno::SRCH.into());
                }
                Ok(())
            });
        }
        Ok(Self {
            child: command.spawn()?,
        })
    }

    fn exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    /// How the daemon ended, once it has (and was reaped here).
    fn status(&mut self) -> Option<std::process::ExitStatus> {
        self.child.try_wait().ok().flatten()
    }
}

impl Drop for OwnedDaemon {
    /// SIGTERM, a bounded wait for the daemon to quit (its engines and
    /// `ibus-dconf` go with it), then SIGKILL, then the reap.
    fn drop(&mut self) {
        if self.exited() {
            return;
        }
        if let Some(pid) = rustix::process::Pid::from_raw(self.child.id() as i32) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
        let until = Instant::now() + DAEMON_STOP_GRACE;
        while !self.exited() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        if !self.exited() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// `systemctl --user` with `args`: its output, or `None` when it did not
/// run or failed.
fn systemctl(args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// What the user manager says about the session's IBus unit; with no
/// unit named there is nothing to ask.
fn session_unit_state(unit: Option<&str>) -> Unit {
    let Some(unit) = unit else {
        return Unit::Absent;
    };
    match systemctl(&["show", "-p", "LoadState", "-p", "ActiveState", unit]) {
        Some(show) => parse_unit(&show, || {
            systemctl(&["is-active", "--quiet", SESSION_INITIALIZED_TARGET]).is_some()
        }),
        None => Unit::Unknown,
    }
}

/// The IBus bus, with exactly one party owning its daemon (#1014). In a
/// session whose manager has an IBus unit (`TUNA_IBUS_UNIT`) that is the
/// manager: the session starts it (the bridge runs before then, so it
/// waits) and systemd stops it with the session. Starting a second daemon
/// beside the unit's raced it for the bus file and left one behind
/// at logout. Only without a unit does the bridge start `ibus-daemon
/// --panel disable` itself, as its supervised child. The daemon, if the
/// bridge owns one, comes back with the connection.
fn ibus_connection(
) -> Result<(gio::DBusConnection, Option<OwnedDaemon>), Box<dyn std::error::Error>> {
    let unit = session_unit();
    let mut deadline = Instant::now() + UNIT_WAIT;
    let mut asked = false;
    let mut daemon: Option<OwnedDaemon> = None;
    loop {
        if let Some(address) = ibus_address() {
            if let Ok(bus) = ibus_bus(&address) {
                return Ok((bus, daemon));
            }
        }
        match daemon.as_mut() {
            Some(owned) => {
                if owned.exited() {
                    return Err("ibus-daemon exited before it published its bus".into());
                }
            }
            None => match daemon_plan(session_unit_state(unit.as_deref()), asked) {
                Daemon::SpawnChild => {
                    eprintln!("tuna-ibus-bridge: no IBus unit; starting ibus-daemon");
                    daemon = Some(OwnedDaemon::spawn()?);
                    deadline = Instant::now() + CHILD_WAIT;
                }
                Daemon::StartUnit => {
                    asked = true;
                    if let Some(unit) = unit.as_deref() {
                        eprintln!("tuna-ibus-bridge: asking the user manager to start {unit}");
                        let _ = systemctl(&["--no-block", "start", unit]);
                    }
                }
                Daemon::Wait => {}
            },
        }
        if Instant::now() >= deadline {
            return Err(match unit {
                Some(unit) if daemon.is_none() => format!("{unit} did not bring up IBus"),
                _ => "ibus-daemon did not come up".to_owned(),
            }
            .into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// A consumed press stays consumed even if only its release failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VirtualKeyOutcome {
    Declined,
    Unavailable,
    Consumed,
    ReleaseFailed,
}

/// The bridge's IBus input context.
struct IbusContext {
    bus: gio::DBusConnection,
    path: String,
    /// The context's signal subscription, dropped with it.
    _subscription: gio::SignalSubscription,
    /// Each context owns its queue: even an already dispatched old signal
    /// callback cannot enqueue an event into a later field's context.
    incoming: Rc<RefCell<VecDeque<FromIbus>>>,
}

impl IbusContext {
    fn create(bus: gio::DBusConnection) -> Result<Self, Box<dyn std::error::Error>> {
        let reply = bus.call_sync(
            Some(IBUS),
            IBUS_PATH,
            IBUS,
            "CreateInputContext",
            Some(&("Tuna Desktop",).to_variant()),
            glib::VariantTy::new("(o)").ok(),
            gio::DBusCallFlags::NONE,
            CALL_TIMEOUT_MS,
            None::<&gio::Cancellable>,
        )?;
        let path = reply
            .child_value(0)
            .str()
            .ok_or("CreateInputContext returned no path")?
            .to_owned();
        let incoming: Rc<RefCell<VecDeque<FromIbus>>> = Rc::default();
        let received = incoming.clone();
        let subscription = bus.subscribe_to_signal(
            None,
            Some(CONTEXT),
            None,
            Some(&path),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let Some(event) = ibus_event(signal.signal_name, signal.parameters) {
                    received.borrow_mut().push_back(event);
                }
            },
        );
        let context = Self {
            bus,
            path,
            _subscription: subscription,
            incoming,
        };
        context.send("SetCapabilities", Some((CAPABILITIES,).to_variant()));
        if debug() {
            eprintln!("tuna-ibus-bridge: input context {}", context.path);
        }
        Ok(context)
    }

    /// A call libibus makes without waiting for a reply (FocusIn,
    /// FocusOut, SetCapabilities); the daemon need not send one.
    fn send(&self, method: &str, args: Option<glib::Variant>) {
        self.send_to(CONTEXT, method, args);
    }

    /// The field's content type. IBus takes it as the input context's
    /// write-only `ContentType` property, as libibus's
    /// `ibus_input_context_set_content_type` sets it: ibus-daemon has no
    /// `SetContentType` method and drops such a call unanswered, so engines
    /// never learned a field was a password.
    fn set_content_type(&self, purpose: u32, hints: u32) {
        let (interface, member, args) = content_type_call(purpose, hints);
        self.send_to(interface, member, Some(args));
    }

    fn send_to(&self, interface: &str, method: &str, args: Option<glib::Variant>) {
        let message =
            gio::DBusMessage::new_method_call(Some(IBUS), &self.path, Some(interface), method);
        if let Some(args) = args {
            message.set_body(&args);
        }
        message.set_flags(gio::DBusMessageFlags::NO_REPLY_EXPECTED);
        if let Err(e) = self
            .bus
            .send_message(&message, gio::DBusSendMessageFlags::NONE)
        {
            eprintln!("tuna-ibus-bridge: {method}: {e}");
        }
    }

    /// The source currently installed on this input context.
    fn engine_requires_ibus(&self) -> Option<bool> {
        let reply = self
            .bus
            .call_sync(
                Some(IBUS),
                &self.path,
                CONTEXT,
                "GetEngine",
                None,
                glib::VariantTy::new("(v)").ok(),
                gio::DBusCallFlags::NONE,
                CALL_TIMEOUT_MS,
                None::<&gio::Cancellable>,
            )
            .ok()?;
        let engine = reply.child_value(0).as_variant()?;
        // IBusEngineDesc: type, attachments, name, ... (libibus serialization).
        if engine.child_value(0).str() != Some("IBusEngineDesc") {
            return None;
        }
        engine
            .child_value(2)
            .str()
            .map(|name| !name.starts_with("xkb:"))
    }

    fn process_key(&self, keyval: u32, keycode: u32, state: u32) -> bool {
        self.try_process_key(keyval, keycode, state)
            .unwrap_or(false)
    }

    fn virtual_key(&self, keysym: u32) -> VirtualKeyOutcome {
        match self.try_process_key(keysym, 0, 0) {
            Some(true) => {}
            Some(false) => return VirtualKeyOutcome::Declined,
            None => return VirtualKeyOutcome::Unavailable,
        }
        if self.try_process_key(keysym, 0, RELEASE).is_none() {
            VirtualKeyOutcome::ReleaseFailed
        } else {
            VirtualKeyOutcome::Consumed
        }
    }

    fn try_process_key(&self, keyval: u32, keycode: u32, state: u32) -> Option<bool> {
        match self.bus.call_sync(
            Some(IBUS),
            &self.path,
            CONTEXT,
            "ProcessKeyEvent",
            Some(&(keyval, keycode, state).to_variant()),
            glib::VariantTy::new("(b)").ok(),
            gio::DBusCallFlags::NONE,
            CALL_TIMEOUT_MS,
            None::<&gio::Cancellable>,
        ) {
            Ok(reply) => reply.child_value(0).get::<bool>(),
            Err(e) => {
                eprintln!("tuna-ibus-bridge: ProcessKeyEvent: {e}");
                None
            }
        }
    }
}

/// One input-context signal as the bridge acts on it.
fn ibus_event(member: &str, params: &glib::Variant) -> Option<FromIbus> {
    match member {
        "CommitText" => ibus_text(&params.child_value(0)).map(FromIbus::Commit),
        "UpdatePreeditText" => Some(FromIbus::Preedit {
            text: ibus_text(&params.child_value(0))?,
            cursor: params.child_value(1).get::<u32>()?,
            visible: params.child_value(2).get::<bool>()?,
        }),
        "HidePreeditText" => Some(FromIbus::HidePreedit),
        "ForwardKeyEvent" => Some(FromIbus::Forward {
            keyval: params.child_value(0).get::<u32>()?,
            keycode: params.child_value(1).get::<u32>()?,
            state: params.child_value(2).get::<u32>()?,
        }),
        "DeleteSurroundingText" => Some(FromIbus::DeleteSurrounding {
            offset: params.child_value(0).get::<i32>()?,
            nchars: params.child_value(1).get::<u32>()?,
        }),
        _ => None,
    }
}

/// The largest char boundary at or before `byte` (clamped to the text).
fn floor_boundary(text: &str, byte: usize) -> usize {
    let mut byte = byte.min(text.len());
    while !text.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

/// Characters before byte offset `byte` (IBus counts characters, the
/// protocol bytes).
fn char_offset(text: &str, byte: u32) -> u32 {
    text[..floor_boundary(text, byte as usize)].chars().count() as u32
}

/// `SetSurroundingText`'s arguments: IBus text, then the cursor and
/// anchor in characters.
fn surrounding_variant(surrounding: &Surrounding) -> glib::Variant {
    let text = &surrounding.text;
    glib::Variant::tuple_from_iter([
        ibus_text_variant(text),
        char_offset(text, surrounding.cursor).to_variant(),
        char_offset(text, surrounding.anchor).to_variant(),
    ])
}

/// Byte offset of character `chars` (the text's length past its end).
fn byte_offset(text: &str, chars: usize) -> usize {
    text.char_indices()
        .nth(chars)
        .map_or(text.len(), |(i, _)| i)
}

/// IBus's `DeleteSurroundingText(offset, nchars)`, in characters from
/// the cursor, as input-method-v2's `(before_length, after_length)` in
/// bytes. `None` when the range does not touch the cursor: the
/// protocol can only delete around it.
fn delete_lengths(surrounding: &Surrounding, offset: i32, nchars: u32) -> Option<(u32, u32)> {
    let text = surrounding.text.as_str();
    let cursor = floor_boundary(text, surrounding.cursor as usize);
    let cursor_chars = i64::from(char_offset(text, cursor as u32));
    let start_chars = (cursor_chars + i64::from(offset)).max(0);
    let end_chars = start_chars + i64::from(nchars);
    if start_chars > cursor_chars || end_chars < cursor_chars {
        return None;
    }
    let start = byte_offset(text, start_chars as usize);
    let end = byte_offset(text, end_chars as usize);
    Some(((cursor - start) as u32, (end - cursor) as u32))
}

/// text-input-v3's content type as IBus's (purpose, hints) for the
/// `ContentType` property: GTK's input purposes and hints, as GNOME Shell
/// passes them.
fn ibus_content_type(hint: u32, purpose: u32) -> (u32, u32) {
    // Purposes normal..pin share numbers; date, time and datetime have
    // no IBus purpose; terminal is IBus's 10.
    let purpose = match purpose {
        0..=9 => purpose,
        13 => 10,
        _ => 0,
    };
    let hints = [
        (0x1, 4),     // completion -> WORD_COMPLETION
        (0x2, 1),     // spellcheck -> SPELLCHECK
        (0x4, 64),    // auto_capitalization -> UPPERCASE_SENTENCES
        (0x8, 8),     // lowercase -> LOWERCASE
        (0x10, 16),   // uppercase -> UPPERCASE_CHARS
        (0x20, 32),   // titlecase -> UPPERCASE_WORDS
        (0x80, 2048), // sensitive_data -> PRIVATE
    ]
    .into_iter()
    .filter(|(bit, _)| hint & bit != 0)
    .fold(0, |bits, (_, ibus)| bits | ibus);
    (purpose, hints)
}

/// What the context of a field that lost the focus is told. First that it is
/// no password field (inputMethod.js `_fullReset`): without a focused context
/// ibus-daemon goes on with the last one's content type, and the shell would
/// keep its IBus input sources dropped after a password field.
fn retirement_calls() -> [(&'static str, &'static str, Option<glib::Variant>); 4] {
    let (interface, member, args) = content_type_call(0, 0);
    [
        (interface, member, Some(args)),
        (CONTEXT, "Reset", None),
        (CONTEXT, "FocusOut", None),
        ("org.freedesktop.IBus.Service", "Destroy", None),
    ]
}

/// `org.freedesktop.DBus.Properties.Set(InputContext, "ContentType", <(uu)>)`.
fn content_type_call(purpose: u32, hints: u32) -> (&'static str, &'static str, glib::Variant) {
    (
        "org.freedesktop.DBus.Properties",
        "Set",
        (CONTEXT, "ContentType", (purpose, hints).to_variant()).to_variant(),
    )
}

/// Forward a visible composition update, or exactly one clear after it.
/// Smithay forwards even an empty input-method string as non-null text-input
/// preedit; GTK interprets a fresh non-null preedit as a composition start
/// and deletes the selected text. Redundant IBus hide signals must not start it.
fn preedit_update(active: &mut bool, text: &str, visible: bool) -> bool {
    let showing = visible && !text.is_empty();
    let forward = showing || *active;
    *active = showing;
    forward
}

/// The bridge's Wayland side.
#[derive(Default)]
struct Bridge {
    seat: Option<wl_seat::WlSeat>,
    im_manager: Option<ZwpInputMethodManagerV2>,
    vk_manager: Option<ZwpVirtualKeyboardManagerV1>,
    compositor: Option<wl_compositor::WlCompositor>,
    im: Option<ZwpInputMethodV2>,
    /// The input popup (never given a buffer) that carries the text
    /// cursor's rectangle, and its surface.
    _popup: Option<(wl_surface::WlSurface, ZwpInputPopupSurfaceV2)>,
    vk: Option<ZwpVirtualKeyboardV1>,
    grab: Option<ZwpInputMethodKeyboardGrabV2>,
    osk: Option<TunaOskInputV1>,
    ibus: Option<gio::DBusConnection>,
    context: Option<IbusContext>,
    repeat: KeyRepeat,
    /// The time of the grabbed key processed last. IBus's forwards carry
    /// it: the compositor matches each returned key to the lock side it
    /// was routed on, and drops one that crossed a lock boundary.
    key_time: u32,
    /// `done` events so far: the serial a commit names.
    serial: u32,
    /// Activation pending the next `done`, and the applied one.
    pending_active: Option<bool>,
    active: bool,
    preedit_active: bool,
    /// Surrounding text and content type pending the next `done`, and
    /// the applied ones.
    pending_surrounding: Option<Surrounding>,
    surrounding: Option<Surrounding>,
    pending_content_type: Option<(u32, u32)>,
    content_type: Option<(u32, u32)>,
    /// The latest cursor rectangle (global, see the module doc), and
    /// the one IBus last heard.
    cursor_rect: Option<(i32, i32, i32, i32)>,
    sent_cursor_rect: Option<(i32, i32, i32, i32)>,
    xkb: Option<(xkb::Keymap, xkb::State)>,
    vk_keymap: bool,
    gone: bool,
    /// While IBus is gone: when to look for it next, and the wait after.
    ibus_retry: Option<(Instant, Duration)>,
    /// The `ibus-daemon` this bridge started, when the session has no
    /// IBus unit of its own (see [`ibus_connection`]).
    daemon: Option<OwnedDaemon>,
}

impl Bridge {
    /// Deliver what IBus has sent so far (GLib dispatches the signal
    /// callbacks), then apply it. The thread-default context is the global
    /// default in the bridge's single thread; tests run each in their own.
    fn apply_incoming(&mut self) {
        let main = glib::MainContext::ref_thread_default();
        while main.pending() {
            main.iteration(false);
        }
        loop {
            let event = self
                .context
                .as_ref()
                .and_then(|context| context.incoming.borrow_mut().pop_front());
            let Some(event) = event else { break };
            self.apply(event);
        }
    }

    /// IBus's daemon exited or restarted: keys bypass it until one is
    /// back, then the bridge takes its bus and a focused field a new
    /// context, as GNOME Shell's input method creates one on IBus's
    /// `connected` (js/misc/inputMethod.js `_onConnected`). IBus routes
    /// keys only to a focused context and the compositor sends no new
    /// activation for a field that kept focus, so a focused field is
    /// focused in the new context at once; later fields get theirs on
    /// activation.
    fn follow_ibus(&mut self) {
        if self.ibus.as_ref().is_some_and(|bus| bus.is_closed()) {
            eprintln!("tuna-ibus-bridge: IBus left; keys go to the app until it returns");
            self.ibus = None;
            // The closed bus cannot carry the context's retirement.
            self.repeat.cancel();
            self.context = None;
            if std::mem::take(&mut self.preedit_active) {
                if let Some(im) = &self.im {
                    im.set_preedit_string(String::new(), 0, 0);
                    im.commit(self.serial);
                }
            }
            self.ibus_retry = Some((Instant::now(), IBUS_RETRY_MIN));
        }
        let Some((at, wait)) = self.ibus_retry else {
            return;
        };
        if Instant::now() < at {
            return;
        }
        // A daemon the bridge owns that a signal ended is the bridge's to
        // replace, as its unit's manager would (`restart_owned`); one that
        // quit stays gone. The session manager restarts its unit's daemon.
        let mut wait = wait;
        if let Some(status) = self.daemon.as_mut().and_then(OwnedDaemon::status) {
            self.daemon = None;
            if restart_owned(status) {
                eprintln!("tuna-ibus-bridge: ibus-daemon ended ({status}); starting it again");
                self.daemon = OwnedDaemon::spawn().ok();
                // A daemon of its own comes up in a moment: look again soon,
                // not after the backoff the departed one built up.
                wait = IBUS_RETRY_MIN;
            } else {
                eprintln!("tuna-ibus-bridge: ibus-daemon quit ({status})");
            }
        }
        // A returned daemon's address names a live socket again.
        let returned = match ibus_address().map(|address| ibus_bus(&address)) {
            Some(Ok(bus)) if self.active => IbusContext::create(bus.clone())
                .ok()
                .map(|context| (bus, Some(context))),
            Some(Ok(bus)) => Some((bus, None)),
            _ => None,
        };
        let Some((bus, context)) = returned else {
            self.ibus_retry = Some((Instant::now() + wait, (wait * 2).min(IBUS_RETRY_MAX)));
            return;
        };
        eprintln!("tuna-ibus-bridge: IBus returned");
        self.ibus_retry = None;
        self.ibus = Some(bus);
        if let Some(context) = context {
            context.send("FocusIn", None);
            if let Some((purpose, hints)) = self.content_type {
                context.set_content_type(purpose, hints);
            }
            if let Some(surrounding) = &self.surrounding {
                context.send("SetSurroundingText", Some(surrounding_variant(surrounding)));
            }
            self.sent_cursor_rect = None;
            self.context = Some(context);
        }
        self.sync_cursor();
    }

    /// IBus's mask for the current modifiers (X's bits).
    fn ibus_state(&self) -> u32 {
        let Some((_, state)) = &self.xkb else {
            return 0;
        };
        let active = |name: &str| state.mod_name_is_active(name, xkb::STATE_MODS_EFFECTIVE);
        [
            (xkb::MOD_NAME_SHIFT, 1),
            (xkb::MOD_NAME_CAPS, 2),
            (xkb::MOD_NAME_CTRL, 4),
            (xkb::MOD_NAME_ALT, 8),
            (xkb::MOD_NAME_LOGO, 64),
        ]
        .into_iter()
        .filter(|(name, _)| active(name))
        .fold(0, |bits, (_, bit)| bits | bit)
    }

    /// GNOME handleVirtualKey: source identity comes from this exact IBus
    /// context, not the presence of its persistent physical keyboard grab.
    fn virtual_text(&mut self, serial: u32, text: String) {
        if !self.active || serial != self.serial {
            return;
        }
        let engine = self
            .context
            .as_ref()
            .and_then(IbusContext::engine_requires_ibus);
        if engine == Some(false) {
            if let Some(im) = &self.im {
                im.commit_string(text);
                im.commit(serial);
            }
            return;
        }
        for character in text.chars() {
            let keysym = xkb::utf32_to_keysym(u32::from(character)).raw();
            if keysym == 0 {
                continue;
            }
            let outcome = self
                .context
                .as_ref()
                .filter(|_| engine.is_some())
                .map_or(VirtualKeyOutcome::Unavailable, |context| {
                    context.virtual_key(keysym)
                });
            if debug() {
                eprintln!("tuna-ibus-bridge: OSK outcome: {outcome:?}");
            }
            // Commit/preedit signals precede the next character's result.
            self.apply_incoming();
            match outcome {
                VirtualKeyOutcome::Consumed => {}
                VirtualKeyOutcome::ReleaseFailed => {
                    eprintln!("tuna-ibus-bridge: OSK release failed after consumed press");
                }
                VirtualKeyOutcome::Declined | VirtualKeyOutcome::Unavailable => {
                    if let Some(osk) = &self.osk {
                        osk.unhandled(serial, keysym);
                    }
                }
            }
        }
    }

    /// One grabbed key: IBus first, then the app if IBus passes.
    fn key(&mut self, time: u32, key: u32, pressed: bool) {
        self.key_time = time;
        let repeatable = self
            .xkb
            .as_ref()
            .is_some_and(|(keymap, _)| keymap.key_repeats((key + 8).into()));
        self.repeat.key(
            key,
            pressed,
            repeatable,
            self.active && self.context.is_some(),
            Instant::now(),
        );
        let keyval = self.xkb.as_ref().map_or(0, |(_, state)| {
            state.key_get_one_sym((key + 8).into()).raw()
        });
        let state = self.ibus_state() | if pressed { 0 } else { RELEASE };
        let started = Instant::now();
        let handled = self.active
            && self
                .context
                .as_ref()
                .is_some_and(|context| context.process_key(keyval, key, state));
        if debug() {
            // This grab also forwards password/PIN keys. Diagnostics must
            // never make their values recoverable, even with tracing enabled.
            eprintln!(
                "tuna-ibus-bridge: key pressed {pressed}: IBus took it: {handled} ({:?})",
                started.elapsed()
            );
        }
        if let Some((_, xkb_state)) = &mut self.xkb {
            xkb_state.update_key(
                (key + 8).into(),
                if pressed {
                    xkb::KeyDirection::Down
                } else {
                    xkb::KeyDirection::Up
                },
            );
        }
        // The commit or preedit this key produced comes before later keys.
        self.apply_incoming();
        if !handled {
            self.forward(time, key, pressed);
        }
    }

    fn repeat_keys(&mut self) {
        let now = Instant::now();
        let Some(key) = self.repeat.due(now) else {
            return;
        };
        if !self.active {
            self.repeat.cancel();
            return;
        }
        let Some(context) = self.context.as_ref() else {
            self.repeat.cancel();
            return;
        };
        let Some((_, xkb_state)) = &self.xkb else {
            self.repeat.cancel();
            return;
        };
        let keyval = xkb_state.key_get_one_sym((key + 8).into()).raw();
        let modifiers = self.ibus_state();
        self.repeat.request(context, keyval, modifiers, now);
    }

    fn forward(&self, time: u32, key: u32, pressed: bool) {
        if let (Some(vk), true) = (&self.vk, self.vk_keymap) {
            vk.key(time, key, u32::from(pressed));
        }
    }

    fn apply(&mut self, event: FromIbus) {
        let Some(im) = &self.im else { return };
        if !self.active {
            return;
        }
        match event {
            FromIbus::Commit(text) => {
                if std::mem::take(&mut self.preedit_active) {
                    im.set_preedit_string(String::new(), 0, 0);
                }
                im.commit_string(text);
                im.commit(self.serial);
            }
            FromIbus::Preedit {
                text,
                cursor,
                visible,
            } => {
                if !preedit_update(&mut self.preedit_active, &text, visible) {
                    return;
                }
                let (text, cursor) = if visible {
                    // IBus counts characters; the protocol counts bytes.
                    let byte = byte_offset(&text, cursor as usize) as i32;
                    (text, byte)
                } else {
                    (String::new(), 0)
                };
                im.set_preedit_string(text, cursor, cursor);
                im.commit(self.serial);
            }
            FromIbus::HidePreedit => {
                if !preedit_update(&mut self.preedit_active, "", false) {
                    return;
                }
                im.set_preedit_string(String::new(), 0, 0);
                im.commit(self.serial);
            }
            FromIbus::Forward {
                keyval,
                keycode,
                state,
            } => {
                if keycode == 0 {
                    // Virtual ProcessKeyEvent uses no physical keycode.
                    if state & RELEASE == 0 {
                        if let Some(osk) = &self.osk {
                            osk.unhandled(self.serial, keyval);
                        }
                    }
                } else {
                    self.forward(self.key_time, keycode, state & RELEASE == 0);
                }
            }
            FromIbus::DeleteSurrounding { offset, nchars } => {
                let lengths = self
                    .surrounding
                    .as_ref()
                    .and_then(|s| delete_lengths(s, offset, nchars));
                match lengths {
                    Some((before, after)) => {
                        im.delete_surrounding_text(before, after);
                        im.commit(self.serial);
                    }
                    None => eprintln!(
                        "tuna-ibus-bridge: cannot delete {nchars} characters at {offset} from the cursor"
                    ),
                }
            }
        }
    }

    /// A `done`: apply activation, then tell IBus about the field (its
    /// content type, surrounding text and cursor), as GNOME Shell does.
    fn done(&mut self, qh: &QueueHandle<Self>) {
        self.serial = self.serial.wrapping_add(1);
        if let Some(active) = self.pending_active.take() {
            self.activate(active, qh);
        }
        if !self.active {
            return;
        }
        // The field's state is kept while IBus is away, for its return.
        if let Some((purpose, hints)) = self.pending_content_type.take() {
            self.content_type = Some((purpose, hints));
            if let Some(context) = &self.context {
                context.set_content_type(purpose, hints);
            }
        }
        if let Some(surrounding) = self.pending_surrounding.take() {
            if self.surrounding.as_ref() != Some(&surrounding) {
                if let Some(context) = &self.context {
                    context.send(
                        "SetSurroundingText",
                        Some(surrounding_variant(&surrounding)),
                    );
                }
                self.surrounding = Some(surrounding);
            }
        }
        self.sync_cursor();
    }

    /// Forward independent popup placement updates after the event batch
    /// has applied any pending focus transition.
    fn sync_cursor(&mut self) {
        if !self.active {
            return;
        }
        let Some(context) = &self.context else {
            return;
        };
        if let Some(rect) = self
            .cursor_rect
            .filter(|r| Some(*r) != self.sent_cursor_rect)
        {
            context.send("SetCursorLocation", Some(rect.to_variant()));
            if debug() {
                eprintln!("tuna-ibus-bridge: cursor at {rect:?}");
            }
            self.sent_cursor_rect = Some(rect);
        }
    }

    /// Focus the IBus context while retaining one stable keyboard grab.
    /// A field-to-field Tab transition must not destroy/recreate the grab:
    /// physical keys can arrive between those requests. Inactive contexts
    /// forward keys directly instead of sending them through IBus.
    fn activate(&mut self, active: bool, qh: &QueueHandle<Self>) {
        if !active && !self.active {
            return;
        }
        if active && self.active {
            self.retire_context();
        }
        self.active = active;
        self.preedit_active = false;
        // A new field: what IBus heard about the last one is stale.
        self.surrounding = None;
        self.content_type = None;
        self.sent_cursor_rect = None;
        // Every focus change in every app: a TUNA_IBUS_DEBUG line (G-IME
        // counts them), not a session log line at GDM's stderr priority.
        if debug() {
            eprintln!(
                "tuna-ibus-bridge: text field {}",
                if active { "focused" } else { "left" }
            );
        }
        if active {
            if self.context.is_none() {
                self.context =
                    self.ibus
                        .as_ref()
                        .and_then(|bus| match IbusContext::create(bus.clone()) {
                            Ok(context) => Some(context),
                            Err(error) => {
                                eprintln!("tuna-ibus-bridge: create focused context: {error}");
                                None
                            }
                        });
            }
            if let Some(context) = &self.context {
                context.send("FocusIn", None);
            }
        } else {
            self.retire_context();
        }
        // Every focused field goes through IBus, including keyboard layouts.
        // Retain the supervised connection's grab across field changes and
        // periods without a field; key() bypasses IBus while inactive.
        // Connection teardown releases the grab if the bridge exits.
        if active && self.grab.is_none() {
            self.grab = self.im.as_ref().map(|im| im.grab_keyboard(qh, ()));
        }
    }

    fn retire_context(&mut self) {
        self.repeat.cancel();
        if let Some(context) = self.context.take() {
            for (interface, member, args) in retirement_calls() {
                context.send_to(interface, member, args);
            }
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for Bridge {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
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
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind(name, version.min(7), qh, ()));
                }
                "zwp_input_method_manager_v2" => {
                    state.im_manager = Some(registry.bind(name, 1, qh, ()));
                }
                "zwp_virtual_keyboard_manager_v1" => {
                    state.vk_manager = Some(registry.bind(name, 1, qh, ()));
                }
                "wl_compositor" if state.compositor.is_none() => {
                    state.compositor = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "tuna_osk_input_v1" => {
                    state.osk = Some(registry.bind(name, 1, qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<ZwpInputMethodV2, ()> for Bridge {
    fn event(
        state: &mut Self,
        _: &ZwpInputMethodV2,
        event: zwp_input_method_v2::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            zwp_input_method_v2::Event::Activate => {
                // Activation resets the field's state (the protocol's
                // rule): only what follows before `done` applies.
                state.pending_active = Some(true);
                state.pending_surrounding = None;
                state.pending_content_type = Some((0, 0));
            }
            zwp_input_method_v2::Event::Deactivate => state.pending_active = Some(false),
            zwp_input_method_v2::Event::SurroundingText {
                text,
                cursor,
                anchor,
            } => {
                state.pending_surrounding = Some(Surrounding {
                    text,
                    cursor,
                    anchor,
                });
            }
            zwp_input_method_v2::Event::ContentType { hint, purpose } => {
                let hint = match hint {
                    WEnum::Value(hint) => hint.bits(),
                    WEnum::Unknown(bits) => bits,
                };
                let purpose = match purpose {
                    WEnum::Value(purpose) => purpose as u32,
                    WEnum::Unknown(value) => value,
                };
                state.pending_content_type = Some(ibus_content_type(hint, purpose));
            }
            zwp_input_method_v2::Event::Done => state.done(qh),
            zwp_input_method_v2::Event::Unavailable => {
                eprintln!("tuna-ibus-bridge: another input method is active");
                state.retire_context();
                state.active = false;
                state.gone = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpInputPopupSurfaceV2, ()> for Bridge {
    fn event(
        state: &mut Self,
        _: &ZwpInputPopupSurfaceV2,
        event: zwp_input_popup_surface_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_input_popup_surface_v2::Event::TextInputRectangle {
            x,
            y,
            width,
            height,
        } = event
        {
            state.cursor_rect = Some((x, y, width, height));
        }
    }
}

impl Dispatch<TunaOskInputV1, ()> for Bridge {
    fn event(
        state: &mut Self,
        _: &TunaOskInputV1,
        event: tuna_osk_input_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let tuna_osk_input_v1::Event::Text { serial, text } = event;
        state.virtual_text(serial, text);
    }
}

impl Dispatch<ZwpInputMethodKeyboardGrabV2, ()> for Bridge {
    fn event(
        state: &mut Self,
        _: &ZwpInputMethodKeyboardGrabV2,
        event: zwp_input_method_keyboard_grab_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_input_method_keyboard_grab_v2::Event::Keymap { format, fd, size } => {
                state.repeat.cancel();
                state.xkb = load_keymap(&fd, size).map(|keymap| {
                    let xkb_state = xkb::State::new(&keymap);
                    (keymap, xkb_state)
                });
                if let (Some(vk), WEnum::Value(format)) = (&state.vk, format) {
                    vk.keymap(format as u32, fd.as_fd(), size);
                    state.vk_keymap = true;
                }
            }
            zwp_input_method_keyboard_grab_v2::Event::Key {
                time,
                key,
                state: key_state,
                ..
            } => {
                let pressed = matches!(
                    key_state,
                    WEnum::Value(wayland_client::protocol::wl_keyboard::KeyState::Pressed)
                );
                state.key(time, key, pressed);
            }
            zwp_input_method_keyboard_grab_v2::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some((_, xkb_state)) = &mut state.xkb {
                    xkb_state.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                }
                if let (Some(vk), true) = (&state.vk, state.vk_keymap) {
                    vk.modifiers(mods_depressed, mods_latched, mods_locked, group);
                }
            }
            zwp_input_method_keyboard_grab_v2::Event::RepeatInfo { rate, delay } => {
                state.repeat.info(rate, delay);
            }
            _ => {}
        }
    }
}

/// The grab's keymap, from its shared fd.
fn load_keymap(fd: &std::os::fd::OwnedFd, size: u32) -> Option<xkb::Keymap> {
    use std::os::unix::fs::FileExt;
    let mut bytes = vec![0u8; size as usize];
    let file = std::fs::File::from(fd.try_clone().ok()?);
    file.read_exact_at(&mut bytes, 0).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    xkb::Keymap::new_from_string(
        &context,
        text.trim_end_matches('\0').to_owned(),
        xkb::KEYMAP_FORMAT_TEXT_V1,
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    )
}

wayland_client::delegate_noop!(Bridge: ignore wl_seat::WlSeat);
wayland_client::delegate_noop!(Bridge: ignore wl_compositor::WlCompositor);
wayland_client::delegate_noop!(Bridge: ignore wl_surface::WlSurface);
wayland_client::delegate_noop!(Bridge: ignore ZwpInputMethodManagerV2);
wayland_client::delegate_noop!(Bridge: ignore ZwpVirtualKeyboardManagerV1);
wayland_client::delegate_noop!(Bridge: ignore ZwpVirtualKeyboardV1);

#[cfg(test)]
mod tests {
    use super::*;

    fn around(text: &str, cursor: u32) -> Surrounding {
        Surrounding {
            text: text.to_owned(),
            cursor,
            anchor: cursor,
        }
    }

    #[test]
    fn hidden_preedit_never_starts_composition_in_a_new_field() {
        let mut active = false;
        assert!(!preedit_update(&mut active, "", false));
        assert!(!preedit_update(&mut active, "", true));
        assert!(preedit_update(&mut active, "ni", true));
        assert!(preedit_update(&mut active, "nihao", true));
        assert!(preedit_update(&mut active, "", false));
        assert!(!preedit_update(&mut active, "", false));
        // A focus change resets the applied composition, so a queued
        // FocusOut hide cannot delete a newly focused field's selection.
        assert!(preedit_update(&mut active, "ni", true));
        active = false;
        assert!(!preedit_update(&mut active, "ni", false));
    }

    #[test]
    fn surrounding_offsets_count_characters_not_bytes() {
        // 你 and 好 are three bytes each.
        assert_eq!(char_offset("你好", 6), 2);
        assert_eq!(char_offset("你好", 3), 1);
        assert_eq!(char_offset("a你b", 4), 2);
        // Inside a character, or past the end: clamped.
        assert_eq!(char_offset("你好", 4), 1);
        assert_eq!(char_offset("你好", 99), 2);
        assert_eq!(byte_offset("你好", 1), 3);
        assert_eq!(byte_offset("你好", 2), 6);
        assert_eq!(byte_offset("你好", 5), 6);
    }

    #[test]
    fn ibus_deletions_become_byte_lengths_around_the_cursor() {
        // One character before the cursor: 好, three bytes.
        assert_eq!(delete_lengths(&around("你好", 6), -1, 1), Some((3, 0)));
        // Across the cursor: 你 before, b after.
        assert_eq!(delete_lengths(&around("a你b", 4), -1, 2), Some((3, 1)));
        // After the cursor only.
        assert_eq!(delete_lengths(&around("a你b", 1), 0, 1), Some((0, 3)));
        // Clamped to the text.
        assert_eq!(delete_lengths(&around("你", 3), -5, 9), Some((3, 0)));
        // Not touching the cursor: the protocol cannot say it.
        assert_eq!(delete_lengths(&around("abcd", 2), 1, 1), None);
        assert_eq!(delete_lengths(&around("abcd", 2), -2, 1), None);
    }

    #[test]
    fn surrounding_text_is_packed_as_an_ibus_text() {
        let packed = ibus_text_variant("你好");
        let args = glib::Variant::tuple_from_iter([packed, 2u32.to_variant(), 2u32.to_variant()]);
        assert_eq!(args.type_().as_str(), "(vuu)");
    }

    #[test]
    fn content_types_map_to_ibus_purposes_and_hints() {
        // Normal text with spellcheck and completion.
        assert_eq!(ibus_content_type(0x1 | 0x2, 0), (0, 4 | 1));
        // A password field: purpose 8, sensitive data -> PRIVATE.
        assert_eq!(ibus_content_type(0x80 | 0x40, 8), (8, 2048));
        // Terminal, and date (no IBus purpose).
        assert_eq!(ibus_content_type(0, 13), (10, 0));
        assert_eq!(ibus_content_type(0, 10), (0, 0));
    }

    #[test]
    fn content_type_is_set_as_the_input_context_property() {
        let (interface, member, args) = content_type_call(8, 2048);
        assert_eq!(
            (interface, member),
            ("org.freedesktop.DBus.Properties", "Set")
        );
        assert_eq!(args.type_().as_str(), "(ssv)");
        assert_eq!(args.child_value(0).str(), Some(CONTEXT));
        assert_eq!(args.child_value(1).str(), Some("ContentType"));
        let value = args.child_value(2).as_variant().unwrap();
        assert_eq!(value.get::<(u32, u32)>(), Some((8, 2048)));
    }

    /// #503: the loop sleeps until the Wayland socket or GLib has
    /// something (the old loop woke every 50 ms): with neither, a wait
    /// lasts its whole limit; a readable socket ends it at once; work
    /// queued on GLib's context from another thread, as GDBus's worker
    /// queues IBus's signals, ends it and is dispatched.
    #[test]
    fn a_left_fields_context_ends_its_content_type_before_the_focus() {
        let calls = retirement_calls();
        let members: Vec<&str> = calls.iter().map(|(_, member, _)| *member).collect();
        let (interface, set, args) = content_type_call(0, 0);
        assert_eq!(members, [set, "Reset", "FocusOut", "Destroy"]);
        assert_eq!(calls[0], (interface, set, Some(args)));
    }

    #[test]
    fn the_loop_sleeps_until_the_socket_or_glib_has_something() {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        let context = glib::MainContext::new();
        let _owner = context.acquire().unwrap();
        let (mut wayland, mut compositor) = std::os::unix::net::UnixStream::pair().unwrap();

        let started = Instant::now();
        assert!(!wait(&context, wayland.as_fd(), Some(Duration::from_millis(300))).unwrap());
        assert!(
            started.elapsed() >= Duration::from_millis(290),
            "an idle wait lasts its limit: {:?}",
            started.elapsed()
        );

        compositor.write_all(b"x").unwrap();
        let started = Instant::now();
        assert!(wait(&context, wayland.as_fd(), None).unwrap());
        assert!(started.elapsed() < Duration::from_secs(1));
        wayland.read_exact(&mut [0]).unwrap();

        let delivered = Arc::new(AtomicBool::new(false));
        let (remote, flag) = (context.clone(), delivered.clone());
        let signal = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            remote.invoke(move || flag.store(true, Ordering::SeqCst));
        });
        let started = Instant::now();
        while !delivered.load(Ordering::SeqCst) {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "GLib never woke the wait"
            );
            assert!(!wait(&context, wayland.as_fd(), Some(Duration::from_secs(5))).unwrap());
        }
        signal.join().unwrap();
    }

    #[test]
    fn an_owned_daemon_gets_the_start_up_gnomes_ibus_unit_gets() {
        // org.freedesktop.IBus.session.GNOME.service is Type=dbus with no
        // TimeoutStartSec of its own: systemd's DefaultTimeoutStartSec.
        assert_eq!(CHILD_WAIT, Duration::from_secs(90));
        // A daemon of the bridge's own is never given up on sooner than a
        // session's unit would be waited for.
        assert!(CHILD_WAIT >= UNIT_WAIT);
    }
}

#[cfg(test)]
#[path = "tuna-ibus-bridge/virtual_key_tests.rs"]
mod virtual_key_tests;
