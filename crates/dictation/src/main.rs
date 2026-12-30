//! `tuna-dictation-engine`: the IBus engine behind the "Dictation (Tuna)"
//! input source (#1915, docs/dictation.md).
//!
//! ibus-daemon starts it (`exec` in `share/ibus/component/tuna-dictation.xml`,
//! with `--ibus`) when the person selects the input source. It owns the
//! component's name on IBus's bus, exports `org.freedesktop.IBus.Factory`
//! and one `org.freedesktop.IBus.Engine` per `CreateEngine`, as libibus's
//! IBusFactory and IBusEngine do. Recording and the HTTP request run on
//! GIO's blocking pool; the main loop only routes events.

use gio::glib;
use gio::prelude::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};
use tuna_dictation::backend::{self, Target};
use tuna_dictation::config::Config;
use tuna_dictation::control;
use tuna_dictation::feedback;
use tuna_dictation::local;
use tuna_dictation::recorder::Recording;
use tuna_dictation::state::{Action, Event, Machine, State};
use tuna_dictation::transcription::Request;
use tuna_dictation::wire::{self, Key};
use tuna_ibus::ibus_properties::property_variant;

const FACTORY_PATH: &str = "/org/freedesktop/IBus/Factory";
const ENGINE_IFACE: &str = "org.freedesktop.IBus.Engine";
const SERVICE_IFACE: &str = "org.freedesktop.IBus.Service";
/// A recording stops (and is transcribed) after this long.
const MAX_RECORDING: Duration = Duration::from_secs(300);
/// How often the recorder is checked for having died, and the limit.
const WATCH_INTERVAL: Duration = Duration::from_millis(250);
/// How long an error stays in the auxiliary text.
const ERROR_SHOWN: Duration = Duration::from_secs(8);

const FACTORY_XML: &str = r#"<node>
  <interface name="org.freedesktop.IBus.Factory">
    <method name="CreateEngine">
      <arg direction="in" type="s" name="name"/>
      <arg direction="out" type="o"/>
    </method>
  </interface>
</node>"#;

/// libibus 1.5.33's engine interface (ibusengine.c), without its
/// duplicated `FocusIn`. libibus declares `FocusId` and
/// `ActiveSurroundingText` as `(b)` but answers (and ibus-daemon reads) a
/// plain boolean, which GDBus would refuse to send for `(b)`.
const ENGINE_XML: &str = r#"<node>
  <interface name="org.freedesktop.IBus.Engine">
    <method name="ProcessKeyEvent">
      <arg direction="in" type="u" name="keyval"/>
      <arg direction="in" type="u" name="keycode"/>
      <arg direction="in" type="u" name="state"/>
      <arg direction="out" type="b"/>
    </method>
    <method name="SetCursorLocation">
      <arg direction="in" type="i" name="x"/><arg direction="in" type="i" name="y"/>
      <arg direction="in" type="i" name="w"/><arg direction="in" type="i" name="h"/>
    </method>
    <method name="ProcessHandWritingEvent"><arg direction="in" type="ad" name="coordinates"/></method>
    <method name="CancelHandWriting"><arg direction="in" type="u" name="n_strokes"/></method>
    <method name="SetCapabilities"><arg direction="in" type="u" name="caps"/></method>
    <method name="PropertyActivate">
      <arg direction="in" type="s" name="name"/>
      <arg direction="in" type="u" name="state"/>
    </method>
    <method name="PropertyShow"><arg direction="in" type="s" name="name"/></method>
    <method name="PropertyHide"><arg direction="in" type="s" name="name"/></method>
    <method name="CandidateClicked">
      <arg direction="in" type="u" name="index"/>
      <arg direction="in" type="u" name="button"/>
      <arg direction="in" type="u" name="state"/>
    </method>
    <method name="FocusIn"/>
    <method name="FocusInId">
      <arg direction="in" type="s" name="object_path"/>
      <arg direction="in" type="s" name="client"/>
    </method>
    <method name="FocusOut"/>
    <method name="FocusOutId"><arg direction="in" type="s" name="object_path"/></method>
    <method name="Reset"/>
    <method name="Enable"/>
    <method name="Disable"/>
    <method name="PageUp"/>
    <method name="PageDown"/>
    <method name="CursorUp"/>
    <method name="CursorDown"/>
    <method name="SetSurroundingText">
      <arg direction="in" type="v" name="text"/>
      <arg direction="in" type="u" name="cursor_pos"/>
      <arg direction="in" type="u" name="anchor_pos"/>
    </method>
    <method name="PanelExtensionReceived"><arg direction="in" type="v" name="event"/></method>
    <method name="PanelExtensionRegisterKeys"><arg direction="in" type="v" name="data"/></method>
    <signal name="CommitText"><arg type="v" name="text"/></signal>
    <signal name="UpdatePreeditText">
      <arg type="v" name="text"/><arg type="u" name="cursor_pos"/>
      <arg type="b" name="visible"/><arg type="u" name="mode"/>
    </signal>
    <signal name="UpdateAuxiliaryText"><arg type="v" name="text"/><arg type="b" name="visible"/></signal>
    <signal name="RegisterProperties"><arg type="v" name="props"/></signal>
    <signal name="UpdateProperty"><arg type="v" name="prop"/></signal>
    <property name="ContentType" type="(uu)" access="write"/>
    <property name="FocusId" type="b" access="read"/>
    <property name="ActiveSurroundingText" type="b" access="read"/>
  </interface>
  <interface name="org.freedesktop.IBus.Service">
    <method name="Destroy"/>
  </interface>
