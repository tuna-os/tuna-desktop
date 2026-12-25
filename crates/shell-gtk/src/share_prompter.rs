//! The shell's end of `org.tuna.Shell.SharePrompter1` (ADR 0020, "The path to
//! the person"): `Confirm` and `Cancel` with their system-modal dialog. The
//! rules are `tuna_shell_host::share_prompt`; this serves them on the bus,
//! draws the dialog and tells the gate when the session is unlocked and active.
//! `ShowLink` and `Warn` are not implemented.
//!
//! Every member first checks its caller ([`may_call`]); anything unknown
//! refuses. Nothing exports an action that confirms, and the confirming button
//! ignores `clicked`, which assistive technology can emit: only a pointer,
//! touch or key press that began after the delay counts, dated by the event's
//! own time and not by when the shell got to it.

use std::cell::{Cell, RefCell};
use std::os::fd::AsFd;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gio::prelude::*;
use gtk::prelude::*;
use gtk4 as gtk;
use gtk4::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_host::share_prompt::{
    may_call, ConfirmDelay, ConfirmError, DialogContent, Line, Refusal, SharePromptGate, Values,
    CANCEL, DIALOG_TIMEOUT, SERVICE_NAME,
};

pub const BUS_NAME: &str = "org.tuna.Shell.SharePrompter";
pub const OBJECT_PATH: &str = "/org/tuna/Shell/SharePrompter";
const XML: &str = r#"<node><interface name="org.tuna.Shell.SharePrompter1">
  <method name="Confirm"><arg type="a{sv}" direction="in"/><arg type="b" direction="out"/></method>
  <method name="Cancel"/>
  <method name="ShowLink"><arg type="s" direction="in"/></method>
  <method name="Warn"><arg type="a{sv}" direction="in"/></method>
</interface></node>"#;

const ERROR_ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";
const ERROR_INVALID: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const ERROR_NOT_SUPPORTED: &str = "org.freedesktop.DBus.Error.NotSupported";
const ERROR_TOO_LARGE: &str = "org.freedesktop.DBus.Error.LimitsExceeded";
const ERROR_BUSY: &str = "org.tuna.Shell.SharePrompter1.Error.Busy";

const CARD_WIDTH: i32 = 480;
/// Kept free above and below the card.
const SCREEN_MARGIN: i32 = 48;

/// The reply to a call.
#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    /// `Confirm`'s answer.
    Answer(bool),
    Done,
    /// A D-Bus error name.
    Error(&'static str),
}

type Respond = Box<dyn FnOnce(Reply)>;
/// The person's answer: `true` for the confirming button.
type OnAnswer = Rc<dyn Fn(bool)>;

/// Where dialogs are drawn.
pub trait Surface {
    /// The dialog, not yet on screen. `None` if it cannot be shown in full.
    fn prepare(&self, content: &DialogContent, on_answer: OnAnswer) -> Option<Box<dyn Dialog>>;
}

/// A prepared dialog. Dropping it takes it off the screen.
pub trait Dialog {
    fn present(&self);
}

struct Pending {
    caller: String,
    serial: u64,
    respond: Respond,
    timer: glib::SourceId,
    _dialog: Box<dyn Dialog>,
}

pub struct Prompter {
    gate: RefCell<SharePromptGate>,
    surface: Box<dyn Surface>,
    pending: RefCell<Option<Pending>>,
    serial: Cell<u64>,
    /// The compositor's lock state, `None` while unknown.
    locked: Cell<Option<bool>>,
    /// logind's `Active` for this session; false while unknown.
    active: Cell<bool>,
    /// [`DIALOG_TIMEOUT`], shorter only in a test of its timer.
    timeout: Cell<Duration>,
}

impl Prompter {
    pub fn new(surface: Box<dyn Surface>) -> Rc<Self> {
        Rc::new(Self {
            gate: RefCell::default(),
            surface,
            pending: RefCell::default(),
            serial: Cell::new(0),
            locked: Cell::new(None),
            active: Cell::new(false),
            timeout: Cell::new(DIALOG_TIMEOUT),
        })
    }

    /// One call from `caller`; `allowed` is the outcome of its check.
    pub fn dispatch(
        self: &Rc<Self>,
        allowed: bool,
        caller: &str,
        method: &str,
        params: &glib::Variant,
        respond: Respond,
    ) {
        if !allowed {
            return respond(Reply::Error(ERROR_ACCESS_DENIED));
        }
        match method {
            "Confirm" => self.confirm(caller, params, respond),
            "Cancel" => {
                if self.gate.borrow_mut().cancel(caller, Instant::now()) {
                    self.finish(false);
                }
                respond(Reply::Done);
            }
            _ => respond(Reply::Error(ERROR_NOT_SUPPORTED)),
        }
    }

    fn confirm(self: &Rc<Self>, caller: &str, params: &glib::Variant, respond: Respond) {
        let Some(values) = values(params) else {
            return respond(Reply::Error(ERROR_INVALID));
        };
        let opened = self
            .gate
            .borrow_mut()
            .confirm(caller, &values, Instant::now());
        let content = match opened {
            Ok(content) => content,
            Err(ConfirmError::Invalid(_)) => return respond(Reply::Error(ERROR_INVALID)),
            Err(ConfirmError::Refused(Refusal::Busy)) => return respond(Reply::Error(ERROR_BUSY)),
            Err(ConfirmError::Refused(Refusal::Declined)) => return respond(Reply::Answer(false)),
        };
        let serial = self.serial.get() + 1;
        self.serial.set(serial);
        let weak = Rc::downgrade(self);
        let on_answer: OnAnswer = Rc::new(move |yes| {
            if let Some(me) = weak.upgrade() {
                me.answered(serial, yes);
            }
        });
        let Some(dialog) = self.surface.prepare(&content, on_answer) else {
            self.gate.borrow_mut().not_shown();
            return respond(Reply::Error(ERROR_TOO_LARGE));
        };
        dialog.present();
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(self.timeout.get(), move || {
            if let Some(me) = weak.upgrade() {
                me.timed_out(serial);
            }
        });
        *self.pending.borrow_mut() = Some(Pending {
            caller: caller.to_owned(),
            serial,
            respond,
            timer,
            _dialog: dialog,
        });
    }

