//! IBus's panel, which GNOME makes the shell's part: the candidates of an input method, and which
//! engine is in use. `tuna-ibus-bridge` starts the daemon and gives the text to the apps.
//!
//! What a panel does is the GTK shell's `ibus_panel`, and whom it trusts its [`ibus_daemon`].

use std::cell::{Cell, RefCell};
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gio::prelude::*;
use tuna_ibus::engines::parse_engines;
use tuna_ibus::ibus_properties::Token;
use tuna_ibus::text;

use crate::engine_menu::EngineRows;
use crate::ibus_daemon::{
    ACTIVATION_TIMEOUT, Activations, DIRECT_SENDER, Peer, Settled, answers, trusted_sender,
};
use crate::ibus_lookup::{
    NAME_FLAGS, PANEL_NAME, PANEL_PATH, Page, XML, ibus_installed, lookup_table,
};
use crate::ibus_properties::{Engine, Picked};
use crate::input_source_policy::{Engines, XKB_ENGINE};

const IBUS: &str = "org.freedesktop.IBus";
const IBUS_PATH: &str = "/org/freedesktop/IBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
/// How often to look for the bus where nothing says when it comes.
const RETRY: Duration = Duration::from_secs(2);
/// How long a text field has to get the keyboard back once the menu is closed.
const FIELD_COMES_BACK: Duration = Duration::from_millis(500);

/// What an input method shows next to the text.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidates {
    /// What is being typed, for apps that can't show it themselves.
    pub preedit: Option<String>,
    pub hint: Option<String>,
    pub page: Option<Page>,
    /// The text cursor among all monitors: x, y, width and height.
    pub cursor: (i32, i32, i32, i32),
}

/// What the daemon has said so far.
#[derive(Default)]
struct Popup {
    cursor: (i32, i32, i32, i32),
    preedit: (String, bool),
    hint: (String, bool),
    page: Option<Page>,
    table: bool,
}

impl Popup {
    /// Takes a call to the panel. False when it changes nothing here.
    fn take(&mut self, method: &str, args: &glib::Variant) -> bool {
        let shown = |i| args.child_value(i).get::<bool>().unwrap_or(false);
        let said = || text(&args.child_value(0)).unwrap_or_default();
        match method {
            "UpdatePreeditText" => self.preedit = (said(), shown(2)),
            "ShowPreeditText" => self.preedit.1 = true,
            "HidePreeditText" => self.preedit.1 = false,
            "UpdateAuxiliaryText" => self.hint = (said(), shown(1)),
            "ShowAuxiliaryText" => self.hint.1 = true,
            "HideAuxiliaryText" => self.hint.1 = false,
            "UpdateLookupTable" => {
                if let Some(table) = lookup_table(&args.child_value(0)) {
                    self.page = Some(table.page());
                }
                self.table = shown(1);
            }
            "ShowLookupTable" => self.table = true,
            "HideLookupTable" => self.table = false,
            "SetCursorLocation" => self.cursor = args.get().unwrap_or(self.cursor),
            // The text field lost the keyboard.
            "FocusOut" => {
                self.preedit.1 = false;
                self.hint.1 = false;
                self.table = false;
            }
            _ => return false,
        }
        true
    }

    fn candidates(&self) -> Option<Candidates> {
        let shown = |(text, on): &(String, bool)| on.then(|| text.clone());
        let candidates = Candidates {
            preedit: shown(&self.preedit),
            hint: shown(&self.hint),
            page: self.page.clone().filter(|_| self.table),
            cursor: self.cursor,
        };
        let any = self.preedit.1 || self.hint.1 || self.table;
        any.then_some(candidates)
    }
}

/// A connection to one daemon.
struct Bus {
    conn: gio::DBusConnection,
    /// `None`: this isn't the daemon it should be, which only gets to show candidates.
    peer: Option<Peer>,
    /// The daemon's own name. Calls go to it, never to the name anyone can take.
    owner: RefCell<Option<String>>,
    _names: RefCell<Option<gio::SignalSubscription>>,
    /// Says which engine the daemon uses.
    engine: RefCell<Option<gio::SignalSubscription>>,
}