</node>"#;

fn release_version() -> &'static str {
    match option_env!("TUNA_VERSION") {
        Some(v) if !v.is_empty() => v.strip_prefix('v').unwrap_or(v),
        _ => env!("CARGO_PKG_VERSION"),
    }
}

fn debug(message: impl std::fmt::Display) {
    if tuna_ibus::debug() {
        eprintln!("tuna-dictation-engine: {message}");
    }
}

/// One `org.freedesktop.IBus.Engine` object.
struct Engine {
    bus: gio::DBusConnection,
    session: Option<gio::DBusConnection>,
    restore: Option<String>,
    focused: bool,
    path: String,
    machine: Machine,
    registrations: Vec<gio::RegistrationId>,
    recording: Option<Recording>,
    target: Option<(Target, Config)>,
    watch: Option<glib::SourceId>,
    error_generation: u64,
}

type Shared = Rc<RefCell<Engine>>;

thread_local! {
    static CURRENT: RefCell<std::rc::Weak<RefCell<Engine>>> = const { RefCell::new(std::rc::Weak::new()) };
}

const IBUS_FAKE_CLIENT: &str = "fake";
const RESTORE_DELAY: Duration = Duration::from_millis(150);

fn make_current(engine: &Shared) {
    CURRENT.with(|current| *current.borrow_mut() = Rc::downgrade(engine));
}

impl Engine {
    fn emit(&self, signal: &str, args: glib::Variant) {
        if let Err(e) = self
            .bus
            .emit_signal(None, &self.path, ENGINE_IFACE, signal, Some(&args))
        {
            debug(format!("{signal}: {e}"));
        }
    }

    fn preedit(&self, text: &str, visible: bool) {
        let cursor = text.chars().count() as u32;
        // Mode 0, IBUS_ENGINE_PREEDIT_CLEAR: the client drops it on reset
        // instead of committing "Listening…".
        self.emit(
            "UpdatePreeditText",
            (tuna_ibus::text_variant(text), cursor, visible, 0u32).to_variant(),
        );
    }

    fn announce(&self, preedit: tuna_dictation::state::Preedit) {
        use tuna_dictation::state::Preedit;
        if let Some(session) = &self.session {
            feedback::osd(session, preedit.text());
        }
        feedback::cue(match preedit {
            Preedit::Listening => feedback::START_CUE,
            Preedit::Transcribing => feedback::STOP_CUE,
        });
    }