    fn is_open(&self, serial: u64) -> bool {
        self.pending
            .borrow()
            .as_ref()
            .is_some_and(|p| p.serial == serial)
    }

    fn answered(&self, serial: u64, yes: bool) {
        if self.is_open(serial) {
            let confirmed = self.gate.borrow_mut().close(yes, Instant::now());
            self.finish(confirmed);
        }
    }

    fn timed_out(&self, serial: u64) {
        if self.is_open(serial) {
            self.gate.borrow_mut().close(false, Instant::now());
            // The source that called this is gone: nothing to remove.
            if let Some(pending) = self.pending.take() {
                (pending.respond)(Reply::Answer(false));
            }
        }
    }

    /// Takes the dialog down and replies; the gate has closed it already.
    fn finish(&self, confirmed: bool) {
        if let Some(pending) = self.pending.take() {
            pending.timer.remove();
            (pending.respond)(Reply::Answer(confirmed));
        }
    }

    /// `caller` left the bus.
    pub fn caller_left(&self, caller: &str) {
        let own = self
            .pending
            .borrow()
            .as_ref()
            .is_some_and(|p| p.caller == caller);
        self.gate.borrow_mut().caller_left(caller, Instant::now());
        if own {
            self.finish(false);
        }
    }

    pub fn sync_lock(&self, locked: Option<bool>) {
        self.locked.set(locked);
        self.sync_available();
    }

    pub fn set_active(&self, active: bool) {
        self.active.set(active);
        self.sync_available();
    }

    fn sync_available(&self) {
        let available = self.locked.get() == Some(false) && self.active.get();
        let closed = self
            .gate
            .borrow_mut()
            .set_available(available, Instant::now());
        if closed {
            self.finish(false);
        }
    }
}

/// `Confirm`'s `a{sv}`. A value of a type no key has becomes one the parser
/// refuses; a repeated key refuses the whole call.
fn values(params: &glib::Variant) -> Option<Values> {
    let dict = params.try_child_value(0)?;
    let mut values = Values::new();
    for entry in dict.iter() {
        let key = entry.child_value(0).get::<String>()?;
        let value = entry.child_value(1).as_variant()?;
        let value = if let Some(text) = value.get::<String>() {
            zbus::Variant::from(text)
        } else if let Some(flag) = value.get::<bool>() {
            zbus::Variant::from(flag)
        } else if let Some(number) = value.get::<i64>() {
            zbus::Variant::from(number)
        } else {
            zbus::Variant::from(0_u8)
        };
        if values.insert(key, value.try_into().ok()?).is_some() {
            return None;
        }
    }
    Some(values)
}

/// Now, on the clock of [`Instant`] and on that of input events.
type Now = (Instant, u32);

/// An event's time is in milliseconds of `CLOCK_MONOTONIC`, cut to 32 bits:
/// the compositor's DRM backend passes libinput's stamp on, and GLib reads the
/// same clock.
fn now() -> Now {
    (Instant::now(), (glib::monotonic_time() / 1000) as u32)
}

/// When an event stamped `time` happened. `None`, which confirms nothing, if
/// it has no time or one that is not in the last [`DIALOG_TIMEOUT`], as from
/// the future or another clock.
fn dated(time: u32, (now, now_ms): Now) -> Option<Instant> {
    let age = Duration::from_millis(now_ms.wrapping_sub(time).into());
    if time == gdk::CURRENT_TIME || age > DIALOG_TIMEOUT {
        return None;
    }
    now.checked_sub(age)
}

/// Since when a press on the confirming button has been down, and whether it
/// counts.
#[derive(Default)]
struct Press {
    delay: RefCell<ConfirmDelay>,
    /// The press that is down, and when it began if that is known.
    began: Cell<Option<Option<Instant>>>,
}

impl Press {
    fn shown(&self, shown_with_focus: bool, now: Instant) {
        self.delay
            .borrow_mut()
            .set_shown_with_focus(shown_with_focus, now);
        if !shown_with_focus {
            self.began.set(None);
        }
    }

    /// A press, or its repeat, which does not move when it began.
    fn begin(&self, at: Option<Instant>) {
        if self.began.get().is_none() {
            self.began.set(Some(at));
        }
    }

    /// Whether ending the press confirms.
    fn end(&self, on_button: bool) -> bool {
        self.began
            .take()
            .flatten()
            .is_some_and(|began| on_button && self.delay.borrow().accepts(began))
    }
}

/// Where a dialog's input gets its times.
struct Clock {
    now: Box<dyn Fn() -> Now>,
    /// The time of the key event being handled.
    key_time: Box<dyn Fn(&gtk::EventControllerKey) -> u32>,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            now: Box::new(now),
            key_time: Box::new(|keys| keys.current_event_time()),
        }
    }
}

/// The input of the confirming button.
struct Confirming {
    press: Press,
    clock: Clock,
    on_answer: OnAnswer,
    window: glib::WeakRef<gtk::Window>,
    button: glib::WeakRef<gtk::Button>,
}

impl Confirming {
    /// A pointer or touch event on the button. `position` is the event's, on
    /// the window's surface.
    fn pointer(
        &self,
        kind: gdk::EventType,
        primary: bool,
        time: u32,
        position: Option<(f64, f64)>,
    ) {
        match kind {
            gdk::EventType::ButtonPress | gdk::EventType::TouchBegin if primary => {
                self.press.begin(dated(time, (self.clock.now)()));
            }
            gdk::EventType::ButtonRelease | gdk::EventType::TouchEnd if primary => {
                let (Some(window), Some(button)) = (self.window.upgrade(), self.button.upgrade())
                else {
                    return;
                };
                if self.press.end(over(position, &button, &window)) {
                    (self.on_answer)(true);
                }
            }
            gdk::EventType::TouchCancel | gdk::EventType::GrabBroken => {
                self.press.end(false);
            }
            _ => {}
        }
    }

    fn focused(&self) -> bool {
        self.button.upgrade().is_some_and(|b| b.has_focus())
    }

    /// Return and Space on the focused button. Returns whether it was one.
    fn key_pressed(&self, key: gdk::Key, time: u32) -> bool {
        let ours = activates(key) && self.focused();
        if ours {
            self.press.begin(dated(time, (self.clock.now)()));
        }
        ours
    }

