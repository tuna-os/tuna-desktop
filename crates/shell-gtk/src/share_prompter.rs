//! The shell's end of `org.tuna.Shell.SharePrompter1` (ADR 0020, "The path to
//! the person"): `Confirm` and `Cancel` with their system-modal dialog. The
//! rules are `tuna_shell_host::share_prompt`; this serves them on the bus,
//! draws the dialog and tells the gate when the session is unlocked and active.
//! `ShowLink` and `Warn` are not implemented.
//!
//! Every member first checks its caller ([`may_call`]); anything unknown
//! refuses. Nothing exports an action that confirms, and the confirming button
//! ignores `clicked`, which assistive technology can emit: only a pointer,
//! touch or key press that began after the delay counts.

use std::cell::{Cell, RefCell};
use std::os::fd::AsFd;
use std::rc::{Rc, Weak};
use std::time::Instant;

use gio::prelude::*;
use gtk::prelude::*;
use gtk4 as gtk;
use gtk4::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_host::share_prompt::{
    may_call, ConfirmDelay, ConfirmError, DialogContent, Line, Refusal, Request, SharePromptGate,
    Values, CANCEL, DIALOG_TIMEOUT, SERVICE_NAME,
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
        let Ok(request) = Request::parse(&values) else {
            return respond(Reply::Error(ERROR_INVALID));
        };
        let serial = self.serial.get() + 1;
        self.serial.set(serial);
        let weak = Rc::downgrade(self);
        let on_answer: OnAnswer = Rc::new(move |yes| {
            if let Some(me) = weak.upgrade() {
                me.answered(serial, yes);
            }
        });
        // Before the gate opens: a dialog that does not fit is never open.
        let Some(dialog) = self.surface.prepare(&request.content(), on_answer) else {
            return respond(Reply::Error(ERROR_TOO_LARGE));
        };
        let opened = self
            .gate
            .borrow_mut()
            .confirm(caller, &values, Instant::now());
        match opened {
            Ok(_) => {}
            Err(ConfirmError::Invalid(_)) => return respond(Reply::Error(ERROR_INVALID)),
            Err(ConfirmError::Refused(Refusal::Busy)) => return respond(Reply::Error(ERROR_BUSY)),
            Err(ConfirmError::Refused(Refusal::Declined)) => return respond(Reply::Answer(false)),
        }
        dialog.present();
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(DIALOG_TIMEOUT, move || {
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

/// Since when a press on the confirming button has been down, and whether it
/// counts.
#[derive(Default)]
struct Press {
    delay: RefCell<ConfirmDelay>,
    began: Cell<Option<Instant>>,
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

    fn begin(&self, now: Instant) {
        if self.began.get().is_none() {
            self.began.set(Some(now));
        }
    }

    /// Whether ending the press confirms.
    fn end(&self, on_button: bool) -> bool {
        self.began
            .take()
            .is_some_and(|began| on_button && self.delay.borrow().accepts(began))
    }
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

/// Whether `event` ended over `button`.
fn over(event: &gdk::Event, button: &gtk::Button, window: &gtk::Window) -> bool {
    let (Some((x, y)), Some(bounds)) = (event.position(), button.compute_bounds(window)) else {
        return false;
    };
    let (dx, dy) = window.surface_transform();
    bounds.contains_point(&gtk::graphene::Point::new((x - dx) as f32, (y - dy) as f32))
}

/// Hooks `card`'s buttons and `window`'s keys and focus to `on_answer`.
fn connect(window: &gtk::Window, card: &Card, on_answer: OnAnswer) {
    let press = Rc::new(Press::default());
    let sync: Rc<dyn Fn(&gtk::Window)> = {
        let press = press.clone();
        Rc::new(move |w: &gtk::Window| press.shown(w.is_mapped() && w.is_active(), Instant::now()))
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
        let (press, answer, weak) = (press.clone(), on_answer.clone(), window.downgrade());
        let button = card.confirm.downgrade();
        move |_, event| {
            let primary = event
                .downcast_ref::<gdk::ButtonEvent>()
                .is_none_or(|e| e.button() == gdk::BUTTON_PRIMARY);
            match event.event_type() {
                gdk::EventType::ButtonPress | gdk::EventType::TouchBegin if primary => {
                    press.begin(Instant::now());
                }
                gdk::EventType::ButtonRelease | gdk::EventType::TouchEnd if primary => {
                    let (Some(window), Some(button)) = (weak.upgrade(), button.upgrade()) else {
                        return glib::Propagation::Proceed;
                    };
                    if press.end(over(event, &button, &window)) {
                        answer(true);
                    }
                }
                gdk::EventType::TouchCancel | gdk::EventType::GrabBroken => {
                    press.end(false);
                }
                _ => {}
            }
            glib::Propagation::Proceed
        }
    });
    card.confirm.add_controller(pointer);

    let activates = |key| {
        [
            gdk::Key::Return,
            gdk::Key::KP_Enter,
            gdk::Key::ISO_Enter,
            gdk::Key::space,
        ]
        .contains(&key)
    };
    let answer = on_answer.clone();
    window.connect_close_request(move |_| {
        answer(false);
        glib::Propagation::Stop
    });

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let (press, answer) = (press.clone(), on_answer.clone());
        let button = card.confirm.downgrade();
        move |_, key, _, _| {
            if key == gdk::Key::Escape {
                answer(false);
                return glib::Propagation::Stop;
            }
            if activates(key) && button.upgrade().is_some_and(|b| b.has_focus()) {
                press.begin(Instant::now());
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    });
    keys.connect_key_released({
        let button = card.confirm.downgrade();
        move |_, key, _, _| {
            if activates(key) && press.end(button.upgrade().is_some_and(|b| b.has_focus())) {
                on_answer(true);
            }
        }
    });
    window.add_controller(keys);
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
        window.set_child(Some(&card.root));
        let dialog = LayerDialog {
            fade: crate::transient::ModalFade::new(&window),
            cancel: card.cancel.clone(),
            window,
        };
        // Nothing may be cut off or scroll out of view.
        let height = card.root.measure(gtk::Orientation::Vertical, CARD_WIDTH).1;
        let room = smallest_monitor_height()? - SCREEN_MARGIN;
        if height > room {
            return None;
        }
        connect(&dialog.window, &card, on_answer);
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
        let active = proxy.name_owner().is_some()
            && proxy
                .cached_property("Active")
                .and_then(|v| v.get::<bool>())
                == Some(true);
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
    use std::time::Duration;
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
        let (prompter, seen) = unlocked();
        for method in ["Confirm", "Cancel", "ShowLink", "Warn"] {
            let replies = call(&prompter, false, SERVICE, method, &request());
            assert_eq!(*replies.borrow(), [Reply::Error(ERROR_ACCESS_DENIED)]);
        }
        assert_eq!(seen.presented.get(), 0, "no dialog");
    }

    #[test]
    fn share_prompter_does_not_implement_show_link_or_warn() {
        let (prompter, seen) = unlocked();
        for method in ["ShowLink", "Warn"] {
            let replies = call(&prompter, true, SERVICE, method, &request());
            assert_eq!(*replies.borrow(), [Reply::Error(ERROR_NOT_SUPPORTED)]);
        }
        assert_eq!(seen.presented.get(), 0);
    }

    #[test]
    fn share_prompter_replies_to_each_way_of_closing() {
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
    }

    #[test]
    fn share_prompter_press_counts_only_if_it_began_after_the_delay() {
        let start = Instant::now();
        let after = start + CONFIRM_DELAY;
        let press = Press::default();
        press.shown(true, start);
        press.begin(start + Duration::from_millis(500));
        press.begin(after);
        assert!(!press.end(true), "began too early, though repeated later");
        assert!(!press.end(true), "no press at all");
        press.begin(after);
        assert!(!press.end(false), "released elsewhere");
        press.begin(after);
        press.shown(false, after);
        press.shown(true, after);
        assert!(!press.end(true), "focus was lost");
        press.begin(after + CONFIRM_DELAY);
        assert!(press.end(true));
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

    #[test]
    fn share_prompter_dialog_shows_the_content_and_ignores_activation() {
        if no_display() {
            return;
        }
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

        let window = gtk::Window::new();
        window.set_child(Some(&card.root));
        let answers = Rc::new(RefCell::new(Vec::new()));
        let into = answers.clone();
        connect(
            &window,
            &card,
            Rc::new(move |yes| into.borrow_mut().push(yes)),
        );
        card.confirm.emit_clicked();
        card.confirm.activate();
        assert!(answers.borrow().is_empty(), "only a press confirms");
        card.cancel.emit_clicked();
        window.present();
        window.close();
        assert_eq!(*answers.borrow(), [false, false]);
        window.destroy();
    }
}