    fn aux(&self, text: &str, visible: bool) {
        self.emit(
            "UpdateAuxiliaryText",
            (tuna_ibus::text_variant(text), visible).to_variant(),
        );
    }

    fn register_properties(&self) {
        let props = wire::properties(self.machine.state());
        self.emit(
            "RegisterProperties",
            glib::Variant::tuple_from_iter([tuna_ibus::ibus_properties::list_variant(&props)]),
        );
    }

    fn update_properties(&self) {
        for prop in wire::properties(self.machine.state()) {
            self.emit(
                "UpdateProperty",
                glib::Variant::tuple_from_iter([property_variant(&prop)]),
            );
        }
    }

    fn stop_watch(&mut self) {
        if let Some(watch) = self.watch.take() {
            watch.remove();
        }
    }
}

/// Feed `event` and everything it leads to through the state machine.
fn dispatch(engine: &Shared, event: Event) {
    let switched_away = event == Event::Disable;
    run_events(engine, event);
    if switched_away {
        engine.borrow_mut().restore = None;
    } else if engine.borrow().machine.state() == State::Idle {
        restore_input_source(engine);
    }
}

/// Dictation started from another input source hands it back when done.
/// The commit goes out first; the engine switch follows it.
fn restore_input_source(engine: &Shared) {
    let Some(previous) = engine.borrow_mut().restore.take() else {
        return;
    };
    let bus = engine.borrow().bus.clone();
    glib::timeout_add_local_once(RESTORE_DELAY, move || {
        control::restore_engine(&bus, &previous)
    });
}

fn run_events(engine: &Shared, event: Event) {
    let mut queue = VecDeque::from([event]);
    while let Some(event) = queue.pop_front() {
        debug(format!(
            "{event:?} in {:?}",
            engine.borrow().machine.state()
        ));
        let actions = engine.borrow_mut().machine.handle(event);
        for action in actions {
            if let Some(next) = perform(engine, action) {
                queue.push_back(next);
            }
        }
    }
}

fn perform(engine: &Shared, action: Action) -> Option<Event> {
    match action {
        Action::StartRecording(session) => return start(engine, session),
        Action::Transcribe(session) => transcribe(engine, session),
        Action::DiscardRecording(_) => {
            let mut this = engine.borrow_mut();
            this.stop_watch();
            this.target = None;
            if let Some(recording) = this.recording.take() {
                drop(gio::spawn_blocking(move || recording.discard()));
            }
        }
        Action::Preedit(preedit) => {
            let this = engine.borrow();
            this.preedit(preedit.text(), true);
            this.announce(preedit);
        }
        Action::HidePreedit => engine.borrow().preedit("", false),
        Action::Commit(text) => engine
            .borrow()
            .emit("CommitText", (tuna_ibus::text_variant(&text),).to_variant()),
        Action::Error(message) => show_error(engine, &message),
        Action::Properties => engine.borrow().update_properties(),
    }
    None
}

fn show_error(engine: &Shared, message: &str) {
    eprintln!("tuna-dictation-engine: {message}");
    let generation = {
        let mut this = engine.borrow_mut();
        this.error_generation += 1;
        this.aux(&format!("Dictation failed: {message}"), true);
        this.error_generation
    };
    let weak = Rc::downgrade(engine);
    glib::timeout_add_local_once(ERROR_SHOWN, move || {
        if let Some(engine) = weak.upgrade() {
            let this = engine.borrow();
            if this.error_generation == generation {
                this.aux("", false);
            }
        }
    });
}