    fn key_released(&self, key: gdk::Key) {
        if activates(key) && self.press.end(self.focused()) {
            (self.on_answer)(true);
        }
    }
}

fn activates(key: gdk::Key) -> bool {
    [
        gdk::Key::Return,
        gdk::Key::KP_Enter,
        gdk::Key::ISO_Enter,
        gdk::Key::space,
    ]
    .contains(&key)
}

/// The dialog's widgets.
struct Card {
    root: gtk::Box,
    cancel: gtk::Button,
    confirm: gtk::Button,
}

fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class(class);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_max_width_chars(1);
    label.set_hexpand(true);
    label.set_xalign(0.0);
    label
}

fn card(content: &DialogContent) -> Card {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 18);
    root.set_property("accessible-role", gtk::AccessibleRole::AlertDialog);
    root.update_property(&[gtk::accessible::Property::Label(content.title)]);
    root.add_css_class("modal-dialog");
    root.set_halign(gtk::Align::Center);
    root.set_valign(gtk::Align::Center);
    root.set_size_request(CARD_WIDTH, -1);
    root.append(&label(content.title, "message-dialog-title"));
    let lines = gtk::Box::new(gtk::Orientation::Vertical, 6);
    for line in &content.lines {
        match line {
            Line::Field(name, value) => {
                let field = gtk::Box::new(gtk::Orientation::Vertical, 0);
                field.append(&label(name, "share-prompt-field"));
                field.append(&label(value, "message-dialog-description"));
                lines.append(&field);
            }
            Line::Text(text) => lines.append(&label(text, "message-dialog-description")),
        }
    }
    root.append(&lines);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    buttons.add_css_class("modal-dialog-button-box");
    buttons.set_homogeneous(true);
    let cancel = gtk::Button::with_label(CANCEL);
    let confirm = gtk::Button::with_label(content.confirm);
    for button in [&cancel, &confirm] {
        button.add_css_class("modal-dialog-button");
        buttons.append(button);
    }
    root.append(&buttons);
    Card {
        root,
        cancel,
        confirm,
    }
}

/// The height of the smallest monitor, as the compositor may pick any.
fn smallest_monitor_height() -> Option<i32> {
    let monitors = gdk::Display::default()?.monitors();
    (0..monitors.n_items())
        .filter_map(|i| monitors.item(i).and_downcast::<gdk::Monitor>())
        .map(|monitor| monitor.geometry().height())
        .min()
}

struct LayerDialogs {
    app: gtk::Application,
}

struct LayerDialog {
    window: gtk::Window,
    fade: crate::transient::ModalFade,
    cancel: gtk::Button,
}

impl LayerDialog {
    fn new(window: gtk::Window, card: &Card) -> Self {
        window.set_child(Some(&card.root));
        Self {
            fade: crate::transient::ModalFade::new(&window),
            cancel: card.cancel.clone(),
            window,
        }
    }
}

impl Dialog for LayerDialog {
    fn present(&self) {
        self.fade.present();
        self.cancel.grab_focus();
    }
}

impl Drop for LayerDialog {
    fn drop(&mut self) {
        self.window.destroy();
    }
}

/// Whether `position`, on the window's surface, is on `button`.
fn over(position: Option<(f64, f64)>, button: &gtk::Button, window: &gtk::Window) -> bool {
    let (Some((x, y)), Some(bounds)) = (position, button.compute_bounds(window)) else {
        return false;
    };
    let (dx, dy) = window.surface_transform();
    bounds.contains_point(&gtk::graphene::Point::new((x - dx) as f32, (y - dy) as f32))
}

/// Hooks `card`'s buttons and `window`'s keys and focus to `on_answer`.
fn connect(window: &gtk::Window, card: &Card, on_answer: OnAnswer, clock: Clock) {
    let confirming = Rc::new(Confirming {
        press: Press::default(),
        clock,
        on_answer: on_answer.clone(),
        window: window.downgrade(),
        button: card.confirm.downgrade(),
    });
    let sync: Rc<dyn Fn(&gtk::Window)> = {
        let confirming = confirming.clone();
        Rc::new(move |w: &gtk::Window| {
            let shown = w.is_mapped() && w.is_active();
            confirming.press.shown(shown, (confirming.clock.now)().0);
        })
    };
    window.connect_is_active_notify({
        let sync = sync.clone();
        move |w| sync(w)
    });
    window.connect_map({
        let sync = sync.clone();
        move |w| sync(w)
    });
    window.connect_unmap(move |w| sync(w));

    let answer = on_answer.clone();
    card.cancel.connect_clicked(move |_| answer(false));

    let pointer = gtk::EventControllerLegacy::new();
    pointer.set_propagation_phase(gtk::PropagationPhase::Capture);
    pointer.connect_event({
        let confirming = confirming.clone();
        move |_, event| {
            let primary = event
                .downcast_ref::<gdk::ButtonEvent>()
                .is_none_or(|e| e.button() == gdk::BUTTON_PRIMARY);
            confirming.pointer(event.event_type(), primary, event.time(), event.position());
            glib::Propagation::Proceed
        }
    });
    card.confirm.add_controller(pointer);

    let answer = on_answer.clone();
    window.connect_close_request(move |_| {
        answer(false);
        glib::Propagation::Stop
    });

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let confirming = confirming.clone();
        move |keys, key, _, _| {
            if key == gdk::Key::Escape {
                on_answer(false);
                return glib::Propagation::Stop;
            }
            if confirming.key_pressed(key, (confirming.clock.key_time)(keys)) {
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    });
    keys.connect_key_released(move |_, key, _, _| confirming.key_released(key));
    window.add_controller(keys);
}

/// Whether `card` is shown in full on a screen of `screen_height`: nothing may
/// be cut off or scroll out of view.
fn fits(card: &gtk::Box, screen_height: i32) -> bool {
    card.measure(gtk::Orientation::Vertical, CARD_WIDTH).1 <= screen_height - SCREEN_MARGIN
}

