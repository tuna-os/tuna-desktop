//! The shell's end of `org.tuna.Shell.SharePrompter1` (ADR 0020, "The path to
//! the person"): `Confirm` and `Cancel` with their system-modal dialog,
//! `ShowLink` with the offer to copy a new public link and `Warn` with the
//! warning. The rules are `tuna_shell_host::share_prompt`; this serves them on
//! the bus, draws them and tells the gate when the session is unlocked and
//! active. One is on screen at a time: a `Confirm` dialog, else the offer,
//! else the oldest warning. None is drawn while the session is not available.
//!
//! Every member first checks its caller ([`may_call`]); anything unknown
//! refuses. Nothing exports an action that confirms, and the confirming button
//! ignores `clicked`, which assistive technology can emit: only a pointer,
//! touch or key press that began after the delay counts, dated by the event's
//! own time and not by when the shell got to it.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::os::fd::AsFd;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gio::prelude::*;
use gtk::prelude::*;
use gtk4 as gtk;
use gtk4::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_host::share_prompt::{
    may_call, ConfirmDelay, ConfirmError, DialogContent, Line, Refusal, Request, SharePromptGate,
    ShowLinkError, Values, CANCEL, DIALOG_TIMEOUT, OFFER_TIMEOUT, SERVICE_NAME,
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
const ERROR_FAILED: &str = "org.freedesktop.DBus.Error.Failed";

/// The button that closes the link offer and a warning.
const CLOSE: &str = "Close";
/// `ShowLink` fails if the offer is not on screen after this long, before the
/// service gives up on the reply (10 seconds).
const SHOWN_TIMEOUT: Duration = Duration::from_secs(5);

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

/// Where a dialog's input gets its times, and the screen it must fit.
struct Clock {
    now: Box<dyn Fn() -> Now>,
    /// The time of the key event being handled.
    key_time: Box<dyn Fn(&gtk::EventControllerKey) -> u32>,
    /// The height of the smallest monitor now.
    screen: Box<dyn Fn() -> Option<i32>>,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            now: Box::new(now),
            key_time: Box::new(|keys| keys.current_event_time()),
            screen: Box::new(smallest_monitor_height),
        }
    }
}