/// Settle the recogniser before any audio exists, then start `pw-record`.
fn start(engine: &Shared, session: u64) -> Option<Event> {
    {
        let mut this = engine.borrow_mut();
        this.error_generation += 1;
        this.aux("", false);
    }
    let config = Config::load();
    let target = match backend::choose(
        &config,
        &local::data_dirs(),
        local::session_locale().as_deref(),
    ) {
        Ok(target) => target,
        Err(refusal) => return Some(Event::RecorderFailed(session, refusal)),
    };
    let recording = match Recording::start() {
        Ok(recording) => recording,
        Err(e) => return Some(Event::RecorderFailed(session, e.to_string())),
    };
    match &target {
        Target::Builtin(files) => debug(format!(
            "recording session {session} for {}",
            files.asr.display()
        )),
        Target::Server(endpoint) => {
            debug(format!("recording session {session} for {}", endpoint.url));
        }
    }
    let started = Instant::now();
    let weak = Rc::downgrade(engine);
    let watch = glib::timeout_add_local(WATCH_INTERVAL, move || {
        let Some(engine) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let event = {
            let mut this = engine.borrow_mut();
            if this.machine.state() != State::Recording(session) {
                this.watch = None;
                return glib::ControlFlow::Break;
            }
            if let Some(error) = this.recording.as_mut().and_then(Recording::failed) {
                Some(Event::RecorderFailed(session, error))
            } else if started.elapsed() >= MAX_RECORDING {
                Some(Event::Limit(session))
            } else {
                None
            }
        };
        match event {
            Some(event) => {
                // The state machine's action removes this source; return
                // Break so it is not removed twice.
                engine.borrow_mut().watch = None;
                dispatch(&engine, event);
                glib::ControlFlow::Break
            }
            None => glib::ControlFlow::Continue,
        }
    });
    let mut this = engine.borrow_mut();
    this.recording = Some(recording);
    this.target = Some((target, config));
    this.watch = Some(watch);
    None
}

/// Stop the recorder and recognise the audio, off the main loop.
fn transcribe(engine: &Shared, session: u64) {
    let (recording, target) = {
        let mut this = engine.borrow_mut();
        this.stop_watch();
        (this.recording.take(), this.target.take())
    };
    let weak = Rc::downgrade(engine);
    glib::MainContext::default().spawn_local(async move {
        let result = match (recording, target) {
            (Some(recording), Some((target, config))) => gio::spawn_blocking(move || {
                let audio = recording
                    .finish()
                    .map_err(|e| format!("could not read the recording: {e}"))?;
                let Some(audio) = audio else {
                    return Ok(String::new());
                };
                match target {
                    Target::Builtin(files) => local::transcribe(&files, &audio),
                    Target::Server(endpoint) => {
                        let request = Request {
                            model: &config.model,
                            language: &config.language,
                            audio: &audio,
                        };
                        tuna_dictation::client::transcribe(&endpoint, &request)
                            .map_err(|e| e.to_string())
                    }
                }
            })
            .await
            .unwrap_or_else(|_| Err("the transcription thread panicked".into())),
            _ => Err("nothing was recorded".into()),
        };
        if let Some(engine) = weak.upgrade() {
            dispatch(&engine, Event::Transcribed(session, result));
        }
    });
}

fn engine_call(engine: &Shared, method: &str, params: &glib::Variant) -> Option<glib::Variant> {
    match method {
        "ProcessKeyEvent" => {
            let (keyval, _keycode, state) = params.get::<(u32, u32, u32)>()?;
            let dictation = engine.borrow().machine.state();
            let handled = match wire::key(keyval, state, dictation) {
                Key::Toggle => {
                    dispatch(engine, Event::Toggle);
                    true
                }
                Key::Cancel => {
                    dispatch(engine, Event::Cancel);
                    true
                }
                Key::Swallow => true,
                Key::Pass => false,
            };
            return Some((handled,).to_variant());
        }
        "PropertyActivate" => {
            let (name, _state) = params.get::<(String, u32)>()?;
            match name.as_str() {
                wire::PROP_TOGGLE => dispatch(engine, Event::Toggle),
                wire::PROP_CANCEL => dispatch(engine, Event::Cancel),
                _ => {}
            }
        }
        "FocusIn" | "FocusInId" | "Enable" => {
            make_current(engine);
            if method != "Enable" {
                let client = params.get::<(String, String)>().map(|(_, client)| client);
                engine.borrow_mut().focused = client.as_deref() != Some(IBUS_FAKE_CLIENT);
            }
            engine.borrow().register_properties();
        }
        "FocusOut" | "FocusOutId" => {
            engine.borrow_mut().focused = false;
            dispatch(engine, Event::FocusOut);
        }
        "Disable" => {
            engine.borrow_mut().focused = false;
            dispatch(engine, Event::Disable);
        }
        // The client dropped the preedit; show where dictation is again.
        "Reset" => {
            let this = engine.borrow();
            if let Some(preedit) = this.machine.preedit() {
                this.preedit(preedit.text(), true);
            }
        }
        _ => {}
    }
    None
}