impl Surface for LayerDialogs {
    fn prepare(&self, content: &DialogContent, on_answer: OnAnswer) -> Option<Box<dyn Dialog>> {
        let window = gtk::Window::new();
        window.set_application(Some(&self.app));
        window.set_title(Some(content.title));
        window.add_css_class("tuna-end-session");
        window.add_css_class("tuna-share-prompt");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::SHARE_PROMPT_NAMESPACE));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        let card = card(content);
        let dialog = LayerDialog::new(window, &card);
        if !fits(&card.root, smallest_monitor_height()?) {
            return None;
        }
        connect(&dialog.window, &card, on_answer, Clock::default());
        Some(Box::new(dialog))
    }
}

/// Whether `sender` passes [`may_call`], with the facts from the bus. Any
/// error or missing fact refuses.
async fn caller_allowed(conn: &gio::DBusConnection, sender: &str) -> bool {
    const DBUS: &str = "org.freedesktop.DBus";
    const PATH: &str = "/org/freedesktop/DBus";
    let owner = conn
        .call_future(
            Some(DBUS),
            PATH,
            DBUS,
            "GetNameOwner",
            Some(&(SERVICE_NAME,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await
        .ok()
        .and_then(|reply| reply.get::<(String,)>());
    let Some((owner,)) = owner else { return false };
    let credentials = conn
        .call_with_unix_fd_list_future(
            Some(DBUS),
            PATH,
            DBUS,
            "GetConnectionCredentials",
            Some(&(sender,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            None::<&gio::UnixFDList>,
        )
        .await;
    let Ok((reply, Some(fds))) = credentials else {
        return false;
    };
    let facts = glib::VariantDict::new(Some(&reply.child_value(0)));
    let pid = facts
        .lookup_value("ProcessID", None)
        .and_then(|v| v.get::<u32>());
    let pidfd = facts
        .lookup_value("ProcessFD", None)
        .and_then(|v| v.get::<glib::variant::Handle>())
        .and_then(|handle| fds.get(handle.0).ok());
    may_call(
        sender,
        Some(&owner),
        pid,
        pidfd.as_ref().map(|fd| fd.as_fd()),
    )
}

fn send(invocation: gio::DBusMethodInvocation, reply: Reply) {
    match reply {
        Reply::Answer(yes) => invocation.return_value(Some(&(yes,).to_variant())),
        Reply::Done => invocation.return_value(None),
        Reply::Error(name) => invocation.return_dbus_error(name, "refused"),
    }
}

/// Registers the object on `conn` and owns [`BUS_NAME`], without allowing
/// replacement.
fn serve(prompter: &Rc<Prompter>, conn: &gio::DBusConnection) -> Result<(), glib::Error> {
    let info = gio::DBusNodeInfo::for_xml(XML)?
        .lookup_interface("org.tuna.Shell.SharePrompter1")
        .ok_or_else(|| glib::Error::new(gio::IOErrorEnum::Failed, "no interface"))?;
    let weak: Weak<Prompter> = Rc::downgrade(prompter);
    conn.register_object(OBJECT_PATH, &info)
        .method_call(move |conn, sender, _, _, method, params, invocation| {
            let (Some(prompter), Some(sender)) = (weak.upgrade(), sender) else {
                return send(invocation, Reply::Error(ERROR_ACCESS_DENIED));
            };
            let (sender, method) = (sender.to_owned(), method.to_owned());
            glib::spawn_future_local(async move {
                let allowed = caller_allowed(&conn, &sender).await;
                prompter.dispatch(
                    allowed,
                    &sender,
                    &method,
                    &params,
                    Box::new(move |reply| send(invocation, reply)),
                );
                // It may have left before the dialog opened: ask again.
                let present = conn
                    .call_future(
                        Some("org.freedesktop.DBus"),
                        "/org/freedesktop/DBus",
                        "org.freedesktop.DBus",
                        "NameHasOwner",
                        Some(&(sender.as_str(),).to_variant()),
                        None,
                        gio::DBusCallFlags::NONE,
                        -1,
                    )
                    .await
                    .ok()
                    .and_then(|reply| reply.get::<(bool,)>());
                if present != Some((true,)) {
                    prompter.caller_left(&sender);
                }
            });
        })
        .build()?;
    let weak = Rc::downgrade(prompter);
    let left = conn.subscribe_to_signal(
        Some("org.freedesktop.DBus"),
        Some("org.freedesktop.DBus"),
        Some("NameOwnerChanged"),
        Some("/org/freedesktop/DBus"),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            let Some(prompter) = weak.upgrade() else {
                return;
            };
            if let Some((name, _, new)) = signal.parameters.get::<(String, String, String)>() {
                if new.is_empty() {
                    prompter.caller_left(&name);
                }
            }
        },
    );
    // Kept for the life of the shell.
    std::mem::forget(left);
    crate::services::own_name(
        conn,
        BUS_NAME,
        gio::BusNameOwnerFlags::NONE,
        || {},
        || eprintln!("tuna-shell-gtk: share prompter: {BUS_NAME} is not ours"),
    );
    Ok(())
}

/// Whether logind, on the bus, says that the session is the active one.
fn session_active(logind: bool, active: Option<glib::Variant>) -> bool {
    logind && active.and_then(|v| v.get::<bool>()) == Some(true)
}

/// Follows logind's `Active` for this session into the gate.
async fn follow_session(prompter: Weak<Prompter>) -> Option<gio::DBusProxy> {
    const LOGIND: &str = "org.freedesktop.login1";
    let system = gio::bus_get_future(gio::BusType::System).await.ok()?;
    let id = crate::power::own_session_id(&system).await?;
    let path = system
        .call_future(
            Some(LOGIND),
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "GetSession",
            Some(&(id,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await
        .ok()?
        .try_child_value(0)?;
    let proxy = gio::DBusProxy::new_future(
        &system,
        gio::DBusProxyFlags::NONE,
        None,
        Some(LOGIND),
        path.str()?,
        "org.freedesktop.login1.Session",
    )
    .await
    .ok()?;
    let read = move |proxy: &gio::DBusProxy| {
        let active = session_active(
            proxy.name_owner().is_some(),
            proxy.cached_property("Active"),
        );
        if let Some(prompter) = prompter.upgrade() {
            prompter.set_active(active);
        }
    };
    read(&proxy);
    proxy.connect_local("g-properties-changed", false, {
        let read = read.clone();
        move |args| {
            if let Ok(proxy) = args[0].get::<gio::DBusProxy>() {
                read(&proxy);
            }
            None
        }
    });
    proxy.connect_notify_local(Some("g-name-owner"), move |proxy, _| read(proxy));
    Some(proxy)
}

/// Serves the prompter on GIO's shared session connection, whose unique name
/// the shell declares to the compositor. It stays unavailable until both the
/// lock state and the session's activity are known.
pub fn start(app: &gtk::Application) -> Rc<Prompter> {
    let prompter = Prompter::new(Box::new(LayerDialogs { app: app.clone() }));
    match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        Ok(conn) => {
            if let Err(e) = serve(&prompter, &conn) {
                eprintln!("tuna-shell-gtk: share prompter: {e}");
            }
        }
        Err(e) => eprintln!("tuna-shell-gtk: share prompter: no session bus: {e}"),
    }
    let weak = Rc::downgrade(&prompter);
    glib::spawn_future_local(async move {
        // The proxy lives as long as the shell, or its signals stop.
        if let Some(proxy) = follow_session(weak).await {
            std::mem::forget(proxy);
        }
    });
    prompter
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_shell_host::share_prompt::Request;
    use tuna_shell_host::share_prompt::CONFIRM_DELAY;

    const SERVICE: &str = ":1.7";

    /// What the stand-in surface was asked, and the open dialog's answer.
    #[derive(Default)]
    struct Seen {
        presented: Cell<u32>,
        open: Cell<u32>,
        answer: RefCell<Option<OnAnswer>>,
        too_big: Cell<bool>,
    }

    struct Fake(Rc<Seen>);
    struct FakeDialog(Rc<Seen>, Cell<bool>);

    impl Surface for Fake {
        fn prepare(&self, _: &DialogContent, on_answer: OnAnswer) -> Option<Box<dyn Dialog>> {
            if self.0.too_big.get() {
                return None;
            }
            *self.0.answer.borrow_mut() = Some(on_answer);
            Some(Box::new(FakeDialog(self.0.clone(), Cell::new(false))))
        }
    }

    impl Dialog for FakeDialog {
        fn present(&self) {
            self.1.set(true);
            self.0.presented.set(self.0.presented.get() + 1);
            self.0.open.set(self.0.open.get() + 1);
        }
    }

    impl Drop for FakeDialog {
        fn drop(&mut self) {
            if self.1.get() {
                self.0.open.set(self.0.open.get() - 1);
            }
        }
    }

    fn unlocked() -> (Rc<Prompter>, Rc<Seen>) {
        let seen = Rc::new(Seen::default());
        let prompter = Prompter::new(Box::new(Fake(seen.clone())));
        prompter.sync_lock(Some(false));
        prompter.set_active(true);
        (prompter, seen)
    }

    fn request() -> glib::Variant {
        let fields = glib::VariantDict::new(None);
        for (key, value) in [
            ("operation", "share"),
            ("recipient-kind", "public-link"),
            ("file-name", "plan.odt"),
            ("path", "work/plan.odt"),
            ("drive", "Nextcloud"),
            ("host", "cloud.example"),
            ("new-access", "view"),
        ] {
            fields.insert(key, value);
        }
        glib::Variant::tuple_from_iter([fields.end()])
    }

    type Replies = Rc<RefCell<Vec<Reply>>>;

    fn call(
        prompter: &Rc<Prompter>,
        allowed: bool,
        caller: &str,
        method: &str,
        params: &glib::Variant,
    ) -> Replies {
        let replies = Replies::default();
        let into = replies.clone();
        prompter.dispatch(
            allowed,
            caller,
            method,
            params,
            Box::new(move |reply| into.borrow_mut().push(reply)),
        );
        replies
    }

    fn confirm(prompter: &Rc<Prompter>) -> Replies {
        call(prompter, true, SERVICE, "Confirm", &request())
    }

    fn press(seen: &Seen, yes: bool) {
        let answer = seen.answer.borrow().clone().expect("a dialog");
        answer(yes);
    }

    #[test]
    fn share_prompter_refuses_a_caller_that_fails_the_check() {
        let _context = crate::test_dispatch_guard();
        let (prompter, seen) = unlocked();
        for method in ["Confirm", "Cancel", "ShowLink", "Warn"] {
            let replies = call(&prompter, false, SERVICE, method, &request());
            assert_eq!(*replies.borrow(), [Reply::Error(ERROR_ACCESS_DENIED)]);
        }
        assert_eq!(seen.presented.get(), 0, "no dialog");
    }

    #[test]
    fn share_prompter_does_not_implement_show_link_or_warn() {
        let _context = crate::test_dispatch_guard();
        let (prompter, seen) = unlocked();
        for method in ["ShowLink", "Warn"] {
            let replies = call(&prompter, true, SERVICE, method, &request());
            assert_eq!(*replies.borrow(), [Reply::Error(ERROR_NOT_SUPPORTED)]);
        }
        assert_eq!(seen.presented.get(), 0);
    }

    #[test]
    fn share_prompter_replies_to_each_way_of_closing() {
        let _context = crate::test_dispatch_guard();
        for way in ["yes", "no", "cancel", "left", "lock", "inactive", "timeout"] {
            let (prompter, seen) = unlocked();
            let replies = confirm(&prompter);
            assert!(replies.borrow().is_empty(), "waits for the person");
            assert_eq!(seen.open.get(), 1);
            match way {
                "yes" => press(&seen, true),
                "no" => press(&seen, false),
                "cancel" => {
                    let done = call(&prompter, true, SERVICE, "Cancel", &().to_variant());
                    assert_eq!(*done.borrow(), [Reply::Done]);
                }
                "left" => prompter.caller_left(SERVICE),
                "lock" => prompter.sync_lock(Some(true)),
                "inactive" => prompter.set_active(false),
                _ => prompter.timed_out(prompter.serial.get()),
            }
            assert_eq!(*replies.borrow(), [Reply::Answer(way == "yes")], "{way}");
            assert_eq!(seen.open.get(), 0, "{way}: the dialog is gone");
            // A late press changes nothing, and the pause has started.
            press(&seen, true);
            assert_eq!(replies.borrow().len(), 1, "{way}");
            prompter.sync_lock(Some(false));
            prompter.set_active(true);
            assert_eq!(*confirm(&prompter).borrow(), [Reply::Error(ERROR_BUSY)]);
        }
    }

    #[test]
    fn share_prompter_ignores_cancel_and_leaving_of_another_connection() {
        let _context = crate::test_dispatch_guard();
        let (prompter, seen) = unlocked();
        let replies = confirm(&prompter);
        let done = call(&prompter, true, ":1.8", "Cancel", &().to_variant());
        assert_eq!(*done.borrow(), [Reply::Done]);
        prompter.caller_left(":1.8");
        assert!(replies.borrow().is_empty());
        assert_eq!(seen.open.get(), 1);
        // A second request leaves the open dialog's answer alone.
        let first = seen.answer.borrow().clone().unwrap();
        assert_eq!(*confirm(&prompter).borrow(), [Reply::Error(ERROR_BUSY)]);
        first(true);
        assert_eq!(*replies.borrow(), [Reply::Answer(true)]);
    }

    #[test]
    fn share_prompter_shows_nothing_unless_unlocked_and_active() {
        let _context = crate::test_dispatch_guard();
        for (locked, active) in [(None, true), (Some(true), true), (Some(false), false)] {
            let seen = Rc::new(Seen::default());
            let prompter = Prompter::new(Box::new(Fake(seen.clone())));
            prompter.sync_lock(locked);
            prompter.set_active(active);
            assert_eq!(*confirm(&prompter).borrow(), [Reply::Answer(false)]);
            assert_eq!(seen.presented.get(), 0, "{locked:?} {active}");
        }
    }

    #[test]
    fn share_prompter_refuses_bad_and_oversized_requests_without_a_dialog() {
        let _context = crate::test_dispatch_guard();
        let (prompter, seen) = unlocked();
        let fields = glib::VariantDict::new(None);
        fields.insert("operation", 1_u32);
        let bad = glib::Variant::tuple_from_iter([fields.end()]);
        let replies = call(&prompter, true, SERVICE, "Confirm", &bad);
        assert_eq!(*replies.borrow(), [Reply::Error(ERROR_INVALID)]);
        seen.too_big.set(true);
        assert_eq!(
            *confirm(&prompter).borrow(),
            [Reply::Error(ERROR_TOO_LARGE)]
        );
        assert_eq!(seen.presented.get(), 0);
        seen.too_big.set(false);
        assert!(confirm(&prompter).borrow().is_empty(), "no pause");
        assert_eq!(seen.presented.get(), 1);
    }

    #[test]
    fn share_prompter_press_counts_only_if_it_began_after_the_delay() {
        let start = Instant::now();
        let after = start + CONFIRM_DELAY;
        let press = Press::default();
        press.shown(true, start);
        press.begin(Some(start + Duration::from_millis(500)));
        press.begin(Some(after));
        assert!(!press.end(true), "began too early, though repeated later");
        assert!(!press.end(true), "no press at all");
        press.begin(Some(after));
        assert!(!press.end(false), "released elsewhere");
        press.begin(Some(after));
        press.shown(false, after);
        press.shown(true, after);
        assert!(!press.end(true), "focus was lost");
        press.begin(None);
        press.begin(Some(after + CONFIRM_DELAY));
        assert!(!press.end(true), "it is not known when it began");
        press.begin(Some(after + CONFIRM_DELAY));
        assert!(press.end(true));
    }

    #[test]
    fn share_prompter_dates_a_press_by_its_event() {
        let now = Instant::now() + DIALOG_TIMEOUT * 2;
        let ago = |ms| now.checked_sub(Duration::from_millis(ms));
        assert_eq!(dated(5000, (now, 5000)), ago(0));
        assert_eq!(dated(5000, (now, 6600)), ago(1600), "handled late");
        assert_eq!(dated(u32::MAX - 99, (now, 100)), ago(200), "32 bits wrap");
        assert_eq!(dated(0, (now, 100)), None, "no time");
        assert_eq!(dated(101, (now, 100)), None, "from the future");
        assert_eq!(dated(1, (now, 1_000_000)), None, "another clock");

        // Pressed 200 ms after focus, handled after a 1.6 s stall.
        let press = Press::default();
        press.shown(true, ago(1600).unwrap());
        press.begin(dated(8600, (now, 10_000)));
        assert!(!press.end(true), "began before the delay ended");
    }

    #[test]
    fn share_prompter_counts_as_active_only_if_logind_says_so() {
        assert!(session_active(true, Some(true.to_variant())));
        assert!(!session_active(false, Some(true.to_variant())), "stale");
        assert!(!session_active(true, Some(false.to_variant())));
        assert!(!session_active(true, Some("yes".to_variant())));
        assert!(!session_active(true, None));
    }

    #[test]
    fn share_prompter_refuses_a_repeated_key_and_an_unknown_type() {
        let entry = |key: &str, value: glib::Variant| {
            glib::Variant::from_dict_entry(&key.to_variant(), &glib::Variant::from_variant(&value))
        };
        let params = |entries: &[glib::Variant]| {
            let ty = glib::VariantTy::new("{sv}").unwrap();
            glib::Variant::tuple_from_iter([glib::Variant::array_from_iter_with_type(ty, entries)])
        };
        let path = entry("path", "a".to_variant());
        assert!(values(&params(std::slice::from_ref(&path))).is_some());
        assert!(values(&params(&[path.clone(), path])).is_none());
        let odd = values(&params(&[entry("path", 1_u32.to_variant())])).unwrap();
        assert_eq!(odd["path"].downcast_ref::<u8>().ok(), Some(0));
    }

    fn no_display() -> bool {
        let elsewhere = gtk::is_initialized() && !gtk::is_initialized_main_thread();
        if !elsewhere && gtk::init().is_ok() {
            return false;
        }
        assert!(
            std::env::var_os("TUNA_REQUIRE_DISPLAY").is_none(),
            "a display is required: run under xvfb-run with GDK_BACKEND=x11"
        );
        eprintln!("share prompter widget test: no display, skipped");
        true
    }

    fn texts(widget: &gtk::Widget, into: &mut Vec<String>) {
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            assert!(!label.uses_markup());
            assert_eq!(label.ellipsize(), gtk::pango::EllipsizeMode::None);
            into.push(label.text().to_string());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            texts(&widget, into);
            child = widget.next_sibling();
        }
    }

    /// Runs the default main context until `done`, for at most 10 seconds.
    fn wait_until(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "never: {what}");
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn shows_the_content() {
        let values = values(&request()).unwrap();
        let content = Request::parse(&values).unwrap().content();
        let card = card(&content);
        let mut shown = Vec::new();
        texts(card.root.upcast_ref(), &mut shown);
        assert_eq!(shown.first().map(String::as_str), Some(content.title));
        for line in &content.lines {
            match line {
                Line::Field(name, value) => {
                    assert!(shown.iter().any(|t| t == name), "{name}");
                    assert!(shown.contains(value), "{value}");
                }
                Line::Text(text) => assert!(shown.iter().any(|t| t == text), "{text}"),
            }
        }
        assert_eq!(card.cancel.label().as_deref(), Some(CANCEL));
        assert_eq!(card.confirm.label().as_deref(), Some(content.confirm));
        assert!(card.confirm.action_name().is_none());
    }

    fn refuses_what_does_not_fit() {
        let card_for = |id: &str| {
            let fields = glib::VariantDict::new(None);
            for (key, value) in [
                ("operation", "share"),
                ("recipient-kind", "person"),
                ("recipient-name", "Ada"),
                ("recipient-id", id),
                ("file-name", "plan.odt"),
                ("path", "work/plan.odt"),
                ("drive", "Nextcloud"),
                ("host", "cloud.example"),
                ("new-access", "view"),
            ] {
                fields.insert(key, value);
            }
            let params = glib::Variant::tuple_from_iter([fields.end()]);
            let content = Request::parse(&values(&params).unwrap()).unwrap().content();
            card(&content).root
        };
        let ordinary = card_for("ada");
        assert!(fits(&ordinary, 768));
        assert!(!fits(&card_for(&"w".repeat(1024)), 768), "a very long id");
        let height = ordinary.measure(gtk::Orientation::Vertical, CARD_WIDTH).1;
        assert!(fits(&ordinary, height + SCREEN_MARGIN));
        assert!(!fits(&ordinary, height + SCREEN_MARGIN - 1), "the margin");
    }

    fn focuses_cancel() {
        let content = Request::parse(&values(&request()).unwrap())
            .unwrap()
            .content();
        let card = card(&content);
        let dialog = LayerDialog::new(gtk::Window::new(), &card);
        // GTK would pick the first button by itself.
        GtkWindowExt::set_focus(&dialog.window, Some(&card.confirm));
        dialog.present();
        assert_eq!(
            GtkWindowExt::focus(&dialog.window),
            Some(card.cancel.clone().upcast())
        );
    }

    const NONE: [bool; 0] = [];

    /// A dialog's widgets, connected as on screen, with a clock and event
    /// times that the test sets.
    struct Connected {
        window: gtk::Window,
        card: Card,
        answers: Rc<RefCell<Vec<bool>>>,
        /// Milliseconds since the test began.
        ms: Rc<Cell<u64>>,
        key_time: Rc<Cell<u32>>,
    }

    /// The event clock at the test's start: it wraps during the test.
    const EVENT_START: u32 = u32::MAX - 500;

    fn stamp(ms: u64) -> u32 {
        EVENT_START.wrapping_add(u32::try_from(ms).unwrap())
    }

    impl Connected {
        fn new() -> Self {
            let content = Request::parse(&values(&request()).unwrap())
                .unwrap()
                .content();
            let card = card(&content);
            let window = gtk::Window::new();
            window.set_child(Some(&card.root));
            let answers = Rc::new(RefCell::new(Vec::new()));
            let ms = Rc::new(Cell::new(0));
            let key_time = Rc::new(Cell::new(0));
            let start = Instant::now();
            let clock = Clock {
                now: Box::new({
                    let ms = ms.clone();
                    move || (start + Duration::from_millis(ms.get()), stamp(ms.get()))
                }),
                key_time: Box::new({
                    let key_time = key_time.clone();
                    move |_| key_time.get()
                }),
            };
            let into = answers.clone();
            let on_answer: OnAnswer = Rc::new(move |yes| into.borrow_mut().push(yes));
            connect(&window, &card, on_answer, clock);
            Self {
                window,
                card,
                answers,
                ms,
                key_time,
            }
        }

        fn keys(&self) -> gtk::EventControllerKey {
            let all = self.window.observe_controllers();
            (0..all.n_items())
                .filter_map(|i| all.item(i).and_downcast::<gtk::EventControllerKey>())
                .find(|keys| keys.propagation_phase() == gtk::PropagationPhase::Capture)
                .expect("the dialog's keys")
        }

        fn key_down(&self, key: gdk::Key, at: u64) -> bool {
            use gtk::glib::translate::IntoGlib;
            self.key_time.set(stamp(at));
            self.keys().emit_by_name::<bool>(
                "key-pressed",
                &[&key.into_glib(), &0u32, &gdk::ModifierType::empty()],
            )
        }

        fn key_up(&self, key: gdk::Key) {
            use gtk::glib::translate::IntoGlib;
            self.keys().emit_by_name::<()>(
                "key-released",
                &[&key.into_glib(), &0u32, &gdk::ModifierType::empty()],
            );
        }

        /// Return pressed at `at` and handled at `handled`: the answers.
        fn typed(&self, at: u64, handled: u64) -> Vec<bool> {
            self.ms.set(handled);
            self.key_down(gdk::Key::Return, at);
            self.key_up(gdk::Key::Return);
            self.answers.take()
        }

        /// Presents the window at `at` with the confirming button focused.
        fn show(&self, at: u64) {
            self.ms.set(at);
            self.window.present();
            wait_until("the window is active", || self.window.is_active());
            assert!(self.card.confirm.grab_focus());
        }
    }

    impl Drop for Connected {
        fn drop(&mut self) {
            self.window.destroy();
        }
    }

    fn only_cancels_without_a_press() {
        let dialog = Connected::new();
        dialog.card.confirm.emit_clicked();
        dialog.card.confirm.activate();
        assert!(dialog.answers.borrow().is_empty(), "only a press confirms");
        dialog.card.cancel.emit_clicked();
        dialog.show(0);
        assert!(dialog.key_down(gdk::Key::Escape, 0), "handled");
        dialog.window.close();
        assert_eq!(*dialog.answers.borrow(), [false, false, false]);
    }

    fn takes_a_key_press_only_after_the_delay() {
        let dialog = Connected::new();
        assert_eq!(dialog.typed(5000, 5000), NONE, "not on screen");
        dialog.show(10_000);
        assert_eq!(dialog.typed(10_999, 10_999), NONE, "within the delay");
        assert_eq!(dialog.typed(10_200, 11_800), NONE, "handled after a stall");
        assert_eq!(dialog.typed(11_900, 11_800), NONE, "an implausible time");
        assert_eq!(dialog.typed(11_000, 11_800), [true]);
        for key in [gdk::Key::KP_Enter, gdk::Key::ISO_Enter, gdk::Key::space] {
            assert!(dialog.key_down(key, 11_800));
            dialog.key_up(key);
            assert_eq!(dialog.answers.take(), [true]);
        }
        // A repeat does not move the start of a press.
        dialog.ms.set(10_500);
        dialog.key_down(gdk::Key::Return, 10_500);
        dialog.ms.set(11_800);
        dialog.key_down(gdk::Key::Return, 11_800);
        dialog.key_up(gdk::Key::Return);
        assert_eq!(dialog.answers.take(), NONE, "held since before");
        // Released after the focus moved to Cancel.
        dialog.key_down(gdk::Key::Return, 11_800);
        assert!(dialog.card.cancel.grab_focus());
        dialog.key_up(gdk::Key::Return);
        assert!(!dialog.key_down(gdk::Key::Return, 11_800), "Cancel's own");
        assert_eq!(dialog.answers.take(), NONE);

        // Losing the window starts the delay again.
        dialog.window.set_visible(false);
        wait_until("the window is unmapped", || !dialog.window.is_mapped());
        assert_eq!(dialog.typed(12_000, 12_000), NONE, "hidden");
        dialog.show(20_000);
        assert_eq!(dialog.typed(20_999, 20_999), NONE, "starts again");
        assert_eq!(dialog.typed(21_000, 21_000), [true]);
    }

    fn takes_a_pointer_press_only_on_the_button_after_the_delay() {
        use gdk::EventType::{ButtonPress, ButtonRelease, GrabBroken, TouchBegin};
        use gdk::EventType::{TouchCancel, TouchEnd};
        let dialog = Connected::new();
        dialog.show(0);
        let button = &dialog.card.confirm;
        wait_until("the button is laid out", || button.width() > 0);
        let bounds = button.compute_bounds(&dialog.window).unwrap();
        let (dx, dy) = dialog.window.surface_transform();
        let (x, y) = (
            f64::from(bounds.x() + bounds.width() / 2.0) + dx,
            f64::from(bounds.y() + bounds.height() / 2.0) + dy,
        );
        let (on, off) = (Some((x, y)), Some((x, y + 1000.0)));
        // The controller only takes these arguments off a real event.
        let confirming = Confirming {
            press: Press::default(),
            clock: Clock {
                now: Box::new(|| (Instant::now(), stamp(5000))),
                key_time: Box::new(|_| 0),
            },
            on_answer: Rc::new({
                let answers = dialog.answers.clone();
                move |yes| answers.borrow_mut().push(yes)
            }),
            window: dialog.window.downgrade(),
            button: button.downgrade(),
        };
        confirming.press.shown(
            true,
            Instant::now().checked_sub(Duration::from_secs(3)).unwrap(),
        );
        let click = |down, up, primary, time, position| {
            confirming.pointer(down, primary, time, on);
            confirming.pointer(up, primary, stamp(5000), position);
            dialog.answers.take()
        };
        let now = stamp(5000);
        assert_eq!(click(ButtonPress, ButtonRelease, true, now, on), [true]);
        assert_eq!(click(TouchBegin, TouchEnd, true, now, on), [true]);
        assert_eq!(click(ButtonPress, ButtonRelease, true, now, off), NONE);
        assert_eq!(click(ButtonPress, ButtonRelease, true, now, None), NONE);
        assert_eq!(click(ButtonPress, ButtonRelease, false, now, on), NONE);
        assert_eq!(click(ButtonPress, ButtonRelease, true, 0, on), NONE);
        // Within the delay, though handled long after it.
        assert_eq!(
            click(ButtonPress, ButtonRelease, true, stamp(2500), on),
            NONE
        );
        for broken in [TouchCancel, GrabBroken] {
            confirming.pointer(TouchBegin, true, now, on);
            confirming.pointer(broken, true, now, on);
            confirming.pointer(TouchEnd, true, now, on);
            assert_eq!(dialog.answers.take(), NONE, "{broken:?}");
        }
    }

    fn times_out_by_itself() {
        let (prompter, seen) = unlocked();
        assert_eq!(prompter.timeout.get(), DIALOG_TIMEOUT);
        prompter.timeout.set(Duration::from_millis(10));
        let replies = confirm(&prompter);
        wait_until("the timeout", || !replies.borrow().is_empty());
        assert_eq!(*replies.borrow(), [Reply::Answer(false)]);
        assert_eq!(seen.open.get(), 0);
    }

    // One test: GTK may only be used from the thread that initialized it.
    // Ignored like every widget test in this crate: gtk::init() takes the
    // default main context for good. ci.yml runs it alone under xvfb.
    #[test]
    #[ignore = "initializes GTK; run alone under xvfb (ci.yml)"]
    fn share_prompter_dialog_on_real_widgets() {
        if no_display() {
            return;
        }
        shows_the_content();
        refuses_what_does_not_fit();
        focuses_cancel();
        only_cancels_without_a_press();
        takes_a_key_press_only_after_the_delay();
        takes_a_pointer_press_only_on_the_button_after_the_delay();
        times_out_by_itself();
        println!("SHARE-PROMPT-DIALOG ran");
    }
}