/// The input of the confirming button.
struct Confirming {
    press: Press,
    clock: Clock,
    on_answer: OnAnswer,
    window: glib::WeakRef<gtk::Window>,
    card: glib::WeakRef<gtk::Box>,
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
                self.end(over(position, &button, &window));
            }
            gdk::EventType::TouchCancel | gdk::EventType::GrabBroken => {
                self.press.end(false);
            }
            _ => {}
        }
    }

    /// Ends the press, and confirms if it counts and the card still fits:
    /// the screen may have shrunk since it was built.
    fn end(&self, on_button: bool) {
        let whole = || {
            let card = self.card.upgrade();
            (self.clock.screen)()
                .zip(card)
                .is_some_and(|(height, card)| fits(&card, height))
        };
        if self.press.end(on_button) && whole() {
            (self.on_answer)(true);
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
        if activates(key) {
            self.end(self.focused());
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
    /// `Cancel`, or `Close` on the offer and a warning.
    cancel: gtk::Button,
    /// Not in the card of a warning, whose content names no second button.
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

fn card(content: &DialogContent, dismiss: &str) -> Card {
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
    let cancel = gtk::Button::with_label(dismiss);
    let confirm = gtk::Button::with_label(content.confirm);
    for button in [&cancel, &confirm] {
        button.add_css_class("modal-dialog-button");
    }
    buttons.append(&cancel);
    if !content.confirm.is_empty() {
        buttons.append(&confirm);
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

    fn on_shown(&self, shown: Box<dyn FnOnce()>) {
        let shown = Rc::new(Cell::new(Some(shown)));
        self.window.connect_map(move |window| {
            let Some(clock) = window.frame_clock() else {
                return;
            };
            let shown = shown.clone();
            clock.connect_after_paint(move |_| {
                if let Some(shown) = shown.take() {
                    shown();
                }
            });
            window.queue_draw();
        });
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
        card: card.root.downgrade(),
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

/// Hooks the buttons of the offer or a warning, and `window`'s closing and
/// Escape, to `on_answer`.
fn connect_notice(window: &gtk::Window, card: &Card, on_answer: OnAnswer) {
    let answer = on_answer.clone();
    card.cancel.connect_clicked(move |_| answer(false));
    let answer = on_answer.clone();
    card.confirm.connect_clicked(move |_| answer(true));
    let answer = on_answer.clone();
    window.connect_close_request(move |_| {
        answer(false);
        glib::Propagation::Stop
    });
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            on_answer(false);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(keys);
}

fn copy(text: &str) {
    if let Some(display) = gdk::Display::default() {
        display.clipboard().set_text(text);
    }
}

/// Whether `card` is shown in full on a screen of `screen_height`: nothing may
/// be cut off or scroll out of view.
fn fits(card: &gtk::Box, screen_height: i32) -> bool {
    card.measure(gtk::Orientation::Vertical, CARD_WIDTH).1 <= screen_height - SCREEN_MARGIN
}

impl LayerDialogs {
    /// The window of `content`'s card, not yet on screen. `None` if it does
    /// not fit.
    fn layer(&self, content: &DialogContent, dismiss: &str) -> Option<(LayerDialog, Card)> {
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
        let card = card(content, dismiss);
        let dialog = LayerDialog::new(window, &card);
        if !fits(&card.root, smallest_monitor_height()?) {
            return None;
        }
        Some((dialog, card))
    }
}

impl Surface for LayerDialogs {
    fn prepare(&self, content: &DialogContent, on_answer: OnAnswer) -> Option<Box<dyn Dialog>> {
        let (dialog, card) = self.layer(content, CANCEL)?;
        connect(&dialog.window, &card, on_answer, Clock::default());
        Some(Box::new(dialog))
    }

    fn prepare_notice(
        &self,
        content: &DialogContent,
        on_answer: OnAnswer,
    ) -> Option<Box<dyn Dialog>> {
        let (dialog, card) = self.layer(content, CLOSE)?;
        connect_notice(&dialog.window, &card, on_answer);
        Some(Box::new(dialog))
    }

    fn copy(&self, text: &str) {
        copy(text);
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

    mod a11y;

    const SERVICE: &str = ":1.7";

    /// What the stand-in surface was asked, and the open dialog's answer.
    #[derive(Default)]
    struct Seen {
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

    const URL: &str = "https://cloud.example/index.php/s/abc";

    /// `ShowLink` of `address` from `caller`.
    fn show_link(prompter: &Rc<Prompter>, caller: &str, address: &str) -> Replies {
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
    fn confirm_link(prompter: &Rc<Prompter>, seen: &Seen) {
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
        let card = card(&content, CANCEL);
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

    fn offers_and_warns() {
        let (prompter, seen) = unlocked();
        confirm_link(&prompter, &seen);
        show_link(&prompter, SERVICE, URL);
        let gate = prompter.gate.borrow();
        let offered = gate.link_offer(Instant::now()).unwrap().content();
        let fields = glib::VariantDict::new(None);
        fields.insert("file-name", "plan.odt");
        let params = glib::Variant::tuple_from_iter([fields.end()]);
        let warning = Request::warning(&values(&params).unwrap()).unwrap();
        for (content, buttons) in [(&offered, 2), (&warning, 1)] {
            let card = card(content, CLOSE);
            let mut shown = Vec::new();
            texts(card.root.upcast_ref(), &mut shown);
            assert_eq!(shown.first().map(String::as_str), Some(content.title));
            assert!(shown.iter().any(|t| t == "plan.odt"));
            assert!(!shown.iter().any(|t| t.contains(URL)));
            assert!(fits(&card.root, 768));
            let row = card.cancel.parent().unwrap();
            assert_eq!(row.observe_children().n_items(), buttons);
            let dialog = LayerDialog::new(gtk::Window::new(), &card);
            let answers = Rc::new(RefCell::new(Vec::new()));
            let into = answers.clone();
            connect_notice(
                &dialog.window,
                &card,
                Rc::new(move |yes| into.borrow_mut().push(yes)),
            );
            let drawn = Rc::new(Cell::new(0));
            let count = drawn.clone();
            dialog.on_shown(Box::new(move || count.set(count.get() + 1)));
            assert_eq!(drawn.get(), 0, "not before it is presented");
            dialog.present();
            wait_until("the notice is drawn", || drawn.get() == 1);
            assert_eq!(
                GtkWindowExt::focus(&dialog.window),
                Some(card.cancel.clone().upcast())
            );
            card.cancel.emit_clicked();
            dialog.window.close();
            let keys = dialog.window.observe_controllers();
            let keys = (0..keys.n_items())
                .filter_map(|i| keys.item(i).and_downcast::<gtk::EventControllerKey>())
                .find(|keys| keys.propagation_phase() == gtk::PropagationPhase::Capture)
                .expect("the notice's keys");
            use gtk::glib::translate::IntoGlib;
            assert!(keys.emit_by_name::<bool>(
                "key-pressed",
                &[
                    &gdk::Key::Escape.into_glib(),
                    &0u32,
                    &gdk::ModifierType::empty()
                ],
            ));
            assert_eq!(answers.take(), [false, false, false]);
            if buttons == 2 {
                card.confirm.emit_clicked();
                assert_eq!(answers.take(), [true]);
            }
        }
    }

    fn copies_to_the_clipboard() {
        copy(URL);
        let clipboard = gdk::Display::default().unwrap().clipboard();
        let read = Rc::new(RefCell::new(None));
        let into = read.clone();
        clipboard.read_text_async(gio::Cancellable::NONE, move |text| {
            *into.borrow_mut() = Some(text);
        });
        wait_until("the clipboard is read", || read.borrow().is_some());
        let text = read.take().unwrap().unwrap();
        assert_eq!(text.as_deref(), Some(URL));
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
            card(&content, CANCEL).root
        };
        let ordinary = card_for("ada");
        assert!(fits(&ordinary, 768));
        assert!(!fits(&card_for(&"w".repeat(1024)), 768), "a very long id");
        let height = ordinary.measure(gtk::Orientation::Vertical, CARD_WIDTH).1;
        assert!(fits(&ordinary, height + SCREEN_MARGIN));
        assert!(!fits(&ordinary, height + SCREEN_MARGIN - 1), "the margin");
    }

    /// Long names that still fit leave every line and both buttons on
    /// screen, none cut off.
    fn shows_long_names_in_full() {
        let long = |word: &str| format!("{word} ").repeat(20).trim_end().to_owned();
        let fields = glib::VariantDict::new(None);
        for key in [
            "file-name",
            "path",
            "drive",
            "recipient-name",
            "creator-name",
        ] {
            fields.insert(key, long("Quarterly"));
        }
        for (key, value) in [
            ("operation", "change".to_owned()),
            ("recipient-kind", "group".to_owned()),
            ("recipient-id", "g".repeat(100)),
            ("creator-id", "c".repeat(100)),
            ("host", "cloud.example".to_owned()),
            ("access", "view".to_owned()),
            ("new-access", "edit".to_owned()),
        ] {
            fields.insert(key, value);
        }
        fields.insert("can-share-on", true);
        let params = glib::Variant::tuple_from_iter([fields.end()]);
        let content = Request::parse(&values(&params).unwrap()).unwrap().content();
        let card = card(&content, CANCEL);
        // As tall a screen as the card needs, so that this does not depend
        // on the fonts of the machine.
        let height = card.root.measure(gtk::Orientation::Vertical, CARD_WIDTH).1;
        assert!(fits(&card.root, height + SCREEN_MARGIN));
        let window = gtk::Window::new();
        window.set_default_size(CARD_WIDTH, height);
        window.set_child(Some(&card.root));
        window.present();
        wait_until("the card is laid out", || card.confirm.height() > 0);
        assert_eq!(card.root.width(), CARD_WIDTH, "long ids wrap");
        let mut widgets = vec![
            card.cancel.clone().upcast::<gtk::Widget>(),
            card.confirm.clone().upcast(),
        ];
        labels(card.root.upcast_ref(), &mut widgets);
        assert!(widgets.len() > content.lines.len());
        for widget in &widgets {
            let bounds = widget.compute_bounds(&card.root).unwrap();
            assert!(bounds.height() > 0.0, "{widget:?}");
            assert!(bounds.x() >= 0.0 && bounds.y() >= 0.0, "{bounds:?}");
            assert!(bounds.x() + bounds.width() <= card.root.width() as f32);
            assert!(bounds.y() + bounds.height() <= card.root.height() as f32);
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                assert!(!label.layout().is_ellipsized(), "{}", label.text());
                let needed = label.layout().pixel_size().1;
                assert!(label.height() >= needed, "{} is cut off", label.text());
            }
        }
        window.destroy();
    }

    fn labels(widget: &gtk::Widget, into: &mut Vec<gtk::Widget>) {
        if widget.is::<gtk::Label>() {
            into.push(widget.clone());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            labels(&widget, into);
            child = widget.next_sibling();
        }
    }

    fn focuses_cancel() {
        let content = Request::parse(&values(&request()).unwrap())
            .unwrap()
            .content();
        let card = card(&content, CANCEL);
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
        screen: Rc<Cell<i32>>,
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
            let card = card(&content, CANCEL);
            let window = gtk::Window::new();
            window.set_child(Some(&card.root));
            let answers = Rc::new(RefCell::new(Vec::new()));
            let ms = Rc::new(Cell::new(0));
            let key_time = Rc::new(Cell::new(0));
            let start = Instant::now();
            let screen = Rc::new(Cell::new(768));
            let clock = Clock {
                screen: Box::new({
                    let screen = screen.clone();
                    move || Some(screen.get())
                }),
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
                screen,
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

        // The screen shrank under the dialog: its card is no longer whole.
        dialog.screen.set(200);
        assert!(dialog.card.confirm.grab_focus());
        assert_eq!(dialog.typed(11_800, 11_800), NONE, "does not fit");
        dialog.screen.set(768);
        assert_eq!(dialog.typed(11_800, 11_800), [true]);

        // Focus to another window, the dialog still on screen.
        let other = gtk::Window::new();
        other.present();
        wait_until("the focus moves", || !dialog.window.is_active());
        assert_eq!(dialog.typed(12_000, 12_000), NONE, "unfocused");
        other.destroy();
        dialog.show(15_000);
        assert_eq!(dialog.typed(15_999, 15_999), NONE, "starts again");
        assert_eq!(dialog.typed(16_000, 16_000), [true]);

        // Losing the window starts the delay again.
        dialog.window.set_visible(false);
        wait_until("the window is unmapped", || !dialog.window.is_mapped());
        assert_eq!(dialog.typed(17_000, 17_000), NONE, "hidden");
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
        let screen = dialog.screen.clone();
        let confirming = Confirming {
            press: Press::default(),
            clock: Clock {
                now: Box::new(|| (Instant::now(), stamp(5000))),
                key_time: Box::new(|_| 0),
                screen: Box::new({
                    let screen = screen.clone();
                    move || Some(screen.get())
                }),
            },
            on_answer: Rc::new({
                let answers = dialog.answers.clone();
                move |yes| answers.borrow_mut().push(yes)
            }),
            window: dialog.window.downgrade(),
            card: dialog.card.root.downgrade(),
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
        screen.set(200);
        assert_eq!(click(ButtonPress, ButtonRelease, true, now, on), NONE);
        assert_eq!(click(TouchBegin, TouchEnd, true, now, on), NONE);
        screen.set(768);
        assert_eq!(click(ButtonPress, ButtonRelease, true, now, on), [true]);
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
    // gtk::init() takes the default main context for good, so ci.yml runs
    // this alone under xvfb with `TUNA_REQUIRE_SHARE_PROMPT=1`; anywhere
    // else it skips.
    #[test]
    fn share_prompter_dialog_on_real_widgets() {
        if std::env::var("TUNA_REQUIRE_SHARE_PROMPT").as_deref() != Ok("1") {
            eprintln!(
                "skipping share_prompter_dialog_on_real_widgets: needs TUNA_REQUIRE_SHARE_PROMPT=1"
            );
            return;
        }
        gtk::init().expect("actual GTK display required");
        shows_the_content();
        refuses_what_does_not_fit();
        shows_long_names_in_full();
        focuses_cancel();
        only_cancels_without_a_press();
        takes_a_key_press_only_after_the_delay();
        takes_a_pointer_press_only_on_the_button_after_the_delay();
        times_out_by_itself();
        offers_and_warns();
        copies_to_the_clipboard();
        println!("SHARE-PROMPT-DIALOG ran");
    }
}