fn create_engine(
    bus: &gio::DBusConnection,
    session: Option<gio::DBusConnection>,
    id: u32,
) -> Result<String, glib::Error> {
    let path = format!("/org/freedesktop/IBus/Engine/TunaDictation/{id}");
    let node = gio::DBusNodeInfo::for_xml(ENGINE_XML)?;
    let engine: Shared = Rc::new(RefCell::new(Engine {
        bus: bus.clone(),
        session,
        restore: None,
        focused: false,
        path: path.clone(),
        machine: Machine::default(),
        registrations: vec![],
        recording: None,
        target: None,
        watch: None,
        error_generation: 0,
    }));
    let iface = node.lookup_interface(ENGINE_IFACE).expect("engine XML");
    let handler = engine.clone();
    let engine_id = bus
        .register_object(&path, &iface)
        .method_call(move |_, _, _, _, method, params, invocation| {
            let reply = engine_call(&handler, method, &params);
            invocation.return_value(reply.as_ref());
        })
        // FocusId on: FocusInId names the client, so IBus's own fake context
        // (ibusimpl.c, client "fake", focused whenever no field is) is told
        // apart from a text field. No surrounding text is wanted.
        .property(|_, _, _, _, name| (name == "FocusId").to_variant())
        .set_property(|_, _, _, _, _, _| true)
        .build()?;
    let iface = node.lookup_interface(SERVICE_IFACE).expect("service XML");
    let weak = Rc::downgrade(&engine);
    let service_id = bus
        .register_object(&path, &iface)
        .method_call(move |_, _, _, _, _method, _, invocation| {
            invocation.return_value(None);
            if let Some(engine) = weak.upgrade() {
                destroy(&engine);
            }
        })
        .build()?;
    engine.borrow_mut().registrations = vec![engine_id, service_id];
    make_current(&engine);
    // The registrations hold the engine (through the method handler) until
    // Destroy unregisters them.
    Ok(path)
}

fn destroy(engine: &Shared) {
    dispatch(engine, Event::Disable);
    let (bus, registrations) = {
        let mut this = engine.borrow_mut();
        this.stop_watch();
        (this.bus.clone(), std::mem::take(&mut this.registrations))
    };
    for id in registrations {
        let _ = bus.unregister_object(id);
    }
    debug(format!("destroyed {}", engine.borrow().path));
}

const FIELD_GRACE: Duration = Duration::from_millis(500);
const FIELD_POLL: Duration = Duration::from_millis(50);

fn focused_engine() -> Option<Shared> {
    CURRENT
        .with(|current| current.borrow().upgrade())
        .filter(|engine| engine.borrow().focused)
}

