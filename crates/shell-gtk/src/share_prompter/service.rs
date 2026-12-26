//! The shell's end of `org.tuna.Shell.SharePrompter1` (ADR 0020, "The path to
//! the person") without a toolkit: `Confirm` and `Cancel` with their
//! system-modal dialog, `ShowLink` with the offer to copy a new public link and
//! `Warn` with the warning. The rules are `tuna_shell_host::share_prompt`; this
//! serves them on the bus and tells the gate when the session is unlocked and
//! active. The shell draws them ([`Surface`]) and judges what presses the
//! confirming button. One is on screen at a time: a `Confirm` dialog, else the
//! offer, else the oldest warning. None is drawn while the session is not
//! available.
//!
//! Every member first checks its caller ([`may_call`]); anything unknown
//! refuses. Nothing exports an action that confirms.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::os::fd::AsFd;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gio::prelude::*;
use tuna_shell_host::share_prompt::{
    may_call, ConfirmError, DialogContent, Refusal, Request, SharePromptGate, ShowLinkError, Value,
    Values, DIALOG_TIMEOUT, OFFER_TIMEOUT, SERVICE_NAME,
};

use crate::bus_names::own_name;
use crate::end_session::own_session_id;
use crate::NAME;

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
const ERROR_FAILED: &str = "org.freedesktop.DBus.Error.Failed";

/// The button that closes the link offer and a warning.
pub const CLOSE: &str = "Close";
/// `ShowLink` fails if the offer is not on screen after this long, before the
/// service gives up on the reply (10 seconds).
const SHOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// The reply to a call.
#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    /// `Confirm`'s answer.
    Answer(bool),
    Done,
    /// A D-Bus error name.
    Error(&'static str),
}

pub type Respond = Box<dyn FnOnce(Reply)>;
/// The person's answer: `true` for the confirming button.
pub type OnAnswer = Rc<dyn Fn(bool)>;

/// Where dialogs are drawn.
pub trait Surface {
    /// The dialog, not yet on screen. `None` if it cannot be shown in full.
    fn prepare(&self, content: &DialogContent, on_answer: OnAnswer) -> Option<Box<dyn Dialog>>;

    /// The link offer or a warning, as [`prepare`](Self::prepare): `Close`,
    /// and `content.confirm` if it names one. Neither has a delay.
    fn prepare_notice(
        &self,
        content: &DialogContent,
        on_answer: OnAnswer,
    ) -> Option<Box<dyn Dialog>>;

    /// Puts `text` on the clipboard.
    fn copy(&self, text: &str);
}

/// A prepared dialog. Dropping it takes it off the screen.
pub trait Dialog {
    fn present(&self);

    /// Calls `shown` once, when the dialog has been drawn. Set before
    /// [`present`](Self::present).
    fn on_shown(&self, shown: Box<dyn FnOnce()>);
}

struct Pending {
    caller: String,
    serial: u64,
    respond: Respond,
    timer: glib::SourceId,
    _dialog: Box<dyn Dialog>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Offer,
    Warning,
}

/// The link offer or a warning on screen.
struct Notice {
    kind: Kind,
    serial: u64,
    _dialog: Box<dyn Dialog>,
}

/// The open link offer, on screen or not.
struct Offer {
    serial: u64,
    timer: glib::SourceId,
    /// The reply to `ShowLink` and its deadline, until the offer is shown.
    reply: Option<(Respond, glib::SourceId)>,
}

pub struct Prompter {
    gate: RefCell<SharePromptGate>,
    surface: Box<dyn Surface>,
    pending: RefCell<Option<Pending>>,
    notice: RefCell<Option<Notice>>,
    offer: RefCell<Option<Offer>>,
    /// Warnings not yet dismissed, the one on screen first.
    warnings: RefCell<VecDeque<DialogContent>>,
    serial: Cell<u64>,
    /// The compositor's lock state, `None` while unknown.
    locked: Cell<Option<bool>>,
    /// logind's `Active` for this session; false while unknown.
    active: Cell<bool>,
    /// [`DIALOG_TIMEOUT`], shorter only in a test of its timer.
    timeout: Cell<Duration>,
    /// [`OFFER_TIMEOUT`] and [`SHOWN_TIMEOUT`], likewise.
    offer_timeout: Cell<Duration>,
    shown_timeout: Cell<Duration>,
}