pub struct Ibus {
    own: Weak<Ibus>,
    engines_changed: Box<dyn Fn(Option<Engines>)>,
    changed: Box<dyn Fn()>,
    bus: RefCell<Option<Rc<Bus>>>,
    connecting: Cell<bool>,
    /// The address changed while a connection was being made.
    missed: Cell<bool>,
    /// Says when a daemon starts.
    address: RefCell<Option<gio::FileMonitor>>,
    retry: Cell<bool>,
    popup: RefCell<Popup>,
    /// The engines to know about, and which question about them is the last one.
    wanted: RefCell<Vec<String>>,
    question: Cell<u64>,
    known: Cell<bool>,
    activations: RefCell<Activations>,
    /// What the input method in use offers in the menu.
    engine: Engine,
}

impl Ibus {
    /// `None` where IBus isn't installed. `engines_changed` gets the answer about every engine that
    /// was asked for, or `None` once the daemon is gone. Neither is called before this returns.
    pub fn start(
        engines_changed: impl Fn(Option<Engines>) + 'static,
        changed: impl Fn() + 'static,
    ) -> Option<Rc<Self>> {
        if !ibus_installed() {
            return None;
        }
        let ibus = Rc::new_cyclic(|own: &Weak<Self>| Self {
            own: own.clone(),
            engines_changed: Box::new(engines_changed),
            changed: Box::new(changed),
            bus: RefCell::default(),
            connecting: Cell::default(),
            missed: Cell::default(),
            address: RefCell::default(),
            retry: Cell::default(),
            popup: RefCell::default(),
            wanted: RefCell::default(),
            question: Cell::default(),
            known: Cell::default(),
            activations: RefCell::default(),
            engine: Engine::default(),
        });
        if std::env::var_os("IBUS_ADDRESS").is_none_or(|a| a.is_empty()) {
            ibus.watch_address();
        }
        ibus.connect();
        Some(ibus)
    }