/// IBus makes an engine only for a focused context, so no engine with focus
/// within the grace period means there is no text field to type into.
fn toggle_from_shell(restore: String, invocation: gio::DBusMethodInvocation) {
    let started = Instant::now();
    let mut invocation = Some(invocation);
    glib::timeout_add_local(FIELD_POLL, move || {
        if let Some(engine) = focused_engine() {
            if !restore.is_empty() && engine.borrow().restore.is_none() {
                engine.borrow_mut().restore = Some(restore.clone());
            }
            dispatch(&engine, Event::Toggle);
            if let Some(invocation) = invocation.take() {
                invocation.return_value(None);
            }
        } else if started.elapsed() >= FIELD_GRACE {
            if let Some(invocation) = invocation.take() {
                invocation.return_error(gio::DBusError::Failed, "no text field has focus");
            }
        } else {
            return glib::ControlFlow::Continue;
        }
        glib::ControlFlow::Break
    });
}

/// `org.tuna.Dictation` on the session bus: how the shells' dictation key
/// reaches the engine IBus is running. Without it the engine still works
/// as an input source.
fn register_session_service() -> Option<gio::DBusConnection> {
    let session = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .map_err(|e| eprintln!("tuna-dictation-engine: no session bus: {e}"))
        .ok()?;
    let node = gio::DBusNodeInfo::for_xml(control::SESSION_XML).ok()?;
    let iface = node.lookup_interface(control::SESSION_IFACE)?;
    let registered = session
        .register_object(control::SESSION_PATH, &iface)
        .method_call(
            |_, _, _, _, _, params, invocation| match params.get::<(String,)>() {
                Some((restore,)) => toggle_from_shell(restore, invocation),
                None => invocation.return_error(
                    gio::DBusError::InvalidArgs,
                    "Toggle takes the engine to restore",
                ),
            },
        )
        .build();
    std::mem::forget(registered);
    session
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            Some(&(control::SESSION_NAME, 0u32).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .map_err(|e| eprintln!("tuna-dictation-engine: {}: {e}", control::SESSION_NAME))
        .ok()?;
    Some(session)
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let address = tuna_ibus::address().ok_or("no IBus bus (is ibus-daemon running?)")?;
    let bus = gio::DBusConnection::for_address_sync(
        &address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        gio::Cancellable::NONE,
    )?;
    bus.set_exit_on_close(false);

    let node = gio::DBusNodeInfo::for_xml(FACTORY_XML)?;
    let iface = node
        .lookup_interface("org.freedesktop.IBus.Factory")
        .expect("factory XML");
    let next_id = std::cell::Cell::new(0u32);
    let session = register_session_service();
    let _factory = bus
        .register_object(FACTORY_PATH, &iface)
        .method_call(move |bus, _, _, _, method, params, invocation| {
            let name = params.get::<(String,)>().map(|(name,)| name);
            match (method, name) {
                ("CreateEngine", Some(name)) if name == wire::ENGINE_NAME => {
                    next_id.set(next_id.get() + 1);
                    match create_engine(&bus, session.clone(), next_id.get()) {
                        Ok(path) => {
                            let path = glib::variant::ObjectPath::try_from(path)
                                .expect("engine paths are object paths");
                            invocation.return_value(Some(&(path,).to_variant()));
                        }
                        Err(e) => invocation.return_gerror(e),
                    }
                }
                _ => invocation.return_error(
                    gio::DBusError::InvalidArgs,
                    &format!("this factory creates only {}", wire::ENGINE_NAME),
                ),
            }
        })
        .build()?;

    // ibus-daemon waits for the component's name after starting `exec`.
    bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        Some(&(wire::COMPONENT_NAME, 0u32).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    )?;

    let main_loop = glib::MainLoop::new(None, false);
    let quit = main_loop.clone();
    bus.connect_closed(move |_, _, _| quit.quit());
    main_loop.run();
    Ok(())
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("tuna-dictation-engine {}", release_version());
        return;
    }
    if args.iter().any(|a| a == "--toggle") {
        if let Err(e) = control::run_toggle() {
            eprintln!("tuna-dictation-engine: {e}");
            std::process::exit(1);
        }
        return;
    }
    if let Err(e) = run() {
        eprintln!("tuna-dictation-engine: {e}");
        std::process::exit(1);
    }
}