impl Prompter {
    pub fn new(surface: Box<dyn Surface>) -> Rc<Self> {
        Rc::new(Self {
            gate: RefCell::default(),
            surface,
            pending: RefCell::default(),
            notice: RefCell::default(),
            offer: RefCell::default(),
            warnings: RefCell::default(),
            serial: Cell::new(0),
            locked: Cell::new(None),
            active: Cell::new(false),
            timeout: Cell::new(DIALOG_TIMEOUT),
            offer_timeout: Cell::new(OFFER_TIMEOUT),
            shown_timeout: Cell::new(SHOWN_TIMEOUT),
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
            "ShowLink" => self.show_link(caller, params, respond),
            "Warn" => self.warn(params, respond),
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
        let serial = self.next_serial();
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
        // A warning gives way, and returns when this dialog has closed.
        drop(self.notice.take());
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

    fn next_serial(&self) -> u64 {
        let serial = self.serial.get() + 1;
        self.serial.set(serial);
        serial
    }

    fn show_link(self: &Rc<Self>, caller: &str, params: &glib::Variant, respond: Respond) {
        let Some((address,)) = params.get::<(String,)>() else {
            return respond(Reply::Error(ERROR_INVALID));
        };
        let now = Instant::now();
        let allowed = self.gate.borrow_mut().show_link(caller, &address, now);
        if let Err(error) = allowed {
            return respond(Reply::Error(match error {
                ShowLinkError::NotAllowed => ERROR_ACCESS_DENIED,
                ShowLinkError::Unavailable => ERROR_FAILED,
                ShowLinkError::Address => ERROR_INVALID,
            }));
        }
        let content = self.gate.borrow().link_offer(now).map(|o| o.content());
        let serial = self.next_serial();
        let dialog = content.and_then(|content| {
            self.surface
                .prepare_notice(&content, self.on_notice_answer(serial))
        });
        let Some(dialog) = dialog else {
            self.gate.borrow_mut().close_link_offer();
            return respond(Reply::Error(ERROR_TOO_LARGE));
        };
        // An offer whose time has run out, with its timer still to fire.
        if let Some(old) = self.offer.take() {
            old.timer.remove();
        }
        drop(self.notice.take());
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(self.offer_timeout.get(), move || {
            if let Some(me) = weak.upgrade() {
                me.offer_timed_out(serial);
            }
        });
        let weak = Rc::downgrade(self);
        let deadline = glib::timeout_add_local_once(self.shown_timeout.get(), move || {
            if let Some(me) = weak.upgrade() {
                me.not_shown_in_time(serial);
            }
        });
        *self.offer.borrow_mut() = Some(Offer {
            serial,
            timer,
            reply: Some((respond, deadline)),
        });
        let weak = Rc::downgrade(self);
        dialog.on_shown(Box::new(move || {
            if let Some(me) = weak.upgrade() {
                me.offer_shown();
            }
        }));
        dialog.present();
        *self.notice.borrow_mut() = Some(Notice {
            kind: Kind::Offer,
            serial,
            _dialog: dialog,
        });
    }

    /// The offer is on screen: `ShowLink` returns.
    fn offer_shown(&self) {
        let reply = self
            .offer
            .borrow_mut()
            .as_mut()
            .and_then(|o| o.reply.take());
        if let Some((respond, deadline)) = reply {
            deadline.remove();
            respond(Reply::Done);
        }
    }

    fn not_shown_in_time(self: &Rc<Self>, serial: u64) {
        let respond = match self.offer.borrow_mut().as_mut() {
            // The source that called this is gone: nothing to remove.
            Some(offer) if offer.serial == serial => offer.reply.take(),
            _ => None,
        };
        if let Some((respond, _)) = respond {
            self.end_offer();
            respond(Reply::Error(ERROR_FAILED));
        }
    }

    fn offer_timed_out(self: &Rc<Self>, serial: u64) {
        let offer = self.offer.borrow_mut().take_if(|o| o.serial == serial);
        if let Some(offer) = offer {
            // The source that called this is gone: nothing to remove.
            self.drop_offer(offer.reply);
        }
    }

    /// Closes the offer; a `ShowLink` still waiting for it fails.
    fn end_offer(self: &Rc<Self>) {
        let offer = self.offer.take();
        let reply = offer.and_then(|offer| {
            offer.timer.remove();
            offer.reply
        });
        self.drop_offer(reply);
    }

    fn drop_offer(self: &Rc<Self>, reply: Option<(Respond, glib::SourceId)>) {
        self.gate.borrow_mut().close_link_offer();
        let notice = self.notice.borrow_mut().take_if(|n| n.kind == Kind::Offer);
        drop(notice);
        if let Some((respond, deadline)) = reply {
            deadline.remove();
            respond(Reply::Error(ERROR_FAILED));
        }
        self.refresh();
    }

    fn warn(self: &Rc<Self>, params: &glib::Variant, respond: Respond) {
        let Some(values) = values(params) else {
            return respond(Reply::Error(ERROR_INVALID));
        };
        let Ok(content) = Request::warning(&values) else {
            return respond(Reply::Error(ERROR_INVALID));
        };
        // Nothing is prepared while locked: it is accepted and held.
        if self.available()
            && self
                .surface
                .prepare_notice(&content, Rc::new(|_| {}))
                .is_none()
        {
            return respond(Reply::Error(ERROR_TOO_LARGE));
        }
        if self.gate.borrow_mut().warn(&values).is_err() {
            return respond(Reply::Error(ERROR_INVALID));
        }
        self.refresh();
        respond(Reply::Done);
    }

    fn on_notice_answer(self: &Rc<Self>, serial: u64) -> OnAnswer {
        let weak = Rc::downgrade(self);
        Rc::new(move |yes| {
            if let Some(me) = weak.upgrade() {
                me.notice_answered(serial, yes);
            }
        })
    }

    /// A button of the offer or of a warning.
    fn notice_answered(self: &Rc<Self>, serial: u64, yes: bool) {
        let kind = self
            .notice
            .borrow()
            .as_ref()
            .filter(|n| n.serial == serial)
            .map(|n| n.kind);
        match kind {
            Some(Kind::Offer) => {
                // The person acted on it, so it was shown.
                self.offer_shown();
                if yes {
                    let gate = self.gate.borrow();
                    if let Some(offer) = gate.link_offer(Instant::now()) {
                        self.surface.copy(&offer.address);
                    }
                }
                self.end_offer();
            }
            Some(Kind::Warning) => {
                self.warnings.borrow_mut().pop_front();
                drop(self.notice.take());
                self.refresh();
            }
            None => {}
        }
    }

    /// Puts on screen, or takes off, the offer or warning that is due.
    fn refresh(self: &Rc<Self>) {
        let available = self.available();
        if available {
            let held = self.gate.borrow_mut().take_warnings();
            self.warnings.borrow_mut().extend(held);
        }
        let offered = self
            .gate
            .borrow()
            .link_offer(Instant::now())
            .map(|o| o.content());
        let due = if !available || self.pending.borrow().is_some() {
            None
        } else if offered.is_some() {
            Some(Kind::Offer)
        } else if !self.warnings.borrow().is_empty() {
            Some(Kind::Warning)
        } else {
            None
        };
        if self.notice.borrow().as_ref().map(|n| n.kind) == due {
            return;
        }
        drop(self.notice.take());
        let Some(kind) = due else { return };
        let serial = self.next_serial();
        let prepare = |content: &DialogContent| {
            self.surface
                .prepare_notice(content, self.on_notice_answer(serial))
        };
        let dialog = match offered {
            Some(content) => prepare(&content),
            // One that cannot be shown now is kept and lets the next go first.
            None => (0..self.warnings.borrow().len()).find_map(|_| {
                let front = self.warnings.borrow().front().and_then(prepare);
                if front.is_none() {
                    self.warnings.borrow_mut().rotate_left(1);
                }
                front
            }),
        };
        match dialog {
            Some(dialog) => {
                dialog.present();
                *self.notice.borrow_mut() = Some(Notice {
                    kind,
                    serial,
                    _dialog: dialog,
                });
            }
            // It no longer fits, so no offer may stay open.
            None if kind == Kind::Offer => self.end_offer(),
            None => {}
        }
    }

    fn is_open(&self, serial: u64) -> bool {
        self.pending
            .borrow()
            .as_ref()
            .is_some_and(|p| p.serial == serial)
    }

    fn answered(self: &Rc<Self>, serial: u64, yes: bool) {
        if self.is_open(serial) {
            let confirmed = self.gate.borrow_mut().close(yes, Instant::now());
            self.finish(confirmed);
        }
    }

    fn timed_out(self: &Rc<Self>, serial: u64) {
        if self.is_open(serial) {
            self.gate.borrow_mut().close(false, Instant::now());
            // The source that called this is gone: nothing to remove.
            if let Some(pending) = self.pending.take() {
                (pending.respond)(Reply::Answer(false));
            }
            self.refresh();
        }
    }

    /// Takes the dialog down and replies; the gate has closed it already.
    fn finish(self: &Rc<Self>, confirmed: bool) {
        if let Some(pending) = self.pending.take() {
            pending.timer.remove();
            (pending.respond)(Reply::Answer(confirmed));
        }
        self.refresh();
    }

    /// `caller` left the bus.
    pub fn caller_left(self: &Rc<Self>, caller: &str) {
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

    pub fn sync_lock(self: &Rc<Self>, locked: Option<bool>) {
        self.locked.set(locked);
        self.sync_available();
    }

    pub fn set_active(self: &Rc<Self>, active: bool) {
        self.active.set(active);
        self.sync_available();
    }

    /// Whether the session is known to be unlocked and active.
    fn available(&self) -> bool {
        self.locked.get() == Some(false) && self.active.get()
    }

    fn sync_available(self: &Rc<Self>) {
        let available = self.available();
        let closed = self
            .gate
            .borrow_mut()
            .set_available(available, Instant::now());
        if closed {
            self.finish(false);
        }
        // `ShowLink` fails if the offer was not yet on screen.
        let waiting = self
            .offer
            .borrow()
            .as_ref()
            .is_some_and(|o| o.reply.is_some());
        if !available && waiting {
            self.end_offer();
        }
        self.refresh();
    }
}

/// `Confirm`'s `a{sv}`. A value of a type no key has becomes one the parser
/// refuses; a repeated key refuses the whole call.
pub fn values(params: &glib::Variant) -> Option<Values> {
    let dict = params.try_child_value(0)?;
    let mut values = Values::new();
    for entry in dict.iter() {
        let key = entry.child_value(0).get::<String>()?;
        let value = entry.child_value(1).as_variant()?;
        let value = if let Some(text) = value.get::<String>() {
            Value::from(text)
        } else if let Some(flag) = value.get::<bool>() {
            Value::from(flag)
        } else if let Some(number) = value.get::<i64>() {
            Value::from(number)
        } else {
            Value::from(0_u8)
        };
        if values.insert(key, value.try_into().ok()?).is_some() {
            return None;
        }
    }
    Some(values)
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
    own_name(
        conn,
        BUS_NAME,
        gio::BusNameOwnerFlags::NONE,
        || {},
        || eprintln!("{NAME}: share prompter: {BUS_NAME} is not ours"),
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
    let id = own_session_id(&system).await?;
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
pub fn start(surface: Box<dyn Surface>) -> Rc<Prompter> {
    let prompter = Prompter::new(surface);
    match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        Ok(conn) => {
            if let Err(e) = serve(&prompter, &conn) {
                eprintln!("{NAME}: share prompter: {e}");
            }
        }
        Err(e) => eprintln!("{NAME}: share prompter: no session bus: {e}"),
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
pub mod tests {
    use super::*;

    pub const SERVICE: &str = ":1.7";

    /// What the stand-in surface was asked, and the open dialog's answer.
    #[derive(Default)]
    pub struct Seen {
        presented: Cell<u32>,
        open: Cell<u32>,
        answer: RefCell<Option<OnAnswer>>,
        too_big: Cell<bool>,
        /// The offers and warnings on screen, oldest first: a number and
        /// the title and lines.
        notices: RefCell<Vec<(u32, String)>>,
        prepared: Cell<u32>,
        notice_answer: RefCell<Option<OnAnswer>>,
        copied: RefCell<Vec<String>>,
        /// Holds back the drawing of the next offer.
        stalled: Cell<bool>,
    }

    struct Fake(Rc<Seen>);
    struct FakeDialog(Rc<Seen>, Cell<bool>);
    struct FakeNotice {
        seen: Rc<Seen>,
        id: u32,
        text: String,
        answer: OnAnswer,
        shown: Cell<Option<Box<dyn FnOnce()>>>,
    }

    impl Dialog for FakeNotice {
        fn present(&self) {
            *self.seen.notice_answer.borrow_mut() = Some(self.answer.clone());
            let notice = (self.id, self.text.clone());
            self.seen.notices.borrow_mut().push(notice);
            if !self.seen.stalled.get() {
                if let Some(shown) = self.shown.take() {
                    shown();
                }
            }
        }

        fn on_shown(&self, shown: Box<dyn FnOnce()>) {
            self.shown.set(Some(shown));
        }
    }

    impl Drop for FakeNotice {
        fn drop(&mut self) {
            self.seen
                .notices
                .borrow_mut()
                .retain(|(id, _)| *id != self.id);
        }
    }

    impl Surface for Fake {
        fn prepare(&self, _: &DialogContent, on_answer: OnAnswer) -> Option<Box<dyn Dialog>> {
            if self.0.too_big.get() {
                return None;
            }
            *self.0.answer.borrow_mut() = Some(on_answer);
            Some(Box::new(FakeDialog(self.0.clone(), Cell::new(false))))
        }

        fn prepare_notice(
            &self,
            content: &DialogContent,
            answer: OnAnswer,
        ) -> Option<Box<dyn Dialog>> {
            if self.0.too_big.get() {
                return None;
            }
            self.0.prepared.set(self.0.prepared.get() + 1);
            Some(Box::new(FakeNotice {
                seen: self.0.clone(),
                id: self.0.prepared.get(),
                text: format!("{content:?}"),
                answer,
                shown: Cell::new(None),
            }))
        }

        fn copy(&self, text: &str) {
            self.0.copied.borrow_mut().push(text.to_owned());
        }
    }

    impl Dialog for FakeDialog {
        fn present(&self) {
            self.1.set(true);
            self.0.presented.set(self.0.presented.get() + 1);
            self.0.open.set(self.0.open.get() + 1);
        }

        fn on_shown(&self, _: Box<dyn FnOnce()>) {}
    }

    impl Drop for FakeDialog {
        fn drop(&mut self) {
            if self.1.get() {
                self.0.open.set(self.0.open.get() - 1);
            }
        }
    }

    pub fn unlocked() -> (Rc<Prompter>, Rc<Seen>) {
        let seen = Rc::new(Seen::default());
        let prompter = Prompter::new(Box::new(Fake(seen.clone())));
        prompter.sync_lock(Some(false));
        prompter.set_active(true);
        (prompter, seen)
    }

    pub fn request() -> glib::Variant {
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

    pub type Replies = Rc<RefCell<Vec<Reply>>>;

    pub fn call(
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

    pub fn confirm(prompter: &Rc<Prompter>) -> Replies {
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

    pub const URL: &str = "https://cloud.example/index.php/s/abc";

    /// `ShowLink` of `address` from `caller`.
    pub fn show_link(prompter: &Rc<Prompter>, caller: &str, address: &str) -> Replies {
        let params = (address,).to_variant();
        call(prompter, true, caller, "ShowLink", &params)
    }

    fn warn(prompter: &Rc<Prompter>, file: &str) -> Replies {
        let fields = glib::VariantDict::new(None);
        fields.insert("file-name", file);
        let params = glib::Variant::tuple_from_iter([fields.end()]);
        call(prompter, true, SERVICE, "Warn", &params)
    }

    /// A public link confirmed by [`SERVICE`].
    pub fn confirm_link(prompter: &Rc<Prompter>, seen: &Seen) {
        let replies = confirm(prompter);
        press(seen, true);
        assert_eq!(*replies.borrow(), [Reply::Answer(true)]);
    }

    /// What is on screen besides a `Confirm` dialog, at most one.
    fn on_screen(seen: &Seen) -> Option<String> {
        let notices = seen.notices.borrow();
        assert!(notices.len() <= 1, "one at a time: {notices:?}");
        notices.first().map(|(_, text)| text.clone())
    }

    fn shows(seen: &Seen, text: &str) -> bool {
        on_screen(seen).is_some_and(|shown| shown.contains(text))
    }

    fn answer_notice(seen: &Seen, yes: bool) {
        let answer = seen.notice_answer.borrow().clone().expect("a notice");
        answer(yes);
    }

    #[test]
    fn share_prompter_offers_a_confirmed_public_link_to_copy() {
        let _context = crate::test_dispatch_guard();
        for copy in [true, false] {
            let (prompter, seen) = unlocked();
            confirm_link(&prompter, &seen);
            let replies = show_link(&prompter, SERVICE, URL);
            assert_eq!(*replies.borrow(), [Reply::Done]);
            for text in ["plan.odt", "Nextcloud", "Copy Link"] {
                assert!(shows(&seen, text), "{text}");
            }
            assert!(!shows(&seen, URL), "the address is never shown");
            // The connection leaving does not close it.
            prompter.caller_left(SERVICE);
            assert!(on_screen(&seen).is_some());
            answer_notice(&seen, copy);
            assert_eq!(on_screen(&seen), None);
            let copied: &[&str] = if copy { &[URL] } else { &[] };
            assert_eq!(*seen.copied.borrow(), copied);
            answer_notice(&seen, true);
            assert_eq!(seen.copied.borrow().len(), copied.len(), "closed");
            assert_eq!(replies.borrow().len(), 1);
        }
    }

    #[test]
    fn share_prompter_refuses_a_link_not_confirmed_twice_or_with_a_bad_address() {
        let _context = crate::test_dispatch_guard();
        let denied = [Reply::Error(ERROR_ACCESS_DENIED)];
        let (prompter, seen) = unlocked();
        assert_eq!(*show_link(&prompter, SERVICE, URL).borrow(), denied);
        confirm_link(&prompter, &seen);
        assert_eq!(*show_link(&prompter, ":1.8", URL).borrow(), denied);
        assert_eq!(*show_link(&prompter, SERVICE, URL).borrow(), [Reply::Done]);
        assert_eq!(*show_link(&prompter, SERVICE, URL).borrow(), denied);
        assert!(shows(&seen, "Copy Link"), "the offer stays");

        let (prompter, seen) = unlocked();
        confirm_link(&prompter, &seen);
        let bad = show_link(&prompter, SERVICE, "http://cloud.example/s/a");
        assert_eq!(*bad.borrow(), [Reply::Error(ERROR_INVALID)]);
        assert_eq!(on_screen(&seen), None);
        let not_a_string = call(&prompter, true, SERVICE, "ShowLink", &().to_variant());
        assert_eq!(*not_a_string.borrow(), [Reply::Error(ERROR_INVALID)]);
    }

    #[test]
    fn share_prompter_leaves_no_offer_open_that_cannot_be_shown() {
        let _context = crate::test_dispatch_guard();
        let (prompter, seen) = unlocked();
        confirm_link(&prompter, &seen);
        seen.too_big.set(true);
        let replies = show_link(&prompter, SERVICE, URL);
        assert_eq!(*replies.borrow(), [Reply::Error(ERROR_TOO_LARGE)]);
        seen.too_big.set(false);
        assert!(prompter.gate.borrow().link_offer(Instant::now()).is_none());

        // Locked before it was drawn.
        let (prompter, seen) = unlocked();
        confirm_link(&prompter, &seen);
        seen.stalled.set(true);
        let replies = show_link(&prompter, SERVICE, URL);
        assert!(replies.borrow().is_empty(), "not yet on screen");
        prompter.sync_lock(Some(true));
        assert_eq!(*replies.borrow(), [Reply::Error(ERROR_FAILED)]);
        prompter.sync_lock(Some(false));
        assert_eq!(on_screen(&seen), None);

        // Never drawn.
        let (prompter, seen) = unlocked();
        confirm_link(&prompter, &seen);
        seen.stalled.set(true);
        prompter.shown_timeout.set(Duration::ZERO);
        let replies = show_link(&prompter, SERVICE, URL);
        wait_until("the deadline", || !replies.borrow().is_empty());
        assert_eq!(*replies.borrow(), [Reply::Error(ERROR_FAILED)]);
        assert_eq!(on_screen(&seen), None);
        assert!(prompter.gate.borrow().link_offer(Instant::now()).is_none());
    }

    #[test]
    fn share_prompter_is_busy_while_the_link_offer_is_open_for_two_minutes() {
        let _context = crate::test_dispatch_guard();
        let (prompter, seen) = unlocked();
        assert_eq!(prompter.offer_timeout.get(), OFFER_TIMEOUT);
        confirm_link(&prompter, &seen);
        prompter.offer_timeout.set(Duration::from_millis(10));
        assert_eq!(*show_link(&prompter, SERVICE, URL).borrow(), [Reply::Done]);
        assert_eq!(*confirm(&prompter).borrow(), [Reply::Error(ERROR_BUSY)]);
        assert!(shows(&seen, "Copy Link"), "still there");
        // The time runs on while it is hidden.
        prompter.sync_lock(Some(true));
        wait_until("the offer's time", || prompter.offer.borrow().is_none());
        prompter.sync_lock(Some(false));
        assert_eq!(on_screen(&seen), None);
        assert!(prompter.gate.borrow().link_offer(Instant::now()).is_none());
    }

    #[test]
    fn share_prompter_hides_the_link_offer_while_locked_or_inactive() {
        let _context = crate::test_dispatch_guard();
        let (prompter, seen) = unlocked();
        confirm_link(&prompter, &seen);
        assert_eq!(*show_link(&prompter, SERVICE, URL).borrow(), [Reply::Done]);
        for way in ["locked", "unknown", "inactive"] {
            match way {
                "locked" => prompter.sync_lock(Some(true)),
                "unknown" => prompter.sync_lock(None),
                _ => prompter.set_active(false),
            }
            assert_eq!(on_screen(&seen), None, "{way}");
            prompter.sync_lock(Some(false));
            prompter.set_active(true);
            assert!(shows(&seen, "Copy Link"), "{way}: it returns");
        }
        // The same state again leaves it in place.
        let prepared = seen.prepared.get();
        prompter.sync_lock(Some(false));
        assert_eq!(seen.prepared.get(), prepared);
        answer_notice(&seen, true);
        assert_eq!(*seen.copied.borrow(), [URL]);

        // Locked before `ShowLink`: nothing to offer.
        let (prompter, seen) = unlocked();
        confirm_link(&prompter, &seen);
        prompter.sync_lock(Some(true));
        let replies = show_link(&prompter, SERVICE, URL);
        assert_eq!(*replies.borrow(), [Reply::Error(ERROR_FAILED)]);
        assert_eq!(on_screen(&seen), None);
    }

    #[test]
    fn share_prompter_holds_a_warning_until_unlock_and_dismissal() {
        let _context = crate::test_dispatch_guard();
        let (prompter, seen) = unlocked();
        prompter.sync_lock(Some(true));
        assert_eq!(*warn(&prompter, "plan.odt").borrow(), [Reply::Done]);
        assert_eq!(seen.prepared.get(), 0, "nothing on the lock screen");
        prompter.sync_lock(Some(false));
        assert!(shows(&seen, "plan.odt"));
        prompter.set_active(false);
        assert_eq!(on_screen(&seen), None);
        prompter.set_active(true);
        assert!(shows(&seen, "plan.odt"), "not dismissed yet");
        answer_notice(&seen, false);
        assert_eq!(on_screen(&seen), None);
        prompter.sync_lock(Some(true));
        prompter.sync_lock(Some(false));
        assert_eq!(on_screen(&seen), None, "dismissed");
        assert_eq!(*warn(&prompter, "").borrow(), [Reply::Error(ERROR_INVALID)]);
        seen.too_big.set(true);
        assert_eq!(
            *warn(&prompter, "plan.odt").borrow(),
            [Reply::Error(ERROR_TOO_LARGE)]
        );
    }

    #[test]
    fn share_prompter_queues_warnings_behind_what_is_open() {
        let _context = crate::test_dispatch_guard();
        let (prompter, seen) = unlocked();
        let dialog = confirm(&prompter);
        warn(&prompter, "first.odt");
        assert_eq!(on_screen(&seen), None, "behind the dialog");
        assert!(dialog.borrow().is_empty());
        press(&seen, true);
        assert!(shows(&seen, "first.odt"));
        warn(&prompter, "second.odt");
        assert!(shows(&seen, "first.odt"), "not replaced");
        // The offer goes first; the warnings wait.
        assert_eq!(*show_link(&prompter, SERVICE, URL).borrow(), [Reply::Done]);
        assert!(shows(&seen, "Copy Link"));
        warn(&prompter, "third.odt");
        assert!(shows(&seen, "Copy Link"), "not replaced");
        answer_notice(&seen, false);
        for file in ["first.odt", "second.odt", "third.odt"] {
            assert!(shows(&seen, file), "{file}");
            answer_notice(&seen, false);
        }
        assert_eq!(on_screen(&seen), None);

        // A later request takes the screen, and the warning returns.
        let (prompter, seen) = unlocked();
        warn(&prompter, "plan.odt");
        let dialog = confirm(&prompter);
        assert_eq!(seen.open.get(), 1);
        assert_eq!(on_screen(&seen), None);
        press(&seen, false);
        assert_eq!(*dialog.borrow(), [Reply::Answer(false)]);
        assert!(shows(&seen, "plan.odt"));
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

    /// Runs the default main context until `done`, for at most 10 seconds.
    pub fn wait_until(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "never: {what}");
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn times_out_by_itself() {
        let (prompter, seen) = unlocked();
        assert_eq!(prompter.timeout.get(), DIALOG_TIMEOUT);
        prompter.timeout.set(Duration::from_millis(10));
        let replies = confirm(&prompter);
        wait_until("the timeout", || !replies.borrow().is_empty());
        assert_eq!(*replies.borrow(), [Reply::Answer(false)]);
        assert_eq!(seen.open.get(), 0);
    }

    /// What [`Request`] makes of [`request`].
    pub fn content() -> DialogContent {
        let values = values(&request()).unwrap();
        Request::parse(&values).unwrap().content()
    }

    /// The offer of a link, and a warning.
    pub fn notices() -> [DialogContent; 2] {
        let (prompter, seen) = unlocked();
        confirm_link(&prompter, &seen);
        show_link(&prompter, SERVICE, URL);
        let gate = prompter.gate.borrow();
        let offered = gate.link_offer(Instant::now()).unwrap().content();
        let fields = glib::VariantDict::new(None);
        fields.insert("file-name", "plan.odt");
        let params = glib::Variant::tuple_from_iter([fields.end()]);
        let warning = Request::warning(&values(&params).unwrap()).unwrap();
        [offered, warning]
    }
}