    /// Watches the folder where IBus writes its address each time it starts.
    fn watch_address(&self) {
        let folder = match std::env::var_os("IBUS_ADDRESS_FILE") {
            Some(file) => PathBuf::from(file).parent().map(PathBuf::from),
            None => Some(glib::user_config_dir().join("ibus/bus")),
        };
        let Some(folder) = folder else { return };
        // As IBus makes it. Watching one that isn't there would be polling.
        let _ = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&folder);
        let monitor = gio::File::for_path(&folder)
            .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE);
        let monitor = match monitor {
            Ok(monitor) => monitor,
            Err(e) => return eprintln!("runa-tuna: IBus: {}: {e}", folder.display()),
        };
        let own = self.own.clone();
        monitor.connect_changed(move |_, _, _, event| {
            use gio::FileMonitorEvent as E;
            let written = matches!(
                event,
                E::Created | E::Changed | E::ChangesDoneHint | E::MovedIn | E::Renamed
            );
            if let Some(ibus) = own.upgrade().filter(|_| written) {
                ibus.missed.set(ibus.connecting.get());
                ibus.connect();
            }
        });
        *self.address.borrow_mut() = Some(monitor);
    }

    fn connect(&self) {
        if self.bus.borrow().is_some() || self.connecting.get() {
            return;
        }
        let Some(address) = tuna_ibus::address() else {
            return self.retry_later();
        };
        self.connecting.set(true);
        let own = self.own.clone();
        gio::DBusConnection::for_address(
            &address,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None,
            gio::Cancellable::NONE,
            move |result| {
                let Some(ibus) = own.upgrade() else { return };
                ibus.connecting.set(false);
                let missed = ibus.missed.replace(false);
                match result {
                    Ok(conn) => ibus.serve(conn),
                    Err(_) if missed => ibus.connect(),
                    // The address of a daemon that is gone.
                    Err(_) => ibus.retry_later(),
                }
            },
        );
    }

    fn retry_later(&self) {
        if self.address.borrow().is_some() || self.retry.replace(true) {
            return;
        }
        let own = self.own.clone();
        glib::timeout_add_local_once(RETRY, move || {
            if let Some(ibus) = own.upgrade() {
                ibus.retry.set(false);
                ibus.connect();
            }
        });
    }

    /// Becomes the panel on this bus.
    fn serve(&self, conn: gio::DBusConnection) {
        let node = gio::DBusNodeInfo::for_xml(XML).expect("the interface is well-formed");
        let info = node.lookup_interface(PANEL_NAME).expect("it is in there");
        let own = self.own.clone();
        let object = conn
            .register_object(PANEL_PATH, &info)
            .method_call(move |_, sender, _, _, method, args, invocation| {
                let Some(ibus) = own.upgrade() else {
                    let gone = "org.freedesktop.DBus.Error.Disconnected";
                    return invocation.return_dbus_error(gone, "The panel is gone");
                };
                match ibus.called(sender, method, &args) {
                    Ok(reply) => invocation.return_value(reply.as_ref()),
                    Err(e) => invocation.return_dbus_error(e, "Property call rejected"),
                }
            })
            .build();
        if let Err(e) = object {
            eprintln!("runa-tuna: IBus panel: {e}");
            return self.retry_later();
        }
        let peer = Peer::bind(&conn);
        if peer.is_none() {
            eprintln!("runa-tuna: IBus: this isn't the ibus-daemon of the PATH");
        }
        let bus = Rc::new(Bus {
            conn: conn.clone(),
            peer,
            owner: RefCell::default(),
            _names: RefCell::default(),
            engine: RefCell::default(),
        });
        self.bus.replace(Some(bus.clone()));
        let (own, on) = (self.own.clone(), Rc::downgrade(&bus));
        let names = conn.subscribe_to_signal(
            Some(DIRECT_SENDER),
            Some(DIRECT_SENDER),
            Some("NameOwnerChanged"),
            Some(DBUS_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let changed = signal.parameters.get::<(String, String, String)>();
                let (Some(ibus), Some(bus)) = (own.upgrade(), on.upgrade()) else {
                    return;
                };
                let Some((name, _, owner)) = changed.filter(|_| ibus.is(&bus)) else {
                    return;
                };
                match name.as_str() {
                    IBUS => {
                        ibus.forget(&bus);
                        if !owner.is_empty() {
                            ibus.find_daemon(&bus);
                        }
                    }
                    // What the daemon told since it gave us the name is kept.
                    PANEL_NAME if Some(owner.as_str()) == bus.conn.unique_name().as_deref() => {
                        ibus.owns();
                    }
                    PANEL_NAME => {
                        ibus.engine.owned.set(false);
                        ibus.engine.forget();
                        ibus.hide();
                        // Another panel had it for a while, and is gone.
                        if owner.is_empty() {
                            ibus.take_name(&bus);
                        }
                    }
                    _ => {}
                }
            },
        );
        bus._names.replace(Some(names));
        self.find_daemon(&bus);
        self.take_name(&bus);
        let own = self.own.clone();
        conn.connect_local("closed", false, move |_| {
            if let Some(ibus) = own.upgrade() {
                ibus.closed();
            }
            None
        });
        if conn.is_closed() {
            self.closed();
        }
    }

    /// Whether this is still the connection in use.
    fn is(&self, bus: &Rc<Bus>) -> bool {
        let current = self.bus.borrow();
        current.as_ref().is_some_and(|b| Rc::ptr_eq(b, bus))
    }

    fn take_name(&self, bus: &Rc<Bus>) {
        let (own, on) = (self.own.clone(), Rc::downgrade(bus));
        bus.conn.call(
            Some(DIRECT_SENDER),
            DBUS_PATH,
            DIRECT_SENDER,
            "RequestName",
            Some(&(PANEL_NAME, NAME_FLAGS).to_variant()),
            glib::VariantTy::new("(u)").ok(),
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
            move |reply| match reply.map(|r| r.child_value(0).get::<u32>()) {
                // It is ours, now or already.
                Ok(Some(1 | 4)) => {
                    eprintln!("runa-tuna: IBus panel: owns {PANEL_NAME} on the IBus bus");
                    if let (Some(ibus), Some(bus)) = (own.upgrade(), on.upgrade())
                        && ibus.is(&bus)
                    {
                        ibus.owns();
                    }
                }
                other => eprintln!("runa-tuna: IBus panel: {PANEL_NAME} not owned ({other:?})"),
            },
        );
    }

    fn find_daemon(&self, bus: &Rc<Bus>) {
        if bus.peer.is_none() {
            return;
        }
        let (own, on) = (self.own.clone(), Rc::downgrade(bus));
        bus.conn.call(
            Some(DIRECT_SENDER),
            DBUS_PATH,
            DIRECT_SENDER,
            "GetNameOwner",
            Some(&(IBUS,).to_variant()),
            glib::VariantTy::new("(s)").ok(),
            gio::DBusCallFlags::NONE,
            2000,
            gio::Cancellable::NONE,
            move |reply| {
                let (Some(ibus), Some(bus)) = (own.upgrade(), on.upgrade()) else {
                    return;
                };
                let owner = reply.ok().and_then(|v| v.get::<(String,)>());
                if let Some((owner,)) = owner.filter(|(o,)| !o.is_empty() && ibus.is(&bus)) {
                    bus.owner.replace(Some(owner));
                    ibus.watch_engine(&bus);
                    ibus.ask_engines();
                    ibus.ask_engine();
                }
            },
        );
    }

    /// One call to the panel.
    fn called(
        &self,
        sender: Option<&str>,
        method: &str,
        args: &glib::Variant,
    ) -> Result<Option<glib::Variant>, &'static str> {
        // What an input method says about itself and its text field is only taken from the daemon.
        let own = matches!(
            method,
            "RegisterProperties" | "UpdateProperty" | "FocusIn" | "FocusOut" | "DestroyContext"
        );
        let hides = method == "FocusOut" && sender == Some(DIRECT_SENDER);
        if own && !hides {
            let bus = self.bus.borrow();
            let bus = bus.as_ref().filter(|b| b.owner.borrow().is_some());
            if !trusted_sender(bus.and_then(|b| b.peer.as_ref()), sender) {
                return Err("org.freedesktop.DBus.Error.AccessDenied");
            }
        }
        let told = match own && !hides {
            true => self.engine.told(method, args),
            false => Ok(false),
        };
        if self.popup.borrow_mut().take(method, args) || told != Ok(false) {
            (self.changed)();
        }
        told?;
        if let Some(row) = self.engine.due() {
            self.activate(row);
        }
        // The emoji extension's keys, of which GNOME's panel takes none.
        Ok((method == "ProcessKeyEvent").then(|| (false,).to_variant()))
    }

    pub fn candidates(&self) -> Option<Candidates> {
        self.popup.borrow().candidates()
    }

    /// Tells the engine what was clicked.
    pub fn emit(&self, signal: &str, args: Option<glib::Variant>) {
        let bus = self.bus.borrow().clone();
        let Some(bus) = bus else { return };
        let sent = bus
            .conn
            .emit_signal(None, PANEL_PATH, PANEL_NAME, signal, args.as_ref());
        if let Err(e) = sent {
            eprintln!("runa-tuna: IBus panel: {signal}: {e}");
        }
    }

    /// Nothing composed before stays for after, on either side of the lock.
    pub fn lock(&self, locked: bool) {
        self.engine.locked.set(locked);
        self.engine.forget();
        self.hide();
        if !locked {
            self.tell_again();
        }
    }

    // What the input method offers in the menu.

    pub fn rows(&self) -> EngineRows {
        self.engine.rows()
    }

    /// A row of the menu was picked.
    pub fn pick(&self, token: &Token) {
        let bus = self.bus.borrow().clone();
        let known = bus
            .is_some_and(|b| b.owner.borrow().is_some() && b.peer.as_ref().is_some_and(Peer::live));
        if !known {
            return;
        }
        match self.engine.pick(token) {
            Picked::Tell(rows) => rows.into_iter().for_each(|row| self.activate(row)),
            Picked::Wait(turn) => {
                let own = self.own.clone();
                glib::timeout_add_local_once(FIELD_COMES_BACK, move || {
                    if let Some(ibus) = own.upgrade()
                        && let Some(row) = ibus.engine.overdue(turn)
                    {
                        ibus.activate(row);
                    }
                });
            }
        }
        (self.changed)();
    }

    fn activate(&self, row: (String, u32)) {
        self.emit("PropertyActivate", Some(row.to_variant()));
    }

    /// The panel's name is ours on this bus.
    fn owns(&self) {
        if !self.engine.owned.replace(true) {
            self.ask_engine();
            (self.changed)();
        }
    }

    /// Has the daemon tell of the text field and its rows once more, which it only does for a panel
    /// that is new: the name is taken again as soon as it is seen to be free.
    fn tell_again(&self) {
        let bus = self.bus.borrow().clone();
        let trusted =
            bus.filter(|b| b.owner.borrow().is_some() && b.peer.as_ref().is_some_and(Peer::live));
        let Some(bus) = trusted.filter(|_| self.engine.owned.get()) else {
            return;
        };
        bus.conn.call(
            Some(DIRECT_SENDER),
            DBUS_PATH,
            DIRECT_SENDER,
            "ReleaseName",
            Some(&(PANEL_NAME,).to_variant()),
            glib::VariantTy::new("(u)").ok(),
            gio::DBusCallFlags::NONE,
            2000,
            gio::Cancellable::NONE,
            |reply| {
                if let Err(e) = reply {
                    eprintln!("runa-tuna: IBus panel: {PANEL_NAME} not released: {e}");
                }
            },
        );
    }

    fn watch_engine(&self, bus: &Rc<Bus>) {
        let owner = bus.owner.borrow().clone();
        let (own, on) = (self.own.clone(), Rc::downgrade(bus));
        let watch = bus.conn.subscribe_to_signal(
            owner.as_deref(),
            Some(IBUS),
            Some("GlobalEngineChanged"),
            Some(IBUS_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let (Some(ibus), Some(bus)) = (own.upgrade(), on.upgrade()) else {
                    return;
                };
                let from = bus.owner.borrow().as_deref() == Some(signal.sender_name);
                if let Some((name,)) = signal.parameters.get::<(String,)>()
                    && from
                    && ibus.is(&bus)
                {
                    ibus.engine.changed(name);
                    (ibus.changed)();
                }
            },
        );
        bus.engine.replace(Some(watch));
    }

    /// Asks which engine and text field are in use, for the daemon only tells of changes.
    fn ask_engine(&self) {
        if self.engine.locked.get() {
            return;
        }
        let question = self.engine.ask();
        let own = self.own.clone();
        self.daemon("GlobalEngine", move |engine| {
            let ibus = own.upgrade();
            let Some(ibus) = ibus.filter(|i| i.engine.is(question, &engine)) else {
                return;
            };
            let own = ibus.own.clone();
            ibus.daemon("CurrentInputContext", move |context| {
                if let Some(ibus) = own.upgrade() {
                    ibus.engine.is_in(question, &context);
                    (ibus.changed)();
                }
            });
            (ibus.changed)();
        });
    }

    /// Reads a property of the daemon.
    fn daemon(&self, name: &str, done: impl FnOnce(glib::Variant) + 'static) {
        let args = (IBUS, name).to_variant();
        let interface = "org.freedesktop.DBus.Properties";
        self.call(interface, "Get", &args, "(v)", 2000, move |reply| {
            if let Ok(reply) = reply {
                done(reply);
            }
        });
    }

    pub fn hide(&self) {
        self.popup.take();
        (self.changed)();
    }

    /// The daemon is gone from this bus.
    fn forget(&self, bus: &Bus) {
        bus.owner.replace(None);
        bus.engine.replace(None);
        self.engine.forget();
        self.activations.borrow_mut().give_up();
        self.hide();
        // An answer to an older question is none any more.
        self.question.set(self.question.get().wrapping_add(1));
        self.tell_engines(None);
    }

    fn closed(&self) {
        let Some(bus) = self.bus.take() else { return };
        self.engine.owned.set(false);
        eprintln!("runa-tuna: IBus: its bus closed");
        self.forget(&bus);
        self.connect();
    }

    // Engines.

    fn tell_engines(&self, engines: Option<Engines>) {
        let known = engines.is_some();
        // That it is gone is only news after an answer.
        if self.known.replace(known) || known {
            (self.engines_changed)(engines);
        }
    }

    /// Asks about these engines, now and whenever another daemon comes.
    pub fn find_engines(&self, ids: Vec<String>) {
        self.wanted.replace(ids);
        self.ask_engines();
    }

    fn ask_engines(&self) {
        let question = self.question.get().wrapping_add(1);
        self.question.set(question);
        let ids = self.wanted.borrow().clone();
        if ids.is_empty() {
            return;
        }
        let args = (ids.clone(),).to_variant();
        let own = self.own.clone();
        self.call(IBUS, "GetEnginesByNames", &args, "(av)", -1, move |reply| {
            let ibus = own.upgrade().filter(|i| i.question.get() == question);
            let Some(ibus) = ibus else { return };
            let found = match reply {
                Ok(reply) => parse_engines(&reply.child_value(0)),
                Err(e) => return eprintln!("runa-tuna: IBus engines: {e}"),
            };
            let Some(found) = found else { return };
            let answer = answers(&ids, found);
            if answer.values().all(Option::is_some) {
                ibus.tell_engines(Some(answer));
            } else {
                ibus.ask_running_engines(question, answer);
            }
        });
    }

    /// Engines a program brought along itself aren't among the installed ones.
    fn ask_running_engines(&self, question: u64, mut answer: Engines) {
        let own = self.own.clone();
        let args = (IBUS, "ActiveEngines").to_variant();
        let interface = "org.freedesktop.DBus.Properties";
        self.call(interface, "Get", &args, "(v)", -1, move |reply| {
            let ibus = own.upgrade().filter(|i| i.question.get() == question);
            let Some(ibus) = ibus else { return };
            let found = reply
                .ok()
                .and_then(|v| v.child_value(0).as_variant())
                .and_then(|v| parse_engines(&v));
            match found {
                Some(found) => {
                    for engine in found {
                        if let Some(missing @ None) = answer.get_mut(&engine.name) {
                            *missing = Some(engine);
                        }
                    }
                }
                // Not told isn't unknown.
                None => answer.retain(|_, engine| engine.is_some()),
            }
            ibus.tell_engines(Some(answer));
        });
    }

    /// Makes this the engine of every text field. Without a daemon it does nothing: the sources ask
    /// again once there is one.
    pub fn set_engine(&self, engine: &str) {
        let id = self.activations.borrow_mut().begin(engine);
        let (own, name) = (self.own.clone(), engine.to_owned());
        let args = (engine,).to_variant();
        let time = ACTIVATION_TIMEOUT;
        let sent = self.call(IBUS, "SetGlobalEngine", &args, "()", time, move |reply| {
            let Some(ibus) = own.upgrade() else { return };
            let last = ibus.activations.borrow().sent == id;
            if let Err(e) = &reply
                && last
            {
                eprintln!("runa-tuna: IBus engine {name}: {e}");
            }
            let settled = ibus.activations.borrow_mut().reply(id, reply.is_ok());
            match settled {
                Settled::Done => {}
                Settled::FallBack => ibus.set_engine(XKB_ENGINE),
                Settled::Again(wanted) => ibus.set_engine(&wanted),
            }
            (ibus.changed)();
        });
        if !sent {
            self.activations.borrow_mut().give_up();
        }
    }

    /// Whether the engine asked for last is in use, or there is no daemon to use it.
    pub fn settled(&self) -> bool {
        self.activations.borrow().settled()
    }

    /// Calls the daemon, and passes on its answer while it is still the same one. False when there
    /// is none to call.
    fn call(
        &self,
        interface: &str,
        method: &str,
        args: &glib::Variant,
        reply: &str,
        timeout: i32,
        done: impl FnOnce(Result<glib::Variant, glib::Error>) + 'static,
    ) -> bool {
        let bus = self.bus.borrow().clone();
        let live = bus.filter(|b| b.peer.as_ref().is_some_and(Peer::live));
        let Some(bus) = live else { return false };
        let Some(owner) = bus.owner.borrow().clone() else {
            return false;
        };
        let (own, on, asked) = (self.own.clone(), Rc::downgrade(&bus), owner.clone());
        bus.conn.call(
            Some(&owner),
            IBUS_PATH,
            interface,
            method,
            Some(args),
            glib::VariantTy::new(reply).ok(),
            gio::DBusCallFlags::NONE,
            timeout,
            gio::Cancellable::NONE,
            move |reply| {
                let (Some(ibus), Some(bus)) = (own.upgrade(), on.upgrade()) else {
                    return;
                };
                if ibus.is(&bus) && bus.owner.borrow().as_ref() == Some(&asked) {
                    done(reply);
                }
            },
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str) -> glib::Variant {
        glib::Variant::from_variant(&tuna_ibus::text_variant(text))
    }

    #[test]
    fn candidates_come_and_go_as_the_daemon_says() {
        let mut popup = Popup::default();
        assert_eq!(popup.candidates(), None);
        assert!(popup.take("SetCursorLocation", &(10, 20, 1, 18).to_variant()));
        assert_eq!(
            popup.candidates(),
            None,
            "a cursor alone is nothing to show"
        );
        let args = glib::Variant::tuple_from_iter([said("ni"), true.to_variant()]);
        popup.take("UpdateAuxiliaryText", &args);
        let shown = popup.candidates().expect("there is something to read");
        assert_eq!(shown.hint.as_deref(), Some("ni"));
        assert_eq!((shown.preedit, shown.page), (None, None));
        assert_eq!(shown.cursor, (10, 20, 1, 18));
        popup.take("FocusOut", &().to_variant());
        assert_eq!(popup.candidates(), None);
        assert!(!popup.take("StartSetup", &().to_variant()));
    }

    #[test]
    fn only_the_daemon_may_speak_for_an_input_method() {
        let ibus = Rc::new_cyclic(|own: &Weak<Ibus>| Ibus {
            own: own.clone(),
            engines_changed: Box::new(|_| ()),
            changed: Box::new(|| ()),
            bus: RefCell::default(),
            connecting: Cell::default(),
            missed: Cell::default(),
            address: RefCell::default(),
            retry: Cell::default(),
            popup: RefCell::default(),
            wanted: RefCell::default(),
            question: Cell::default(),
            known: Cell::default(),
            activations: RefCell::default(),
            engine: Engine::default(),
        });
        let nothing = ().to_variant();
        let denied = Err("org.freedesktop.DBus.Error.AccessDenied");
        for method in [
            "RegisterProperties",
            "UpdateProperty",
            "FocusIn",
            "FocusOut",
            "DestroyContext",
        ] {
            assert_eq!(ibus.called(Some(":1.7"), method, &nothing), denied);
            assert_eq!(ibus.called(None, method, &nothing), denied);
        }
        // There is no daemon behind the name either.
        assert_eq!(
            ibus.called(Some(DIRECT_SENDER), "RegisterProperties", &nothing),
            denied
        );
        // Losing the keyboard always hides the candidates.
        assert_eq!(
            ibus.called(Some(DIRECT_SENDER), "FocusOut", &nothing),
            Ok(None)
        );
    }
}
