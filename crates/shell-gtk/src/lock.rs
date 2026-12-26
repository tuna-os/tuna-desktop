//! GNOME 51's lock screen (`unlockDialog.js`) on ext-session-lock-v1.
//!
//! The compositor owns the lock: it decides when the session is locked,
//! draws the blurred, dimmed wallpaper underneath, and runs the
//! authentication conversations (GDM's part). This module draws GNOME's
//! unlock dialog: the clock curtain (clock, date and the hint that fades
//! in once the session is idle) and the unlock prompt, moved between on
//! GNOME's transition by keys, clicks, drags and touchpad swipes and
//! scrolls (`lock_curtain.rs`), and drives GNOME's `AuthPrompt` flow over the
//! control protocol (`tuna-auth-prompt`, shared with the greeter): password and fingerprint side by
//! side, each PAM question in turn, GNOME's messages and Back. When the
//! password conversation is unavailable it falls back to one redacted
//! `Unlock` command. It releases its lock surfaces once the compositor's
//! snapshot says the session is unlocked, never on its own.
//!
//! Measurements are from GNOME Shell 51's own lock screen at 1280x800
//! (docs/gnome-parity.md, states 11 and 11b).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_session_lock as session_lock;
use tuna_auth_prompt::choice_list::ChoiceList;
use tuna_auth_prompt::entry::PromptEntry;
use tuna_auth_prompt::secret_buffer;
use tuna_auth_prompt::web_login::WebLogin;
use tuna_auth_prompt::{AuthMachine, Effect, Host, MessageKind, View};
use tuna_shell_control::{AuthEvent, AuthService};

use crate::grid_animation::Zoom;
use crate::lock_curtain::{self, Curtain, Page, Source};
use crate::lock_notifications::{LockEntry, MediaActions, MediaEntry, NotificationsBox};
use crate::lock_shield::Shield;
use crate::lock_wiggle::Wiggle;
use crate::logic;
use crate::polkit::{detach, LockDialog};
use crate::power::DialogPlace;

/// GNOME's touchpad settings, whose `natural-scroll` turns a swipe's
/// deltas round (swipeTracker.js `TouchpadSwipeGesture`); `None` without
/// the schema, where GNOME's default (natural) holds.
fn touchpad_settings() -> Option<gio::Settings> {
    const SCHEMA: &str = "org.gnome.desktop.peripherals.touchpad";
    gio::SettingsSchemaSource::default()?.lookup(SCHEMA, true)?;
    Some(gio::Settings::new(SCHEMA))
}
/// What the lock screen's notifications show now.
pub type LockNotifications = Rc<dyn Fn() -> Vec<LockEntry>>;
/// The media players the lock screen shows now.
pub type LockMedia = Rc<dyn Fn() -> Vec<MediaEntry>>;

/// Sends a password with the single-password `Unlock`; returns the
/// request id.
pub type SendUnlock = Rc<dyn Fn(String) -> Option<u64>>;

/// The compositor's verification commands (`ControlClient`) and the
/// login-screen setting the flow reads. Each command returns its request
/// id, `None` when it could not be sent.
#[derive(Clone)]
pub struct AuthPort {
    pub unlock: SendUnlock,
    pub begin: Rc<dyn Fn(AuthService) -> Option<u64>>,
    pub answer: Rc<dyn Fn(AuthService, u32, String) -> Option<u64>>,
    pub cancel: Rc<dyn Fn() -> Option<u64>>,
    /// `org.gnome.login-screen enable-fingerprint-authentication`.
    pub fingerprint_enabled: Rc<dyn Fn() -> bool>,
    /// Whether the smart card is offered (`org.gnome.login-screen
    /// enable-smartcard-authentication`).
    pub smartcard_enabled: Rc<dyn Fn() -> bool>,
    /// Whether web login may run (`org.gnome.login-screen
    /// enable-switchable-authentication`).
    pub web_login_enabled: Rc<dyn Fn() -> bool>,
    /// `org.gnome.desktop.screensaver restart-enabled`.
    pub restart_enabled: Rc<dyn Fn() -> bool>,
}

impl Host for AuthPort {
    fn begin(&self, service: AuthService) -> Option<u64> {
        (self.begin)(service)
    }
    fn answer(&self, service: AuthService, sequence: u32, answer: String) -> Option<u64> {
        (self.answer)(service, sequence, answer)
    }
    fn cancel(&self) -> Option<u64> {
        (self.cancel)()
    }
    fn unlock(&self, password: String) -> Option<u64> {
        (self.unlock)(password)
    }
    fn fingerprint_enabled(&self) -> bool {
        (self.fingerprint_enabled)()
    }
    fn smartcard_enabled(&self) -> bool {
        (self.smartcard_enabled)()
    }
    fn web_login_enabled(&self) -> bool {
        (self.web_login_enabled)()
    }
    fn wiggle_ms(&self) -> u64 {
        crate::lock_wiggle::duration_ms()
    }
    fn stall_reset_ms(&self) -> Option<u64> {
        Some(tuna_auth_prompt::LOCK_STALL_RESET_MS)
    }
}

fn trace(line: &str) {
    if std::env::var_os("TUNA_LOCK_TRACE").is_some() {
        // In one piece: the compositor writes to the same log.
        let line = format!("tuna-shell-gtk: {line}\n");
        let _ = std::io::Write::write_all(&mut std::io::stderr(), line.as_bytes());
    }
}

/// Tallest a choice list grows before it scrolls (authList.js keeps its
/// items in a scroll view), pixels.
const CHOICES_MAX_HEIGHT: i32 = 320;

/// What takes the prompt's keys: the entry, or the choice list, web login or
/// parental shield shown in its place.
#[derive(Clone)]
struct PromptInput {
    entry: Rc<PromptEntry>,
    choices: Rc<ChoiceList>,
    web_login: Rc<WebLogin>,
    shield: Rc<Shield>,
}

impl PromptInput {
    /// Whether something stands in the entry's place.
    fn replaced(&self) -> bool {
        self.shield.is_shown() || self.choices.is_shown() || self.web_login.is_shown()
    }

    fn focus(&self) {
        if self.shield.is_shown() {
            self.shield.focus();
        } else if self.choices.is_shown() {
            self.choices.focus();
        } else if self.web_login.is_shown() {
            self.web_login.focus();
        } else {
            self.entry.focus();
        }
    }

    /// Give the focus back to whichever takes input now, if either does.
    fn refocus(&self) {
        if self.replaced() || self.entry.current().is_sensitive() {
            self.focus();
        }
    }
}

/// One monitor's lock window.
struct Screen {
    /// Destroyed after the screen (see [`LockUi::release_screens`]): the
    /// application would otherwise keep it, and with it a stale prompt in
    /// the accessibility tree.
    window: gtk::Window,
    /// The monitor the window covers (`None` only for unassigned test
    /// windows).
    monitor: Option<gtk::gdk::Monitor>,
    curtain: Curtain,
    clock: gtk::Label,
    date: gtk::Label,
    entry: Rc<PromptEntry>,
    input: PromptInput,
    entry_wiggle: Wiggle,
    cancel: gtk::Button,
    next: gtk::Button,
    caps: gtk::Label,
    message: gtk::Label,
    /// GNOME's on-screen keyboard for this prompt (#349), when enabled.
    _keyboard: Option<Rc<tuna_osk::prompt::PromptKeyboard>>,
    message_wiggle: Wiggle,
    /// The clock's hint; the [`lock_curtain::HintWatch`] holds it weakly.
    _hint: Rc<lock_curtain::Hint>,
    #[cfg(test)]
    hint_label: gtk::Label,
    /// The unseen notifications (unlockDialog.js `NotificationsBox`).
    notifications: NotificationsBox,
    /// "Log in as another user" (unlockDialog.js `_otherUserButton`).
    other_user: gtk::Button,
    /// The static power icon, shown while no power row is offered.
    power_icon: gtk::Image,
    /// Toggle that opens the in-surface power rows.
    power_toggle: gtk::ToggleButton,
    power_rows: gtk::Box,
    /// The rows in `power_rows`, each shown while its action is offered.
    power_buttons: Vec<(crate::power::Action, gtk::Button)>,
    /// The end-session confirmation drawn inside the lock surface, over
    /// a shade that covers the rest of it.
    card: gtk::Box,
    card_title: gtk::Label,
    card_body: gtk::Label,
    card_cancel: gtk::Button,
    card_confirm: gtk::Button,
    /// Everything under the shades: it takes no focus while the polkit
    /// dialog is open.
    covered: gtk::Overlay,
    /// The polkit agent's shade, on every monitor while its dialog is open;
    /// one of them holds the dialog's card.
    dialog_shade: gtk::Box,
    auth_menu: AuthMenu,
    /// The methods running beside the prompt (unlockDialog.js
    /// `_authIndicatorButton`).
    auth_indicator: gtk::Revealer,
    /// The bottom corners (`_bottomButtonGroup` holding `other_user`, and
    /// `auth_indicator`), scaled and faded with the prompt.
    #[cfg(test)]
    corners: [Zoom; 2],
}

/// What a key does while the confirmation card is open. The card is
/// modal, as GNOME's dialog is: no key reaches the curtain or the prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CardKey {
    Cancel,
    /// To the other of the card's two buttons, whichever way.
    OtherButton,
    /// The focused button takes it.
    Press,
    Ignore,
}

fn card_key(key: gtk::gdk::Key) -> CardKey {
    use gtk::gdk::Key;
    match key {
        Key::Escape => CardKey::Cancel,
        Key::Tab
        | Key::KP_Tab
        | Key::ISO_Left_Tab
        | Key::Left
        | Key::Right
        | Key::Up
        | Key::Down
        | Key::KP_Left
        | Key::KP_Right
        | Key::KP_Up
        | Key::KP_Down => CardKey::OtherButton,
        Key::Return | Key::KP_Enter | Key::ISO_Enter | Key::space | Key::KP_Space => CardKey::Press,
        _ => CardKey::Ignore,
    }
}

/// authMenuButton.js: "Login Options" at the bottom right and the list of
/// mechanisms above it. The list is part of the lock surface, not a
/// popover: a session-lock surface has no popups.
#[derive(Clone)]
struct AuthMenu {
    button: gtk::ToggleButton,
    list: gtk::Box,
    items: Rc<Vec<(AuthService, gtk::ToggleButton)>>,
}

impl AuthMenu {
    /// unlockDialog.js `PRIMARY_UNLOCK_METHOD_SECTION_NAME`.
    const SECTION: &'static str = "Unlock Options";
    const LABEL: &'static str = "Login Options";

    fn new(select: impl Fn(AuthService) + 'static) -> Self {
        let button = gtk::ToggleButton::new();
        button.set_icon_name("emblem-system-symbolic");
        button.add_css_class("login-dialog-button");
        button.add_css_class("login-dialog-auth-menu-button");
        button.set_tooltip_text(Some(Self::LABEL));
        button.update_property(&[gtk::accessible::Property::Label(Self::LABEL)]);
        button.set_visible(false);
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list.add_css_class("login-dialog-auth-menu-button-popup");
        list.set_halign(gtk::Align::End);
        list.set_visible(false);
        // Holds the popup's inset as a margin (style.css).
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
        rows.add_css_class("login-dialog-auth-menu-list");
        list.append(&rows);
        let heading = gtk::Label::new(Some(Self::SECTION));
        heading.add_css_class("login-dialog-auth-menu-item-section-label");
        rows.append(&heading);
        let select = Rc::new(select);
        // authServicesLegacy.js `Mechanisms`, in order, then SSSD's; the one in use is
        // the pressed one (GNOME's dot).
        let items: Vec<_> = [
            (AuthService::Password, "Password"),
            // One smart card is ever listed: GDM's own, or SSSD's in its place.
            (AuthService::Smartcard, tuna_auth_prompt::SMARTCARD_NAME),
            (AuthService::SssdSmartcard, tuna_auth_prompt::SMARTCARD_NAME),
            (AuthService::Passkey, tuna_auth_prompt::PASSKEY_NAME),
            (AuthService::WebLogin, tuna_auth_prompt::WEB_LOGIN_NAME),
        ]
        .into_iter()
        .map(|(service, name)| {
            let item = gtk::ToggleButton::with_label(name);
            item.add_css_class("flat");
            item.add_css_class("login-dialog-auth-menu-item");
            let select = select.clone();
            item.connect_clicked(move |_| select(service));
            rows.append(&item);
            (service, item)
        })
        .collect();
        {
            let list = list.downgrade();
            button.connect_toggled(move |button| {
                if let Some(list) = list.upgrade() {
                    list.set_visible(button.is_active());
                }
            });
        }
        Self {
            button,
            list,
            items: Rc::new(items),
        }
    }

    fn close(&self) {
        self.button.set_active(false);
    }

    fn is_open(&self) -> bool {
        self.button.is_active()
    }

    /// authMenuButton.js `updateVisibility`: a choice of one is no menu.
    fn apply(&self, mechanisms: &[AuthService], selected: AuthService) {
        let choice = mechanisms.len() > 1;
        self.button.set_visible(choice);
        if !choice {
            self.close();
        }
        for (service, item) in self.items.iter() {
            item.set_visible(mechanisms.contains(service));
            item.set_active(*service == selected);
        }
    }
}

impl Screen {
    /// Show or refresh the end-session confirmation, Cancel holding the
    /// focus as it opens; `None` hides it and lets the prompt have the
    /// focus back.
    fn show_card(&self, card: Option<&crate::power::LockCard>) {
        let was_open = self.card.is_visible();
        let Some(card) = card else {
            self.card.set_visible(false);
            self.sync_modal();
            if was_open {
                self.refocus_prompt();
            }
            return;
        };
        self.card_title.set_text(&card.title);
        self.card_body.set_text(&card.body);
        self.card_confirm.set_label(&card.confirm);
        if !was_open {
            self.card.set_visible(true);
            self.card_cancel.grab_focus();
        }
        self.sync_modal();
    }

    /// Whether the confirmation or the polkit dialog's shade is up.
    fn modal(&self) -> bool {
        self.card.is_visible() || self.dialog_shade.is_visible()
    }

    /// Nothing under an open dialog or behind the shield takes the focus.
    fn sync_modal(&self) {
        let held = self.modal() || self.input.shield.is_shown();
        self.input.choices.hold_focus(held);
        self.input.web_login.hold_focus(held);
        self.covered.set_can_focus(!self.dialog_shade.is_visible());
    }

    /// The prompt has its focus back once nothing modal is over it.
    fn refocus_prompt(&self) {
        if !self.modal() && self.curtain.active() == Page::Prompt {
            self.input.refocus();
        }
    }

    /// Show the shared prompt state on this monitor, behind the parental
    /// shield while the limit is reached.
    fn apply(&self, view: &View, limit_reached: bool) {
        self.input.shield.set_shown(limit_reached);
        self.sync_modal();
        self.entry.set_secret(view.secret);
        self.entry.set_hint(&view.hint);
        // authPrompt.js `_onShowChoiceList`: the list takes the entry's
        // place, and the entry takes nothing while it is up.
        let entry_open = view.sensitive && view.ask.is_none() && !limit_reached;
        if !entry_open && self.entry.has_focus() {
            // `updateSensitivity(false)` gives the focus to the prompt.
            if let Some(root) = self.entry.current().root() {
                root.set_focus(gtk::Widget::NONE);
            }
        }
        self.entry.set_sensitive(entry_open);
        self.next.set_can_target(entry_open);
        self.input.choices.render(view);
        self.input.web_login.render(view);
        let listed = self.input.replaced();
        self.entry_wiggle.set_visible(!listed);
        // authPrompt.js `_updateCancelButton`: Back keeps its room (its
        // spacer-sized well) but is shown, and reachable, only from a
        // second step on. Unmapped, it is also hidden from assistive
        // technologies, which a mapped, transparent button is not (GTK
        // clears the accessible Hidden state on every map).
        self.cancel.set_visible(view.back);
        // `updateEntry`: the caps-lock warning belongs to hidden input.
        self.caps
            .set_visible(view.secret && !listed && caps_locked());
        self.auth_indicator
            .set_reveal_child(view.background_fingerprint);
        let (text, kind) = view
            .message
            .as_ref()
            .map_or(("", None), |(text, kind)| (text.as_str(), Some(*kind)));
        if self.message.label() != text {
            self.message.set_label(text);
        }
        set_class(
            &self.message,
            "login-dialog-message-warning",
            kind == Some(MessageKind::Error),
        );
        set_class(
            &self.message,
            "login-dialog-message-hint",
            kind == Some(MessageKind::Hint),
        );
    }
}

/// authMenuButton.js `AuthMenuButtonIndicator`, as the unlock dialog
/// places it: bottom left (bottom right in RTL), the icon and description
/// of the method that runs beside the prompt, fading over GNOME's
/// `VISIBILITY_ANIMATION_TIME`. Fingerprint is the only such method
/// (authServices.js `RoleProperties`), and with one item GNOME's button
/// opens no menu, so this is a labelled group rather than a button that
/// does nothing.
fn auth_indicator() -> gtk::Revealer {
    let icon = gtk::Image::from_icon_name("fingerprint-auth-symbolic");
    icon.add_css_class("login-dialog-auth-menu-button-indicator-icon");
    let description = gtk::Label::new(Some("Unlock with fingerprint"));
    description.add_css_class("login-dialog-auth-menu-button-indicator-description");
    let methods = gtk::Box::builder()
        .accessible_role(gtk::AccessibleRole::Group)
        .build();
    methods.add_css_class("login-dialog-auth-menu-button-indicator");
    methods.update_property(&[gtk::accessible::Property::Label(
        "Background Authentication Methods",
    )]);
    methods.append(&icon);
    methods.append(&description);
    gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::Crossfade)
        .transition_duration(200)
        .child(&methods)
        .build()
}

/// `child` in a bottom corner of the lock window, drawn scaled about its
/// centre and faded (unlockDialog.js `_setTransitionProgress`).
fn corner(child: &impl IsA<gtk::Widget>, side: gtk::Align) -> Zoom {
    let corner = Zoom::new(child);
    corner.set_halign(side);
    corner.set_valign(gtk::Align::End);
    corner.set_can_target(false);
    corner
}

fn set_class(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if on {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}

fn caps_locked() -> bool {
    gtk::gdk::Display::default()
        .and_then(|d| d.default_seat())
        .and_then(|s| s.keyboard())
        .is_some_and(|k| k.is_caps_locked())
}

pub struct LockUi {
    app: gtk::Application,
    instance: session_lock::Instance,
    port: AuthPort,
    auth: RefCell<AuthMachine>,
    /// Widgets are being updated from the machine: their own change
    /// signals are not input.
    applying: Cell<bool>,
    screens: RefCell<Vec<Screen>>,
    /// A lock was asked of the compositor and not yet released.
    requested: Cell<bool>,
    /// The compositor's lock flag as last synced: a refused lock request
    /// is retried only while it still says locked.
    wants_lock: Cell<bool>,
    /// Refused lock requests since the last granted one, for the backoff.
    lock_attempts: Cell<u32>,
    /// A retry is scheduled.
    retry_pending: Cell<bool>,
    connection_generation: Cell<Option<u64>>,
    clock_format: Box<dyn Fn() -> logic::ClockFormat>,
    /// Wakes the clock on the minute while the lock screens are up.
    wall_clock: RefCell<Option<crate::wall_clock::WallClock>>,
    /// GNOME's on-screen keyboard, whose lock-screen keys edit only the
    /// unlock prompt (#349).
    osk: RefCell<Option<Rc<crate::osk::Osk>>>,
    /// What the clocks' hints follow (idle time, power save, touch-mode,
    /// the chosen mechanism).
    hints: Rc<lock_curtain::HintWatch>,
    /// The display's monitor list while the lock screens are up, with
    /// the `items-changed` handler that keeps one screen per monitor.
    monitors_watch: RefCell<Option<(gtk::gio::ListModel, glib::SignalHandlerId)>>,
    /// A [`LockUi::follow_monitors`] pass is under way, and the monitor
    /// list changed again during it.
    following: Cell<bool>,
    refollow: Cell<bool>,
    /// Where the notifications box reads what to show (#348).
    notifications: RefCell<Option<LockNotifications>>,
    /// What the lock screens list now; `None` until the first fill.
    shown_entries: RefCell<Option<Vec<LockEntry>>>,
    /// Wakes the blanked screen for a notification (#348).
    wake: RefCell<Option<Rc<dyn Fn()>>>,
    /// Where the notifications box reads its media players, and how its
    /// controls reach them (#348).
    media: RefCell<Option<(LockMedia, MediaActions)>>,
    /// AccountsService and seat facts for the other-user button; none in
    /// a nested session, which has no GDM to switch to.
    user_switch: Option<Rc<crate::user_switch::Availability>>,
    /// The session's power plumbing for the lock-screen power rows.
    power_ui: RefCell<Option<Rc<crate::power::PowerUi>>>,
    /// The open end-session confirmation, for a lock screen that comes up
    /// while it is open (a monitor plugged in, a lock granted again).
    open_card: RefCell<Option<crate::power::LockCard>>,
    /// The polkit agent's open dialog, likewise.
    open_dialog: RefCell<Option<LockDialog>>,
    /// The parental limit is reached: the shield is up.
    parental_limit: Cell<bool>,
    /// Asks a parent for more time.
    request_extension: RefCell<Option<Rc<dyn Fn()>>>,
}

impl LockUi {
    pub fn new(
        app: &gtk::Application,
        port: AuthPort,
        clock_format: Box<dyn Fn() -> logic::ClockFormat>,
    ) -> Rc<Self> {
        let multiplier = tuna_auth_prompt::parse_message_multiplier(
            std::env::var("GDM_MESSAGE_TIME_MULTIPLIER").ok().as_deref(),
        );
        let ui = Rc::new(Self {
            app: app.clone(),
            instance: session_lock::Instance::new(),
            port,
            auth: RefCell::new(AuthMachine::new(multiplier)),
            applying: Cell::new(false),
            screens: RefCell::new(Vec::new()),
            requested: Cell::new(false),
            wants_lock: Cell::new(false),
            lock_attempts: Cell::new(0),
            retry_pending: Cell::new(false),
            connection_generation: Cell::new(None),
            clock_format,
            wall_clock: RefCell::new(None),
            osk: RefCell::new(None),
            hints: lock_curtain::HintWatch::new(),
            monitors_watch: RefCell::new(None),
            following: Cell::new(false),
            refollow: Cell::new(false),
            notifications: RefCell::new(None),
            shown_entries: RefCell::new(None),
            wake: RefCell::new(None),
            media: RefCell::new(None),
            user_switch: (!crate::power::is_nested()).then(crate::user_switch::Availability::new),
            power_ui: RefCell::new(None),
            open_card: RefCell::new(None),
            open_dialog: RefCell::new(None),
            parental_limit: Cell::new(false),
            request_extension: RefCell::new(None),
        });
        if let Some(settings) = crate::power::restart_settings() {
            use gio::prelude::SettingsExt;
            let weak = Rc::downgrade(&ui);
            settings.connect_changed(Some(crate::power::KEY_RESTART_ENABLED), move |_, _| {
                if let Some(ui) = weak.upgrade() {
                    ui.power_rule_changed();
                }
            });
            std::mem::forget(settings);
        }
        if let Some(lockdown) = crate::lockdown::settings() {
            use gio::prelude::SettingsExt;
            let weak = Rc::downgrade(&ui);
            lockdown.connect_changed(Some("disable-log-out"), move |_, _| {
                if let Some(ui) = weak.upgrade() {
                    ui.power_rule_changed();
                }
            });
            std::mem::forget(lockdown);
        }
        if let Some(availability) = &ui.user_switch {
            use gio::prelude::SettingsExt;
            let weak = Rc::downgrade(&ui);
            availability.connect_changed(Rc::new(move || {
                if let Some(ui) = weak.upgrade() {
                    ui.sync_other_user();
                }
            }));
            availability.start();
            // Follow `disable-user-switching` and `user-switch-enabled` live
            // while locked (unlockDialog.js `_updateUserSwitchVisibility`).
            if let Some(lockdown) = crate::lockdown::settings() {
                let weak = Rc::downgrade(&ui);
                lockdown.connect_changed(
                    Some(crate::lockdown::KEY_DISABLE_USER_SWITCHING),
                    move |_, _| {
                        if let Some(ui) = weak.upgrade() {
                            ui.sync_other_user();
                        }
                    },
                );
                std::mem::forget(lockdown);
            }
            if let Some(screensaver) = crate::user_switch::screensaver_settings() {
                let weak = Rc::downgrade(&ui);
                screensaver.connect_changed(
                    Some(crate::user_switch::KEY_USER_SWITCH_ENABLED),
                    move |_, _| {
                        if let Some(ui) = weak.upgrade() {
                            ui.sync_other_user();
                        }
                    },
                );
                std::mem::forget(screensaver);
            }
        }
        {
            // A refused request (ext_session_lock_v1.finished) leaves the
            // session locked without a prompt unless the shell asks again:
            // retry with backoff while the compositor still says locked.
            let weak = Rc::downgrade(&ui);
            ui.instance.connect_failed(move |_| {
                eprintln!("tuna-shell-gtk: the compositor refused the session lock");
                if let Some(ui) = weak.upgrade() {
                    ui.release_screens();
                    ui.requested.set(false);
                    ui.retry_lock();
                }
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            ui.instance.connect_locked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.lock_attempts.set(0);
                }
            });
        }
        {
            let weak = Rc::downgrade(&ui);
            ui.instance.connect_unlocked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.auth.borrow_mut().forget();
                    ui.release_screens();
                }
            });
        }
        ui
    }

    /// Mutter's seat touch-mode changed: the hints say what it asks.
    pub fn set_touch_mode(&self, touch_mode: bool) {
        self.hints.set_touch_mode(touch_mode);
    }

    /// Give each lock window GNOME's on-screen keyboard for its prompt.
    pub fn set_osk(&self, osk: Rc<crate::osk::Osk>) {
        *self.osk.borrow_mut() = Some(osk);
    }

    /// Read the lock screen's notifications from `source`.
    pub fn set_notifications(&self, source: LockNotifications) {
        *self.notifications.borrow_mut() = Some(source);
    }

    /// Bring every lock screen's notifications up to date: an arrival, a
    /// banner seen, or a notification policy key (GNOME's
    /// `NotificationsBox` follows its sources' counts and policies live).
    pub fn refresh_notifications(&self) {
        let screens = self.screens.borrow();
        if screens.is_empty() {
            return;
        }
        let Some(source) = self.notifications.borrow().clone() else {
            return;
        };
        // The boxes' fill is the lock's, not one monitor's: hidden and
        // newly plugged screens' boxes follow what was built before.
        let entries = crate::lock_notifications::keep_fill(
            self.shown_entries.borrow().as_deref().unwrap_or_default(),
            &source(),
        );
        for screen in screens.iter() {
            screen.notifications.show(&entries);
        }
        drop(screens);
        // The fill as the lock screen comes up wakes nothing (GNOME's
        // `initial` sources); later arrivals and count changes do.
        let wakes = self
            .shown_entries
            .borrow()
            .as_deref()
            .is_some_and(|previous| crate::lock_notifications::wakes_screen(previous, &entries));
        *self.shown_entries.borrow_mut() = Some(entries);
        if wakes {
            let wake = self.wake.borrow().clone();
            if let Some(wake) = wake {
                wake();
            }
        }
    }

    /// Call `wake` when a notification should wake the locked screen
    /// (unlockDialog.js `_wakeUpScreenForSource`, #348).
    pub fn set_wake(&self, wake: Rc<dyn Fn()>) {
        *self.wake.borrow_mut() = Some(wake);
    }

    /// Read the lock screen's media players from `source`; `act` drives
    /// one by its bus name.
    pub fn set_media(&self, source: LockMedia, act: MediaActions) {
        *self.media.borrow_mut() = Some((source, act));
    }

    /// Bring every lock screen's media players up to date (GNOME's
    /// `MediaMessage` follows its player and its policy live).
    pub fn refresh_media(&self) {
        let screens = self.screens.borrow();
        if screens.is_empty() {
            return;
        }
        let Some((source, act)) = self.media.borrow().clone() else {
            return;
        };
        let players = source();
        for screen in screens.iter() {
            screen.notifications.show_media(&players, &act);
        }
    }

    /// Drop every lock window. Their entries are wiped at once, which is
    /// no input; the windows are destroyed from the main loop afterwards.
    /// gtk4-session-lock emits `::unlocked` (and `::failed`) before it
    /// sends `ext_session_lock_v1.unlock_and_destroy`
    /// (`gtk_session_lock_instance_unlock`), so destroying them here would
    /// tear the lock surfaces down while the session is still locked.
    fn release_screens(&self) {
        if let Some((monitors, handler)) = self.monitors_watch.take() {
            monitors.disconnect(handler);
        }
        let screens = std::mem::take(&mut *self.screens.borrow_mut());
        let windows: Vec<gtk::Window> = screens.iter().map(|s| s.window.clone()).collect();
        let was_applying = self.applying.replace(true);
        drop(screens);
        self.applying.set(was_applying);
        self.wall_clock.take();
        self.hints.disarm();
        self.shown_entries.take();
        glib::idle_add_local_once(move || {
            for window in windows {
                window.destroy();
            }
        });
    }

    /// Follow the compositor's lock flag: lock when it says locked,
    /// release when it says unlocked.
    pub fn sync(self: &Rc<Self>, locked: bool) {
        self.wants_lock.set(locked);
        if !locked {
            self.lock_attempts.set(0);
        }
        if locked && !self.requested.get() {
            self.requested.set(true);
            if !self.instance.lock() {
                eprintln!("tuna-shell-gtk: session lock unavailable");
                return;
            }
            // One lock window per monitor, assigned right after lock()
            // (gtk4-layer-shell 1.1's contract), and for each monitor
            // plugged in while locked: GNOME's unlock dialog follows
            // `monitors-changed` (unlockDialog.js `_updateBackgrounds`),
            // and ext-session-lock-v1 wants a lock surface on every output.
            let Some(display) = gtk::gdk::Display::default() else {
                return;
            };
            let monitors = display.monitors();
            let weak = Rc::downgrade(self);
            let handler = monitors.connect_items_changed(move |_, _, _, _| {
                if let Some(ui) = weak.upgrade() {
                    ui.follow_monitors();
                }
            });
            *self.monitors_watch.borrow_mut() = Some((monitors, handler));
            self.follow_monitors();
            self.refresh_clock();
            self.hints.arm();
            self.refresh_notifications();
            self.refresh_media();
            let weak = Rc::downgrade(self);
            *self.wall_clock.borrow_mut() =
                Some(crate::wall_clock::WallClock::new(false, move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.refresh_clock();
                    }
                }));
        } else if !locked && self.requested.get() {
            self.requested.set(false);
            self.instance.unlock();
        }
    }

    /// One lock window per monitor in the display's list: a window for
    /// each monitor without one, and the window of each monitor gone
    /// dropped (its lock surface with it), the way GNOME's unlock dialog
    /// rebuilds its per-monitor backgrounds on `monitors-changed`
    /// (unlockDialog.js `_updateBackgrounds`). Windows whose monitor
    /// stays are left alone, so the prompt being answered keeps its text
    /// and focus.
    fn follow_monitors(self: &Rc<Self>) {
        // Mapping a lock window round-trips the display
        // (gtk4-layer-shell's `lock_surface_map`), which can add or remove
        // a monitor under us: that change is followed once this pass ends,
        // never by a nested pass that would cover a monitor twice.
        if self.following.replace(true) {
            self.refollow.set(true);
            return;
        }
        loop {
            self.refollow.set(false);
            self.follow_monitors_once();
            if !self.refollow.get() {
                break;
            }
        }
        self.following.set(false);
    }

    fn follow_monitors_once(self: &Rc<Self>) {
        // Released (the lock failed or ended) since the change came in.
        let released = || self.monitors_watch.borrow().is_none();
        let Some(display) = gtk::gdk::Display::default().filter(|_| !released()) else {
            return;
        };
        let list = display.monitors();
        let monitors: Vec<gtk::gdk::Monitor> = (0..list.n_items())
            .filter_map(|i| list.item(i).and_then(|m| m.downcast().ok()))
            .collect();
        let covered: Vec<Option<gtk::gdk::Monitor>> = self
            .screens
            .borrow()
            .iter()
            .map(|s| s.monitor.clone())
            .collect();
        let (gone, added) = logic::lock_monitors_changed(&covered, &monitors);
        if !gone.is_empty() {
            let dropped: Vec<Screen> = {
                let mut screens = self.screens.borrow_mut();
                gone.iter().rev().map(|&i| screens.remove(i)).collect()
            };
            let windows: Vec<gtk::Window> = dropped.iter().map(|s| s.window.clone()).collect();
            let was_applying = self.applying.replace(true);
            drop(dropped);
            self.applying.set(was_applying);
            // Out of the display's own signal emission.
            glib::idle_add_local_once(move || {
                for window in windows {
                    window.destroy();
                }
            });
        }
        for monitor in &added {
            if released() {
                return;
            }
            // Unplugged while an earlier window of this pass mapped.
            if !monitor.is_valid() {
                continue;
            }
            let window = self.screen(Some(&self.app.clone()), Some(monitor));
            self.instance.assign_window_to_monitor(&window, monitor);
            window.present();
        }
        if !added.is_empty() {
            self.refresh_clock();
        }
        // Its monitor may be the one that went.
        self.place_dialog();
        if !gone.is_empty() || !added.is_empty() {
            let connectors = |list: &[gtk::gdk::Monitor]| {
                list.iter()
                    .map(|m| {
                        m.connector()
                            .map_or_else(|| "?".to_owned(), |c| c.to_string())
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            };
            trace(&format!(
                "lock screens follow monitors: added [{}], removed {}, now {}",
                connectors(&added),
                gone.len(),
                self.screens.borrow().len()
            ));
        }
    }

    /// Ask for the lock again after a refusal, once the backoff for this
    /// attempt has passed, if the compositor still says locked by then.
    fn retry_lock(self: &Rc<Self>) {
        if self.retry_pending.replace(true) {
            return;
        }
        let attempt = self.lock_attempts.get();
        self.lock_attempts.set(attempt.saturating_add(1));
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(lock_retry_delay(attempt), move || {
            if let Some(ui) = weak.upgrade() {
                ui.retry_pending.set(false);
                if ui.wants_lock.get() {
                    ui.sync(true);
                }
            }
        });
    }

    /// A transport generation change aborts local entry only. It never releases
    /// the lock surface; only the authoritative locked=false state does that.
    /// The old connection's conversations went with it; verification begins
    /// again once the new one can carry it ([`LockUi::resume_verification`]).
    pub fn sync_connection_generation(self: &Rc<Self>, generation: Option<u64>) {
        if !generation_changed(&self.connection_generation, generation) {
            return;
        }
        for screen in self.screens.borrow().iter() {
            screen.curtain.show_page(Page::Prompt);
        }
        self.drive(|auth, port| auth.reconnected(port));
    }

    /// The connection carries authentication (a current snapshot): begin
    /// what a reconnect or an unsendable begin left waiting, if the prompt
    /// is up.
    pub fn resume_verification(self: &Rc<Self>) {
        if self.auth.borrow().wants_resume() && self.prompt_up() {
            self.drive(|auth, port| auth.resume(port));
        }
    }

    /// A command result: the end of a conversation, or of a
    /// single-password unlock, when it is one of ours.
    pub fn command_result(self: &Rc<Self>, id: u64, applied: bool) {
        self.drive(|auth, port| {
            auth.result(port, id, applied);
        });
    }

    /// One step of a conversation (`Handled::AuthEvent`).
    pub fn auth_event(self: &Rc<Self>, request: u64, service: AuthService, event: &AuthEvent) {
        self.drive(|auth, port| auth.event(port, request, service, event));
    }

    /// Clock and date, as GNOME's UnlockDialogClock shows them (on each
    /// minute while locked, and when the clock format changes).
    pub fn refresh_clock(&self) {
        let now = crate::wall_clock::now().datetime();
        let time = logic::lock_clock_text(&now, (self.clock_format)());
        let date = logic::lock_date_text(now.date());
        for screen in self.screens.borrow().iter() {
            screen.clock.set_label(&time);
            screen.date.set_label(&date);
        }
    }

    /// A smart card came or went (gsd-smartcard).
    pub fn smartcard_changed(self: &Rc<Self>, inserted: bool) {
        self.drive(|auth, port| auth.smartcard_changed(port, inserted));
    }

    /// A mechanism was chosen in Login Options (`_selectAuthMechanism`):
    /// the menu closes and the prompt goes on with it, or with the old one
    /// when the choice was refused.
    fn select_mechanism(self: &Rc<Self>, service: AuthService) {
        for screen in self.screens.borrow().iter() {
            screen.auth_menu.close();
        }
        self.drive(|auth, port| auth.select(port, service));
        for screen in self.screens.borrow().iter() {
            if screen.curtain.active() == Page::Prompt {
                self.refocus_input(&screen.input);
            }
        }
    }

    /// Run one input through the authentication machine, then show the
    /// result on every monitor.
    fn drive<R>(self: &Rc<Self>, input: impl FnOnce(&mut AuthMachine, &AuthPort) -> R) -> R {
        let result = input(&mut self.auth.borrow_mut(), &self.port);
        self.render();
        result
    }

    fn render(self: &Rc<Self>) {
        let (view, effects, mechanisms, selected, verifying) = {
            let mut auth = self.auth.borrow_mut();
            (
                auth.view(),
                auth.take_effects(),
                auth.mechanisms(&self.port),
                auth.selected(),
                auth.verifying(),
            )
        };
        // unlockDialog.js `_selectAuthMechanism`, `selectAuthHint`. Going
        // back to the clock deselects the mechanism but, as in GNOME, keeps
        // its hint until the next prompt begins with the password.
        if verifying {
            self.hints.set_auth_hint(match selected {
                AuthService::Smartcard | AuthService::SssdSmartcard => {
                    Some(tuna_auth_prompt::SMARTCARD_CLOCK_HINT)
                }
                _ => None,
            });
        }
        let limit_reached = self.parental_limit.get();
        let was_applying = self.applying.replace(true);
        {
            let screens = self.screens.borrow();
            for screen in screens.iter() {
                screen.apply(&view, limit_reached);
                screen.auth_menu.apply(self.offered(&mechanisms), selected);
            }
            for effect in effects {
                match effect {
                    Effect::Timer { token, ms } => {
                        let weak = Rc::downgrade(self);
                        glib::timeout_add_local_once(
                            std::time::Duration::from_millis(ms),
                            move || {
                                if let Some(ui) = weak.upgrade() {
                                    ui.drive(|auth, port| auth.timeout(port, token));
                                }
                            },
                        );
                    }
                    Effect::ClearEntry => {
                        for screen in screens.iter() {
                            screen.entry.clear();
                        }
                    }
                    // The entry is not there to take it, and a control
                    // focused beside the shield keeps it.
                    Effect::Focus if limit_reached => {}
                    Effect::Focus => {
                        for screen in screens.iter() {
                            if view.sensitive && screen.curtain.active() == Page::Prompt {
                                self.focus_input(&screen.input);
                            }
                        }
                    }
                    Effect::WiggleEntry => {
                        for screen in screens.iter() {
                            screen.entry_wiggle.start();
                        }
                    }
                    Effect::WiggleMessage => {
                        for screen in screens.iter() {
                            screen.message_wiggle.start();
                        }
                    }
                    // GNOME's assertive notification, once (every monitor
                    // shows the same message).
                    // Behind the shield the message is not shown either.
                    Effect::Announce(_) if limit_reached => {}
                    Effect::Announce(text) => {
                        let screen = screens
                            .iter()
                            .find(|s| s.curtain.active() == Page::Prompt)
                            .or_else(|| screens.first());
                        if let Some(screen) = screen {
                            crate::accessibility::announce_at(
                                &screen.message,
                                &text,
                                gtk::AccessibleAnnouncementPriority::High,
                            );
                        }
                    }
                    Effect::ShowPrompt => {
                        for screen in screens.iter() {
                            screen.curtain.show_page(Page::Prompt);
                        }
                    }
                    Effect::Trace(line) => trace(&line),
                    // The unlock dialog always retries (`can_retry`'s
                    // default), so it is never done trying.
                    Effect::GiveUp => {}
                }
            }
        }
        self.applying.set(was_applying);
    }

    /// unlockDialog.js `_updateUserSwitchVisibility`, for a screen whose
    /// prompt is (`prompt_shown`) or is not on screen.
    fn other_user_visible(&self, prompt_shown: bool) -> bool {
        self.user_switch.as_ref().is_some_and(|availability| {
            crate::user_switch::other_user_visible(
                crate::lockdown::read().entry_visibility().user_switch,
                &availability.facts(),
                crate::user_switch::screensaver_user_switch_enabled(),
                prompt_shown,
            )
        })
    }

    /// Hand the lock screen the session's power plumbing.
    pub fn set_power_ui(self: &Rc<Self>, power_ui: Rc<crate::power::PowerUi>) {
        let weak = Rc::downgrade(self);
        power_ui.set_lock_card_host(Rc::new(move |card| {
            weak.upgrade()
                .map_or(DialogPlace::Overlay, |ui| ui.set_card(card))
        }));
        *self.power_ui.borrow_mut() = Some(power_ui);
        self.sync_power_menu();
    }

    /// A key that decides what the lock screen offers has changed: its rows
    /// and an open confirmation follow.
    fn power_rule_changed(&self) {
        self.sync_power_menu();
        let power = self.power_ui.borrow().clone();
        if let Some(power) = power {
            power.lock_rule_changed();
        }
    }

    /// [`crate::power::lock_card_allowed`], read live.
    fn card_allowed(&self, action: crate::power::Action) -> bool {
        crate::power::lock_card_allowed(
            action,
            (self.port.restart_enabled)(),
            crate::lockdown::read().entry_visibility().log_out,
        )
    }

    /// Show, refresh or hide the end-session confirmation on every lock
    /// surface, and say where it is seen. One the lock screen may not show
    /// waits for the unlock.
    fn set_card(&self, card: Option<crate::power::LockCard>) -> DialogPlace {
        let screens = self.screens.borrow();
        let allowed = card.as_ref().is_none_or(|c| self.card_allowed(c.action));
        let place = if !screens.is_empty() && allowed {
            DialogPlace::LockScreen
        } else if !screens.is_empty() || self.wants_lock.get() {
            DialogPlace::Nowhere
        } else {
            DialogPlace::Overlay
        };
        *self.open_card.borrow_mut() = card.filter(|_| allowed && place != DialogPlace::Overlay);
        let card = self.open_card.borrow();
        let was_open = self.card_open();
        if card.is_some() && !was_open {
            self.close_power_rows();
        }
        for screen in screens.iter() {
            screen.show_card(card.as_ref());
        }
        if card.is_none() && was_open {
            self.focus_dialog();
        }
        place
    }

    /// What the parental shield's Ignore does: ask a parent for more time.
    pub fn set_extension_request(&self, request: Rc<dyn Fn()>) {
        *self.request_extension.borrow_mut() = Some(request);
    }

    pub fn parental_limit(&self) -> bool {
        self.parental_limit.get()
    }

    /// Show the parental shield in the prompt's place on every monitor while
    /// the parental limit is reached, and give the prompt back after.
    ///
    /// authPrompt.js `setAuthBlocked`. A verification under way goes on
    /// underneath: the compositor refuses to unlock whatever it says.
    pub fn set_parental_limit(self: &Rc<Self>, reached: bool) {
        if self.parental_limit.replace(reached) == reached {
            return;
        }
        for screen in self.screens.borrow().iter() {
            screen.entry.clear();
        }
        if !reached && self.prompt_up() {
            // A new prompt, with nothing left of the last one.
            self.drive(|auth, port| {
                auth.stop(port);
                auth.show_prompt(port, false);
            });
        } else {
            self.render();
        }
        for screen in self.screens.borrow().iter() {
            screen.refocus_prompt();
        }
    }

    /// The mechanisms Login Options lists: none behind the shield, which
    /// hides the menu.
    fn offered<'a>(&self, mechanisms: &'a [AuthService]) -> &'a [AuthService] {
        if self.parental_limit.get() {
            &[]
        } else {
            mechanisms
        }
    }

    /// Ignore was pressed.
    fn ignore_limit(&self) {
        let request = self.request_extension.borrow().clone();
        if let Some(request) = request.filter(|_| self.parental_limit.get()) {
            request();
        }
    }

    /// Host the polkit agent's dialog while the session is locked.
    pub fn host_polkit(self: &Rc<Self>, agent: &crate::polkit::PolkitAgent) {
        let weak = Rc::downgrade(self);
        agent.set_lock_dialog_host(Rc::new(move |dialog| {
            if let Some(ui) = weak.upgrade() {
                ui.set_dialog(dialog);
            }
        }));
    }

    /// Show the polkit agent's dialog, or give it the focus again; `None`
    /// takes it away and the prompt has the focus back.
    fn set_dialog(&self, dialog: Option<LockDialog>) {
        let opening = dialog.is_some();
        let was = self.open_dialog.replace(dialog);
        if !opening && was.is_none() {
            return;
        }
        if was.is_none() {
            self.close_power_rows();
        }
        if let Some(was) = was.filter(|_| !opening) {
            detach(&was.card);
        }
        self.place_dialog();
        if opening {
            self.focus_dialog();
        } else {
            for screen in self.screens.borrow().iter() {
                screen.refocus_prompt();
            }
        }
    }

    /// Shade every lock screen under the open polkit dialog and draw its
    /// card on one: the one with the keyboard (the compositor gives it to
    /// the primary monitor's lock surface, wherever the clicks go), else
    /// where the card is, else the one whose prompt is up, else the first.
    /// Without a lock screen the dialog waits for the next one.
    fn place_dialog(&self) {
        let dialog = self.open_dialog.borrow().clone();
        let screens = self.screens.borrow();
        for screen in screens.iter() {
            screen.dialog_shade.set_visible(dialog.is_some());
            screen.sync_modal();
        }
        let Some(dialog) = dialog else { return };
        let find = |is: &dyn Fn(&Screen) -> bool| screens.iter().find(|s| is(s));
        let host = find(&|s| s.window.is_active())
            .or_else(|| find(&|s| dialog.card.is_ancestor(&s.dialog_shade)))
            .or_else(|| find(&|s| s.curtain.active() == Page::Prompt))
            .or_else(|| screens.first());
        let Some(host) = host else { return };
        if !dialog.card.is_ancestor(&host.dialog_shade) {
            detach(&dialog.card);
            host.dialog_shade.append(&dialog.card);
            self.focus_dialog();
        }
    }

    /// The polkit dialog's entry takes the focus, unless the end-session
    /// confirmation is over it.
    fn focus_dialog(&self) {
        if let Some(dialog) = self.open_dialog.borrow().as_ref() {
            if !self.card_open() {
                dialog.entry.grab_focus();
            }
        }
    }

    fn cancel_dialog(&self) {
        let dialog = self.open_dialog.borrow().clone();
        if let Some(dialog) = dialog {
            (dialog.cancel)();
        }
    }

    /// Whether the end-session confirmation or the polkit dialog has the
    /// lock screen's input.
    fn modal_open(&self) -> bool {
        self.screens.borrow().iter().any(Screen::modal)
    }

    /// The prompt's entry, or the choice list or web login in its place,
    /// takes the focus, unless a dialog is open and holds it.
    fn focus_input(&self, input: &PromptInput) {
        if !self.modal_open() {
            input.focus();
        }
    }

    /// [`PromptInput::refocus`], under the same rule.
    fn refocus_input(&self, input: &PromptInput) {
        if !self.modal_open() {
            input.refocus();
        }
    }

    fn cancel_card(&self) {
        let power = self.power_ui.borrow().clone();
        if let Some(power) = power {
            power.cancel_from_lock();
        }
    }

    fn card_open(&self) -> bool {
        self.screens.borrow().iter().any(|s| s.card.is_visible())
    }

    fn rows_open(&self) -> bool {
        self.screens
            .borrow()
            .iter()
            .any(|s| s.power_rows.is_visible())
    }

    /// Close the power rows on every monitor.
    fn close_power_rows(&self) {
        for screen in self.screens.borrow().iter() {
            screen.power_toggle.set_active(false);
            screen.power_rows.set_visible(false);
        }
    }

    /// Whether `action` has a row now (`power::lock_power_action_visible`,
    /// systemActions.js 51 while locked), read live.
    fn power_action_visible(&self, action: crate::power::Action) -> bool {
        self.power_ui.borrow().as_ref().is_some_and(|ui| {
            crate::power::lock_power_action_visible(
                action,
                (self.port.restart_enabled)(),
                ui.actions(),
                crate::lockdown::read().entry_visibility().log_out,
            )
        })
    }

    fn sync_power_menu(&self) {
        let visible = self.power_ui.borrow().as_ref().is_some_and(|ui| {
            crate::power::lock_power_actions_visible(
                (self.port.restart_enabled)(),
                ui.actions(),
                crate::lockdown::read().entry_visibility().log_out,
            )
        });
        for screen in self.screens.borrow().iter() {
            screen.power_icon.set_visible(!visible);
            screen.power_toggle.set_visible(visible);
            for (action, row) in &screen.power_buttons {
                row.set_visible(self.power_action_visible(*action));
            }
            if !visible {
                screen.power_toggle.set_active(false);
                screen.power_rows.set_visible(false);
            }
        }
    }

    /// A power row was chosen: close the rows, re-check the rule, then
    /// run the action through the existing end-session plumbing.
    fn power_row_clicked(self: &Rc<Self>, action: crate::power::Action) {
        self.close_power_rows();
        if !self.power_action_visible(action) {
            self.sync_power_menu();
            return;
        }
        let ui = self.power_ui.borrow().clone();
        if let Some(ui) = ui {
            ui.activate(action);
        }
    }

    fn sync_other_user(&self) {
        for screen in self.screens.borrow().iter() {
            screen
                .other_user
                .set_visible(self.other_user_visible(screen.curtain.prompt_shown()));
        }
    }

    /// unlockDialog.js `_otherUserClicked`: libgdm's
    /// `goto_login_session_sync`, then the prompt is cancelled. The rule
    /// is re-read first, so a stale button cannot bypass it. The session
    /// stays locked.
    fn other_user_clicked(self: &Rc<Self>) {
        if !self.other_user_visible(self.prompt_up()) {
            eprintln!("tuna-shell-gtk: switch user is not available");
            self.sync_other_user();
            return;
        }
        crate::user_switch::goto_login_session();
        self.cancel_prompt();
    }

    fn prompt_up(&self) -> bool {
        self.screens
            .borrow()
            .iter()
            .any(|s| s.curtain.active() == Page::Prompt)
    }

    /// The prompt page comes up on one monitor (unlockDialog.js
    /// `_showPrompt`), a printable key that lifted it starting the
    /// answer (`startPreemptiveInput`).
    fn lift(self: &Rc<Self>, curtain: &Curtain, input: &PromptInput, preemptive: Option<char>) {
        self.close_power_rows();
        // The shield takes no text.
        let preemptive = preemptive.filter(|_| !self.parental_limit.get());
        curtain.show_page(Page::Prompt);
        self.drive(|auth, port| auth.show_prompt(port, preemptive.is_some()));
        self.focus_input(input);
        // Nor does a list or web login still up.
        if let Some(c) = preemptive.filter(|_| !input.replaced()) {
            // `startPreemptiveInput(unichar)`: inserted after the reset, at
            // the end of whatever the reset kept.
            let editable = input.entry.editable();
            let mut position = editable.text().chars().count() as i32;
            editable.insert_text(&c.to_string(), &mut position);
            editable.set_position(position);
        }
    }

    /// Back or Escape (authPrompt.js `cancel`): a later step goes back to
    /// the first; otherwise the clock comes back. No step shows behind the
    /// shield, so from there it is always the clock.
    fn cancel_prompt(self: &Rc<Self>) {
        self.close_power_rows();
        let limit_reached = self.parental_limit.get();
        let clock = self.drive(|auth, port| {
            if limit_reached {
                auth.stop(port);
            }
            limit_reached || auth.cancel(port)
        });
        if clock {
            for screen in self.screens.borrow().iter() {
                screen.curtain.show_page(Page::Clock);
            }
        }
    }

    /// Enter or Submit on an entry; the shield takes no answer.
    fn submit(self: &Rc<Self>, text: String) {
        if self.parental_limit.get() {
            return;
        }
        self.drive(|auth, port| auth.submit(port, text));
    }

    /// Build one monitor's lock window: GNOME's unlock-screen top bar
    /// over the clock curtain and the prompt.
    fn screen(
        self: &Rc<Self>,
        app: Option<&gtk::Application>,
        monitor: Option<&gtk::gdk::Monitor>,
    ) -> gtk::Window {
        let window = gtk::Window::new();
        if let Some(app) = app {
            window.set_application(Some(app));
        }
        window.add_css_class("tuna-lock");
        window.set_title(Some("Lock Screen"));
        // Its own window group: GTK sends a group's key and button
        // events to the group's grab widget, and an open panel menu
        // (autohide popover) holds that grab in the default group, so
        // the lock screen would never hear a key until the menu closed.
        gtk::WindowGroup::new().add_window(&window);

        // The clock page (unlock-dialog-clock).
        let clock = gtk::Label::new(None);
        clock.add_css_class("unlock-dialog-clock-time");
        let date = gtk::Label::new(None);
        date.add_css_class("unlock-dialog-clock-date");
        // GNOME's hint: transparent until the session has been idle for
        // HINT_TIMEOUT, then faded in (`UnlockDialogClock`).
        let hint = gtk::Label::new(None);
        hint.add_css_class("unlock-dialog-clock-hint");
        hint.set_halign(gtk::Align::Center);
        let hint_fade = lock_curtain::Hint::new(&hint, false);
        self.hints.add(&hint_fade);
        let clock_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        clock_box.add_css_class("unlock-dialog-clock");
        clock_box.set_halign(gtk::Align::Center);
        clock_box.set_valign(gtk::Align::Start);
        clock_box.append(&clock);
        clock_box.append(&date);
        clock_box.append(&hint);

        // The prompt page (login-dialog-prompt-layout).
        let avatar = gtk::Image::from_icon_name("avatar-default-symbolic");
        avatar.add_css_class("user-icon");
        avatar.set_halign(gtk::Align::Center);
        let name = gtk::Label::new(Some(&logic::real_name()));
        name.add_css_class("user-widget-label");
        // GNOME keeps the Back button's room but shows it only from a
        // second PAM step on (authPrompt.js `_updateCancelButton`): the
        // room is a well as wide as the right-hand spacer.
        let cancel = gtk::Button::from_icon_name("go-previous-symbolic");
        cancel.add_css_class("cancel-button");
        cancel.set_valign(gtk::Align::Center);
        cancel.set_visible(false);
        cancel.update_property(&[gtk::accessible::Property::Label("Back")]);
        let cancel_room = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        cancel_room.add_css_class("button-box-spacer");
        cancel_room.append(&cancel);
        let password = gtk::PasswordEntry::new();
        // GNOME's StPasswordEntry shows its peek icon unless
        // `disable-show-password` denies, live (#357).
        crate::lockdown::bind_password_entry(&password);
        let text = gtk::Entry::new();
        let entry_area = gtk::Overlay::new();
        entry_area.add_css_class("login-dialog-prompt-entry-area");
        entry_area.set_hexpand(true);
        entry_area.set_child(Some(&password));
        let entry = Rc::new(PromptEntry {
            area: entry_area.clone(),
            password: password.clone(),
            text: text.clone(),
            secret: Cell::new(true),
        });
        for widget in [password.upcast_ref::<gtk::Widget>(), text.upcast_ref()] {
            widget.add_css_class("login-dialog-prompt-entry");
            widget.set_hexpand(true);
            // Handle Return before the internal text/IM delegate: an
            // entry must submit even when that delegate consumes
            // activation. Use the same signal as the arrow, so answers
            // stay in the single handler below. This controller only sees
            // keys focused within the entry, not other lock controls.
            let submit_keys = gtk::EventControllerKey::new();
            submit_keys.set_propagation_phase(gtk::PropagationPhase::Capture);
            {
                let widget = widget.downgrade();
                submit_keys.connect_key_pressed(move |_, key, _, _| {
                    if matches!(
                        key,
                        gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter | gtk::gdk::Key::ISO_Enter
                    ) {
                        if let Some(widget) = widget.upgrade().filter(|w| w.is_sensitive()) {
                            widget.emit_by_name::<()>("activate", &[]);
                        }
                        glib::Propagation::Stop
                    } else {
                        glib::Propagation::Proceed
                    }
                });
            }
            widget.add_controller(submit_keys);
        }
        entry.set_hint(tuna_auth_prompt::DEFAULT_QUESTION);
        // The Submit arrow sits inside the entry's right end.
        let next = gtk::Button::from_icon_name("go-next-symbolic");
        next.add_css_class("next-button");
        next.set_halign(gtk::Align::End);
        next.set_valign(gtk::Align::Center);
        next.set_can_focus(false);
        next.update_property(&[gtk::accessible::Property::Label("Submit")]);
        {
            let entry = entry.clone();
            next.connect_clicked(move |_| {
                entry.current().emit_by_name::<()>("activate", &[]);
            });
        }
        entry_area.add_overlay(&next);
        // A failed answer wiggles the entry area (`wiggle(this._entryArea)`).
        let entry_wiggle = Wiggle::new(&entry_area);
        entry_wiggle.set_hexpand(true);
        // Mirrors the Back button so the entry stays centred.
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.add_css_class("button-box-spacer");
        let button_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        button_box.add_css_class("login-dialog-button-box");
        button_box.append(&cancel_room);
        button_box.append(&entry_wiggle);
        // The choice list, in the entry's place between Back and the
        // spacer; a long one scrolls.
        let choices = ChoiceList::new();
        {
            let weak = Rc::downgrade(self);
            choices.connect(move |key| {
                if let Some(ui) = weak.upgrade() {
                    ui.drive(|auth, port| auth.choose(port, key));
                }
            });
        }
        let choices_scroller = gtk::ScrolledWindow::new();
        choices_scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        choices_scroller.set_propagate_natural_height(true);
        choices_scroller.set_max_content_height(CHOICES_MAX_HEIGHT);
        choices_scroller.set_hexpand(true);
        choices_scroller.set_child(Some(&choices.root));
        choices
            .root
            .bind_property("visible", &choices_scroller, "visible")
            .sync_create()
            .build();
        button_box.append(&choices_scroller);
        // Web login's button and dialog, there too.
        let web_login = WebLogin::new(false);
        {
            let (press, cancel) = (Rc::downgrade(self), Rc::downgrade(self));
            web_login.connect(
                move || {
                    if let Some(ui) = press.upgrade() {
                        ui.drive(|auth, port| auth.choose(port, String::new()));
                    }
                },
                move || {
                    if let Some(ui) = cancel.upgrade() {
                        ui.cancel_prompt();
                    }
                },
            );
        }
        web_login.root.set_hexpand(true);
        web_login.root.set_halign(gtk::Align::Center);
        button_box.append(&web_login.root);
        button_box.append(&spacer);
        let caps = gtk::Label::new(None);
        caps.add_css_class("caps-lock-warning-label");
        let message = gtk::Label::new(None);
        message.add_css_class("login-dialog-message");
        message.set_wrap(true);
        message.set_justify(gtk::Justification::Center);
        message.set_yalign(0.0);
        // A fingerprint problem wiggles the message.
        let message_wiggle = Wiggle::new(&message);
        // authPrompt.js `_inputWell`, or the parental shield in its place.
        let well = gtk::Box::new(gtk::Orientation::Vertical, 0);
        well.append(&button_box);
        well.append(&caps);
        well.append(&message_wiggle);
        let shield = Rc::new(Shield::new(&well, {
            let weak = Rc::downgrade(self);
            move || {
                if let Some(ui) = weak.upgrade() {
                    ui.ignore_limit();
                }
            }
        }));
        let input = PromptInput {
            entry: entry.clone(),
            choices,
            web_login,
            shield,
        };
        let prompt = gtk::Box::new(gtk::Orientation::Vertical, 0);
        prompt.add_css_class("login-dialog-prompt-layout");
        prompt.append(&avatar);
        prompt.append(&name);
        prompt.append(&well);
        prompt.append(input.shield.widget());

        // A prompt taller than the output (web login's dialog on a small
        // one) scrolls, following the focus. Not a Tab stop itself.
        let prompt_scroller = gtk::ScrolledWindow::new();
        prompt_scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        prompt_scroller.set_propagate_natural_width(true);
        prompt_scroller.set_propagate_natural_height(true);
        prompt_scroller.set_focusable(false);
        prompt_scroller.set_halign(gtk::Align::Center);
        prompt_scroller.set_valign(gtk::Align::Start);
        prompt_scroller.set_child(Some(&prompt));

        // The clock curtain over the prompt, on GNOME's transition.
        let curtain = Curtain::new(&clock_box, &prompt_scroller);
        curtain.set_vexpand(true);

        // GNOME's #panel.unlock-screen: transparent, the system menu's
        // power icon alone at the right.
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        bar.add_css_class("unlock-screen-panel");
        let power = gtk::Image::from_icon_name("system-shutdown-symbolic");
        power.add_css_class("system-status-icon");
        power.set_hexpand(true);
        power.set_halign(gtk::Align::End);
        bar.append(&power);
        // Power menu: drawn inside the lock surface (an ext-session-lock
        // surface cannot show popups). Hidden, and the static icon shown,
        // while it would have no row (a nested session).
        let power_toggle = gtk::ToggleButton::new();
        power_toggle.set_icon_name("system-shutdown-symbolic");
        power_toggle.add_css_class("system-status-icon");
        power_toggle.set_focus_on_click(false);
        power_toggle.set_hexpand(true);
        power_toggle.set_halign(gtk::Align::End);
        power_toggle.set_visible(false);
        power_toggle.update_property(&[gtk::accessible::Property::Label("Power")]);
        bar.append(&power_toggle);
        let power_rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
        power_rows.add_css_class("unlock-power-rows");
        power_rows.set_halign(gtk::Align::End);
        power_rows.set_valign(gtk::Align::Start);
        power_rows.set_margin_top(48);
        power_rows.set_visible(false);
        // Holds the rows' inset as a margin (style.css).
        let power_list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        power_list.add_css_class("unlock-power-list");
        power_rows.append(&power_list);
        let mut power_buttons = Vec::new();
        for (action, label) in [
            (crate::power::Action::Suspend, "Suspend"),
            (crate::power::Action::Restart, "Restart…"),
            (crate::power::Action::PowerOff, "Power Off…"),
        ] {
            let row = gtk::Button::with_label(label);
            row.add_css_class("flat");
            row.set_focus_on_click(false);
            let weak = Rc::downgrade(self);
            row.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.power_row_clicked(action);
                }
            });
            power_list.append(&row);
            power_buttons.push((action, row));
        }
        {
            let rows = power_rows.downgrade();
            power_toggle.connect_toggled(move |toggle| {
                if let Some(rows) = rows.upgrade() {
                    rows.set_visible(toggle.is_active());
                }
            });
        }

        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&curtain));
        bar.set_valign(gtk::Align::Start);
        overlay.add_overlay(&bar);
        overlay.add_overlay(&power_rows);
        // unlockDialog.js `_otherUserButton`: bottom right (bottom left in
        // RTL), clear of both edges by the button group's padding, scaled
        // and faded with the prompt, there only while the prompt is, and
        // reachable only while the prompt is the page heading in.
        // A label child, not `with_label`: that names the button by its
        // text, over the accessible label below.
        let other_user = gtk::Button::builder()
            .child(&gtk::Label::new(Some(crate::user_switch::LABEL)))
            .build();
        other_user.add_css_class("login-dialog-button");
        other_user.add_css_class("switch-user-button");
        other_user.update_property(&[gtk::accessible::Property::Label(
            crate::user_switch::OTHER_USER_LABEL,
        )]);
        other_user.set_visible(false);
        let auth_menu = {
            let weak = Rc::downgrade(self);
            AuthMenu::new(move |service| {
                if let Some(ui) = weak.upgrade() {
                    ui.select_mechanism(service);
                }
            })
        };
        // Beside the round Login Options, the label's button is the taller.
        auth_menu.button.set_valign(gtk::Align::Center);
        // `login-dialog-bottom-button-group`: the other user, then Login
        // Options, the open menu above them.
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        row.set_halign(gtk::Align::End);
        row.append(&other_user);
        row.append(&auth_menu.button);
        let bottom = gtk::Box::new(gtk::Orientation::Vertical, 6);
        bottom.append(&auth_menu.list);
        bottom.append(&row);
        let buttons = corner(&bottom, gtk::Align::End);
        buttons.add_css_class("login-dialog-bottom-button-group");
        let auth_indicator = auth_indicator();
        let methods = corner(&auth_indicator, gtk::Align::Start);
        {
            // Weak: the curtain owns this closure.
            let (ui, curtain_ref, button, buttons, methods) = (
                Rc::downgrade(self),
                curtain.downgrade(),
                other_user.downgrade(),
                buttons.downgrade(),
                methods.downgrade(),
            );
            let menu = auth_menu.clone();
            let was_shown = Cell::new(false);
            curtain.connect_applied(move |prompt| {
                let (Some(ui), Some(curtain), Some(button), Some(buttons), Some(methods)) = (
                    ui.upgrade(),
                    curtain_ref.upgrade(),
                    button.upgrade(),
                    buttons.upgrade(),
                    methods.upgrade(),
                ) else {
                    return;
                };
                let shown = curtain.prompt_shown();
                if was_shown.replace(shown) != shown {
                    button.set_visible(ui.other_user_visible(shown));
                }
                let reachable = curtain.active() == Page::Prompt && prompt.opacity > 0.0;
                buttons.set_can_target(reachable);
                buttons.set_can_focus(reachable);
                if !reachable {
                    menu.close();
                }
                for corner in [buttons, methods] {
                    corner.set_look(prompt.scale, prompt.opacity);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            other_user.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.other_user_clicked();
                }
            });
        }
        overlay.add_overlay(&buttons);
        overlay.add_overlay(&methods);
        // GNOME's NotificationsBox: the bottom of the column under the
        // clock and the prompt, raising them when it is taller.
        let notifications = NotificationsBox::new();
        overlay.add_overlay(notifications.widget());
        // GNOME's keyboard box sits over the lock screen too: it opens
        // when the prompt takes the focus and types into that prompt
        // alone (`_onKeyFocusChanged`).
        let keyboard = self.osk.borrow().as_ref().map(|osk| {
            let (ui, prompt) = (Rc::downgrade(self), Rc::downgrade(&entry));
            osk.lock_keyboard(Rc::new(move || {
                // The shield takes no text.
                ui.upgrade().filter(|ui| !ui.parental_limit.get())?;
                prompt.upgrade().map(|e| e.editable())
            }))
        });
        if let Some(keyboard) = &keyboard {
            overlay.add_overlay(keyboard.widget());
            for widget in [
                entry.password.upcast_ref::<gtk::Widget>(),
                entry.text.upcast_ref(),
            ] {
                let focus = gtk::EventControllerFocus::new();
                {
                    let keyboard = Rc::downgrade(keyboard);
                    focus.connect_enter(move |_| {
                        if let Some(keyboard) = keyboard.upgrade() {
                            keyboard.prompt_focus(true);
                        }
                    });
                }
                {
                    let keyboard = Rc::downgrade(keyboard);
                    focus.connect_leave(move |_| {
                        if let Some(keyboard) = keyboard.upgrade() {
                            keyboard.prompt_focus(false);
                        }
                    });
                }
                widget.add_controller(focus);
            }
        }
        // End-session confirmation drawn inside the lock surface: the
        // overlay-layer dialog is not drawn while the session is locked.
        // Last, over everything else on the surface: its shade keeps
        // clicks from what is under it (GNOME's modal lightbox).
        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("unlock-power-shade");
        card.set_visible(false);
        let card_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card_box.add_css_class("unlock-power-card");
        card_box.set_halign(gtk::Align::Center);
        card_box.set_valign(gtk::Align::Center);
        card_box.set_vexpand(true);
        card.append(&card_box);
        // The card's inset is this box's margin, not the card's padding,
        // which GTK leaves out of the buttons' AT-SPI extents.
        let card_content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        card_content.add_css_class("unlock-power-content");
        card_box.append(&card_content);
        let card_title = gtk::Label::new(None);
        card_title.add_css_class("message-dialog-title");
        card_title.set_wrap(true);
        let card_body = gtk::Label::new(None);
        card_body.add_css_class("message-dialog-description");
        card_body.set_wrap(true);
        let card_buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        card_buttons.set_halign(gtk::Align::End);
        let card_cancel = gtk::Button::with_label("Cancel");
        let card_confirm = gtk::Button::with_label("Confirm");
        card_confirm.add_css_class("destructive-action");
        card_buttons.append(&card_cancel);
        card_buttons.append(&card_confirm);
        card_content.append(&card_title);
        card_content.append(&card_body);
        card_content.append(&card_buttons);
        {
            let weak = Rc::downgrade(self);
            card_cancel.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.cancel_card();
                }
            });
            let weak = Rc::downgrade(self);
            card_confirm.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    let power = ui.power_ui.borrow().clone();
                    let Some(power) = power else { return };
                    // Read again: a stale card must not end the session.
                    if power.asks_for().is_some_and(|a| ui.card_allowed(a)) {
                        power.confirm_from_lock();
                    } else {
                        power.lock_rule_changed();
                    }
                }
            });
        }
        // The polkit agent's dialog (a parent's approval), likewise; the
        // confirmation goes over it.
        let dialog_shade = gtk::Box::new(gtk::Orientation::Vertical, 0);
        // The classes its overlay window has, for the card's style.
        for class in ["unlock-power-shade", "tuna-end-session", "tuna-polkit"] {
            dialog_shade.add_css_class(class);
        }
        dialog_shade.set_visible(false);
        let layers = gtk::Overlay::new();
        layers.set_child(Some(&overlay));
        layers.add_overlay(&dialog_shade);
        layers.add_overlay(&card);
        window.set_child(Some(&layers));
        {
            let weak = Rc::downgrade(self);
            window.connect_is_active_notify(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.place_dialog();
                }
            });
        }

        // Vertical placement: GNOME puts the stack a third of the way
        // down (UnlockDialogLayout), which lands the 1280x800 clock at
        // y 275 and the prompt at y 205. The notifications take the
        // bottom; taller than the room below the stack, they raise the
        // stack up to a tenth of the height from the top, and only the
        // rest of them scrolls. Followed on every surface layout, never
        // on a tick callback: one that never ends keeps the frame clock
        // (and the session's frame callbacks) running at the refresh
        // rate for as long as the lock screen is up, blanked or not
        // (#1122). GTK's own layout handler, connected while the window
        // realizes, runs first, so the window is already allocated; a
        // widget queueing a resize (the clock's text) lays the surface
        // out again.
        {
            let (clock_box, prompt) = (clock_box.clone(), prompt_scroller.clone());
            let scroller = notifications.widget().clone();
            let notes_height = Rc::new(notifications.natural_height());
            let last = Rc::new(Cell::new((-1, -1)));
            window.connect_realize(move |w| {
                let Some(surface) = w.surface() else {
                    return;
                };
                let (window, clock_box, prompt, scroller, last) = (
                    w.downgrade(),
                    clock_box.clone(),
                    prompt.clone(),
                    scroller.clone(),
                    last.clone(),
                );
                let notes_height = notes_height.clone();
                surface.connect_layout(move |_, _, _| {
                    let Some(height) = window.upgrade().map(|w| w.height()) else {
                        return;
                    };
                    let (clock_top, prompt_top) = logic::lock_offsets(height);
                    let stack_top = clock_top - logic::LOCK_CLOCK_MARGIN;
                    // GNOME's stack is as tall as the taller of the clock
                    // (with its top margin) and the prompt. Measures
                    // include margins, and may still hold the old ones
                    // for a layout: take each one's own height.
                    let own = |w: &gtk::Widget| {
                        let (_, natural, _, _) = w.measure(gtk::Orientation::Vertical, -1);
                        natural - w.margin_top() - w.margin_bottom()
                    };
                    let stack = (logic::LOCK_CLOCK_MARGIN + own(clock_box.upcast_ref()))
                        .max(prompt_top - stack_top + own(prompt.upcast_ref()));
                    let (rise, shown) =
                        logic::lock_notifications_layout(height, stack_top, stack, notes_height());
                    if (height, rise) != last.get() {
                        last.set((height, rise));
                        // A stack taller than the output starts at its top.
                        clock_box.set_margin_top((clock_top - rise).max(0));
                        prompt.set_margin_top((prompt_top - rise).max(0));
                    }
                    if scroller.max_content_height() != shown {
                        scroller.set_max_content_height(shown);
                    }
                });
            });
        }

        // GNOME's unlockDialog.js: any key but Shift or Caps Lock, a click
        // or a wheel step down lifts the curtain (and begins verification),
        // a printable key starting the answer with it; Escape on the
        // prompt cancels (`cancel`), a wheel step up brings the clock
        // back. A vertical drag (pointer, or touch, which the session
        // delivers as the primary button), a three-finger touchpad swipe
        // or a two-finger touchpad scroll moves the curtain.
        let show_prompt = {
            let (weak, curtain, input) = (Rc::downgrade(self), curtain.clone(), input.clone());
            move |preemptive: Option<char>| {
                if let Some(ui) = weak.upgrade() {
                    ui.lift(&curtain, &input, preemptive);
                }
            }
        };
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let (weak, curtain, entry, show_prompt) = (
                Rc::downgrade(self),
                curtain.clone(),
                entry.clone(),
                show_prompt.clone(),
            );
            let menu = auth_menu.clone();
            let (card_cancel, card_confirm) = (card_cancel.clone(), card_confirm.clone());
            let input = input.clone();
            let shade = dialog_shade.clone();
            keys.connect_key_pressed(move |controller, key, _, _| {
                if let Some(ui) = weak.upgrade() {
                    if ui.card_open() {
                        let focused = [&card_cancel, &card_confirm]
                            .into_iter()
                            .find(|button| button.is_focus());
                        match (card_key(key), focused) {
                            (CardKey::Cancel, _) => ui.cancel_card(),
                            (CardKey::Press, Some(_)) => return glib::Propagation::Proceed,
                            (CardKey::OtherButton, Some(button)) if *button == card_cancel => {
                                card_confirm.grab_focus();
                            }
                            (CardKey::OtherButton | CardKey::Press, _) => {
                                card_cancel.grab_focus();
                            }
                            (CardKey::Ignore, _) => {}
                        }
                        return glib::Propagation::Stop;
                    }
                    // The polkit dialog takes every key of its monitor;
                    // nothing else there can have the focus.
                    if ui.modal_open() {
                        if key == gtk::gdk::Key::Escape {
                            ui.cancel_dialog();
                        } else if shade.first_child().is_some() {
                            return glib::Propagation::Proceed;
                        }
                        return glib::Propagation::Stop;
                    }
                    // Open power rows take Escape, as a popup menu does.
                    if key == gtk::gdk::Key::Escape && ui.rows_open() {
                        ui.close_power_rows();
                        return glib::Propagation::Stop;
                    }
                }
                // An open Login Options takes Escape first, as GNOME's
                // popup menu does.
                if key == gtk::gdk::Key::Escape && menu.is_open() {
                    menu.close();
                    if let Some(ui) = weak.upgrade() {
                        ui.refocus_input(&input);
                    }
                    return glib::Propagation::Stop;
                }
                if key == gtk::gdk::Key::Escape && curtain.active() == Page::Prompt {
                    if let Some(ui) = weak.upgrade() {
                        ui.cancel_prompt();
                    }
                    return glib::Propagation::Stop;
                }
                // A prompt on screen, even on its way off, takes the keys
                // itself (`_onKeyPress`).
                if curtain.active() == Page::Prompt || curtain.prompt_shown() {
                    if key == gtk::gdk::Key::Escape {
                        return glib::Propagation::Stop;
                    }
                    let enter = matches!(
                        key,
                        gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter | gtk::gdk::Key::ISO_Enter
                    );
                    // Behind the shield Return answers nothing; a focused
                    // control (Ignore, the power menu) still takes it.
                    if enter && input.shield.stops_return() {
                        return glib::Propagation::Stop;
                    }
                    if enter {
                        trace(&format!(
                            "lock Return received sensitive={}",
                            entry.current().is_sensitive()
                        ));
                    }
                    // GNOME's prompt keeps the key focus while its entry
                    // takes input; a window whose focus went nowhere (the
                    // entry was shut and its focus dropped) would swallow
                    // the answer. Give the open entry its focus back and
                    // this key with it.
                    let typing = enter
                        || key == gtk::gdk::Key::BackSpace
                        || key.to_unicode().is_some_and(|c| !c.is_control());
                    let lost = entry
                        .current()
                        .root()
                        .is_some_and(|root| root.focus().is_none());
                    if typing
                        && lost
                        && curtain.active() == Page::Prompt
                        && entry.current().is_sensitive()
                    {
                        trace("lock prompt focus restored for typing");
                        entry.focus();
                        // The text widget inside the entry takes keys.
                        let target = entry
                            .editable()
                            .delegate()
                            .map_or_else(|| entry.current(), |text| text.upcast());
                        if controller.forward(&target) {
                            return glib::Propagation::Stop;
                        }
                    }
                    return glib::Propagation::Proceed;
                }
                // Shift and Caps Lock alone do not lift the curtain.
                if matches!(
                    key,
                    gtk::gdk::Key::Shift_L
                        | gtk::gdk::Key::Shift_R
                        | gtk::gdk::Key::Shift_Lock
                        | gtk::gdk::Key::Caps_Lock
                ) {
                    return glib::Propagation::Proceed;
                }
                show_prompt(key.to_unicode().filter(|c| !c.is_control()));
                glib::Propagation::Stop
            });
        }
        window.add_controller(keys);
        // `Clutter.ClickGesture` recognizes on release, so a drag that
        // moved the curtain is never also a click.
        let click = gtk::GestureClick::new();
        {
            let (weak, curtain, show_prompt) =
                (Rc::downgrade(self), curtain.clone(), show_prompt.clone());
            click.connect_released(move |_, _, _, _| {
                if let Some(ui) = weak.upgrade() {
                    // An open dialog is modal.
                    if ui.modal_open() {
                        return;
                    }
                    // A click elsewhere dismisses the open power rows first.
                    if ui.rows_open() {
                        ui.close_power_rows();
                        return;
                    }
                }
                if curtain.active() != Page::Prompt {
                    show_prompt(None);
                }
            });
        }
        window.add_controller(click);
        // `SwipeTracker`'s `Clutter.PanGesture`: a vertical pointer or
        // touch drag moves the curtain once past its threshold, and the
        // release velocity picks the page.
        let drag = gtk::GestureDrag::new();
        {
            let pan: Rc<RefCell<Option<lock_curtain::Pan>>> = Rc::default();
            let distance = Rc::new(Cell::new(1.0));
            // This drag began the swipe under way.
            let dragging = Rc::new(Cell::new(false));
            {
                let pan = pan.clone();
                let keys = keyboard.as_ref().map(|k| k.keys().downgrade());
                drag.connect_drag_begin(move |gesture, x, y| {
                    // The keyboard's keys are not the curtain.
                    let on_keys = keys.as_ref().and_then(|k| k.upgrade()).is_some_and(|keys| {
                        gesture
                            .widget()
                            .and_then(|w| w.pick(x, y, gtk::PickFlags::DEFAULT))
                            .is_some_and(|picked| {
                                picked == *keys.upcast_ref::<gtk::Widget>()
                                    || picked.is_ancestor(&keys)
                            })
                    });
                    if on_keys {
                        gesture.set_state(gtk::EventSequenceState::Denied);
                        return;
                    }
                    *pan.borrow_mut() = Some(lock_curtain::Pan::new(gesture.current_event_time()));
                });
            }
            {
                let (pan, distance, dragging, curtain) = (
                    pan.clone(),
                    distance.clone(),
                    dragging.clone(),
                    curtain.clone(),
                );
                let weak = Rc::downgrade(self);
                drag.connect_drag_update(move |gesture, _, offset_y| {
                    let time = gesture.current_event_time();
                    let Some(delta) = pan
                        .borrow_mut()
                        .as_mut()
                        .and_then(|pan| pan.motion(offset_y, time))
                    else {
                        return;
                    };
                    if !dragging.get() {
                        // An open dialog is modal: no new swipe.
                        if weak.upgrade().is_some_and(|ui| ui.modal_open()) {
                            return;
                        }
                        let Some(page) = curtain.swipe_begin(Source::Drag) else {
                            // A touchpad swipe has the curtain.
                            return;
                        };
                        gesture.set_state(gtk::EventSequenceState::Claimed);
                        dragging.set(true);
                        distance.set(page);
                        // `_swipeBegin` → `_ensureAuthPrompt`.
                        if let Some(ui) = weak.upgrade() {
                            ui.drive(|auth, port| auth.show_prompt(port, false));
                        }
                    }
                    // Up lifts the curtain (`_getGestureDirFactor`).
                    curtain.swipe_update(-delta, distance.get());
                });
            }
            {
                let (pan, distance, dragging, curtain, input) = (
                    pan.clone(),
                    distance.clone(),
                    dragging.clone(),
                    curtain.clone(),
                    input.clone(),
                );
                let weak = Rc::downgrade(self);
                drag.connect_drag_end(move |gesture, _, _| {
                    let time = gesture.current_event_time();
                    let Some(pan) = pan.borrow_mut().take() else {
                        return;
                    };
                    if !dragging.replace(false) {
                        return;
                    }
                    let velocity = -pan.velocity(time);
                    if curtain.swipe_end(velocity, distance.get(), false) == Some(Page::Prompt) {
                        if let Some(ui) = weak.upgrade() {
                            ui.focus_input(&input);
                        }
                    }
                });
            }
            {
                let curtain = curtain.clone();
                drag.connect_cancel(move |_, _| {
                    if pan.borrow_mut().take().is_some() && dragging.replace(false) {
                        curtain.swipe_end(0.0, distance.get(), true);
                    }
                });
            }
        }
        window.add_controller(drag);
        // `SwipeTracker`'s touchpad gestures: each step moves the curtain
        // over TOUCHPAD_BASE_HEIGHT, a begin brings the prompt in
        // (`_ensureAuthPrompt`) and an end settles on the touchpad
        // projection.
        let touchpad_step = {
            let (weak, curtain, input) = (Rc::downgrade(self), curtain.clone(), input.clone());
            move |source: Source, step: lock_curtain::Step| {
                let Some(ui) = weak.upgrade() else { return };
                // An open dialog is modal: no new swipe, while one under
                // way still settles.
                if matches!(step, lock_curtain::Step::Begin { .. }) && ui.modal_open() {
                    return;
                }
                let begin = || {
                    ui.drive(|auth, port| auth.show_prompt(port, false));
                };
                if curtain.touchpad(source, step, begin) == Some(Page::Prompt) {
                    ui.focus_input(&input);
                }
            }
        };
        // `TouchpadSwipeGesture`: three fingers, vertical, the deltas
        // turned round under natural scrolling (read as it goes, as
        // GNOME does).
        let swipe = gtk::EventControllerLegacy::new();
        {
            let pad = RefCell::new(lock_curtain::TouchpadSwipe::default());
            let touchpad_step = touchpad_step.clone();
            let settings = touchpad_settings();
            swipe.connect_event(move |_, event| {
                let Some(swipe) = event.downcast_ref::<gtk::gdk::TouchpadEvent>() else {
                    return glib::Propagation::Proceed;
                };
                if event.event_type() != gtk::gdk::EventType::TouchpadSwipe {
                    return glib::Propagation::Proceed;
                }
                let phase = match swipe.gesture_phase() {
                    gtk::gdk::TouchpadGesturePhase::Begin => lock_curtain::SwipePhase::Begin,
                    gtk::gdk::TouchpadGesturePhase::Update => lock_curtain::SwipePhase::Update,
                    _ => lock_curtain::SwipePhase::End,
                };
                let natural = settings
                    .as_ref()
                    .is_none_or(|s| s.boolean("natural-scroll"));
                let (step, handled) = pad.borrow_mut().event(
                    phase,
                    swipe.n_fingers(),
                    swipe.deltas(),
                    event.time(),
                    natural,
                );
                if let Some(step) = step {
                    touchpad_step(Source::Swipe, step);
                }
                if handled {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
        }
        window.add_controller(swipe);
        // Wheel steps switch pages, GNOME's discrete `ScrollController`
        // (down the prompt, up the clock). A touchpad scroll is GNOME's
        // `ScrollGesture`: it follows the fingers and settles on the axis
        // stop, which ends GTK's scroll (`scroll-end`).
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        {
            let wheel = Rc::new(Cell::new(0.0));
            let gesture = Rc::new(RefCell::new(lock_curtain::ScrollGesture::default()));
            {
                let (curtain, show_prompt, gesture, touchpad_step) = (
                    curtain.clone(),
                    show_prompt.clone(),
                    gesture.clone(),
                    touchpad_step.clone(),
                );
                let weak = Rc::downgrade(self);
                scroll.connect_scroll(move |controller, dx, dy| {
                    if controller.unit() != gtk::gdk::ScrollUnit::Wheel {
                        // `canHandleEvent`: finger scrolls only.
                        if !controller
                            .current_event_device()
                            .is_some_and(|d| d.source() == gtk::gdk::InputSource::Touchpad)
                        {
                            return glib::Propagation::Proceed;
                        }
                        let time = controller.current_event_time();
                        let step = gesture.borrow_mut().scroll(dx, dy, time);
                        touchpad_step(Source::Scroll, step);
                        return glib::Propagation::Stop;
                    }
                    // An open dialog is modal.
                    if weak.upgrade().is_some_and(|ui| ui.modal_open()) {
                        wheel.set(0.0);
                        return glib::Propagation::Stop;
                    }
                    let steps = wheel.get() + dy;
                    if steps.abs() < 1.0 {
                        wheel.set(steps);
                        return glib::Propagation::Stop;
                    }
                    wheel.set(0.0);
                    if steps > 0.0 {
                        show_prompt(None);
                    } else {
                        curtain.show_page(Page::Clock);
                    }
                    glib::Propagation::Stop
                });
            }
            scroll.connect_scroll_end(move |controller| {
                let step = gesture.borrow_mut().stop(controller.current_event_time());
                touchpad_step(Source::Scroll, step);
            });
        }
        window.add_controller(scroll);
        {
            // GNOME destroys the prompt once the clock is back
            // (`_maybeDestroyAuthPrompt`): nothing typed outlives it, and
            // the conversation ends once no monitor shows the prompt.
            let (weak, entry) = (Rc::downgrade(self), Rc::downgrade(&entry));
            let choices = Rc::downgrade(&input.choices);
            let web_login = Rc::downgrade(&input.web_login);
            let shield = Rc::downgrade(&input.shield);
            let lock_keyboard = keyboard.as_ref().map(Rc::downgrade);
            curtain.connect_settled(move |page| {
                // The curtain changed pages: the power rows go away.
                if let Some(ui) = weak.upgrade() {
                    ui.close_power_rows();
                }
                if page != Page::Clock {
                    // The prompt arrived without a user lift
                    // (auth-driven show): a sensitive entry, or the list in
                    // its place, takes the focus, as on every lift path, so
                    // keyboard users can type immediately. Already-focused
                    // entries are unaffected.
                    if page == Page::Prompt {
                        if let (
                            Some(ui),
                            Some(entry),
                            Some(choices),
                            Some(web_login),
                            Some(shield),
                        ) = (
                            weak.upgrade(),
                            entry.upgrade(),
                            choices.upgrade(),
                            web_login.upgrade(),
                            shield.upgrade(),
                        ) {
                            ui.refocus_input(&PromptInput {
                                entry,
                                choices,
                                web_login,
                                shield,
                            });
                        }
                    }
                    return;
                }
                // The prompt is gone: so is its keyboard.
                if let Some(keyboard) = lock_keyboard.as_ref().and_then(|k| k.upgrade()) {
                    keyboard.prompt_focus(false);
                }
                if let Some(entry) = entry.upgrade() {
                    entry.clear();
                }
                if let Some(ui) = weak.upgrade() {
                    if !ui.prompt_up() {
                        ui.drive(|auth, port| auth.stop(port));
                    }
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            cancel.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.cancel_prompt();
                }
            });
        }
        for editable in [password.upcast_ref::<gtk::Editable>(), text.upcast_ref()] {
            {
                let weak = Rc::downgrade(self);
                editable.connect_changed(move |editable| {
                    let Some(ui) = weak.upgrade() else { return };
                    if ui.applying.get() {
                        return;
                    }
                    let has_text = !editable.text().is_empty();
                    ui.drive(|auth, _| auth.text_changed(has_text));
                });
            }
        }
        {
            let weak = Rc::downgrade(self);
            password.connect_activate(move |entry| {
                if let Some(ui) = weak.upgrade() {
                    ui.submit(secret_buffer::typed(entry).to_string());
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            text.connect_activate(move |entry| {
                if let Some(ui) = weak.upgrade() {
                    ui.submit(entry.text().to_string());
                }
            });
        }
        // GNOME's caps-lock warning under a hidden entry.
        caps.set_label("Caps lock is on.");
        if let Some(display) = gtk::gdk::Display::default() {
            if let Some(seat) = display.default_seat() {
                if let Some(keyboard) = seat.keyboard() {
                    let update = {
                        let (caps, entry) = (caps.clone(), Rc::downgrade(&entry));
                        move |k: &gtk::gdk::Device| {
                            let secret = entry.upgrade().is_some_and(|e| e.secret.get());
                            caps.set_visible(secret && k.is_caps_locked());
                        }
                    };
                    update(&keyboard);
                    keyboard.connect_caps_lock_state_notify(update);
                }
            }
        }

        let screen = Screen {
            window: window.clone(),
            monitor: monitor.cloned(),
            curtain,
            clock,
            date,
            entry,
            input,
            entry_wiggle,
            cancel,
            next,
            caps,
            message,
            _keyboard: keyboard,
            message_wiggle,
            _hint: hint_fade,
            #[cfg(test)]
            hint_label: hint,
            notifications,
            other_user,
            power_icon: power.clone(),
            power_toggle: power_toggle.clone(),
            power_rows: power_rows.clone(),
            power_buttons,
            card,
            card_title,
            card_body,
            card_cancel,
            card_confirm,
            covered: overlay,
            dialog_shade,
            auth_menu,
            auth_indicator,
            #[cfg(test)]
            corners: [buttons, methods],
        };
        {
            let auth = self.auth.borrow();
            screen.apply(&auth.view(), self.parental_limit.get());
            screen
                .auth_menu
                .apply(self.offered(&auth.mechanisms(&self.port)), auth.selected());
        }
        screen.show_card(self.open_card.borrow().as_ref());
        self.screens.borrow_mut().push(screen);
        self.sync_power_menu();
        self.place_dialog();
        window
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        // Never leave typed text behind in a dead window.
        self.entry.clear();
        // The polkit dialog outlives the window it was drawn on.
        if let Some(card) = self.dialog_shade.first_child() {
            detach(&card);
        }
    }
}

/// The wait before lock request `attempt` (0 = first retry) after a
/// refusal: 100 ms, doubling, at most 5 s.
fn lock_retry_delay(attempt: u32) -> std::time::Duration {
    const FIRST_MS: u64 = 100;
    const MAX_MS: u64 = 5_000;
    std::time::Duration::from_millis(FIRST_MS.saturating_mul(1 << attempt.min(16)).min(MAX_MS))
}

fn generation_changed(current: &Cell<Option<u64>>, next: Option<u64>) -> bool {
    let previous = current.replace(next);
    previous.is_some() && previous != next
}

#[cfg(test)]
pub(crate) mod auth_transport_ui_tests {
    use super::*;
    use std::time::{Duration, Instant};

    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/support/write_executable.rs"
    ));

    #[derive(Default)]
    struct Calls {
        next: Cell<u64>,
        begins: RefCell<Vec<(AuthService, u64)>>,
        answers: RefCell<Vec<(u32, String)>>,
        cancels: Cell<u32>,
        unlocks: Cell<u32>,
        smartcard: Cell<bool>,
        web_login: Cell<bool>,
        restart: Cell<bool>,
        /// The id the next `Unlock` gets, `None` = unsendable.
        unlock_next: Cell<Option<u64>>,
    }

    fn port(calls: &Rc<Calls>) -> AuthPort {
        let id = |calls: &Calls| {
            calls.next.set(calls.next.get() + 1);
            calls.next.get()
        };
        AuthPort {
            unlock: {
                let calls = calls.clone();
                Rc::new(move |_password| {
                    calls.unlocks.set(calls.unlocks.get() + 1);
                    calls.unlock_next.get()
                })
            },
            begin: {
                let calls = calls.clone();
                Rc::new(move |service| {
                    let request = id(&calls);
                    calls.begins.borrow_mut().push((service, request));
                    Some(request)
                })
            },
            answer: {
                let calls = calls.clone();
                Rc::new(move |_, sequence, answer| {
                    calls.answers.borrow_mut().push((sequence, answer));
                    Some(id(&calls))
                })
            },
            cancel: {
                let calls = calls.clone();
                Rc::new(move || {
                    calls.cancels.set(calls.cancels.get() + 1);
                    Some(id(&calls))
                })
            },
            fingerprint_enabled: Rc::new(|| true),
            smartcard_enabled: {
                let calls = calls.clone();
                Rc::new(move || calls.smartcard.get())
            },
            web_login_enabled: {
                let calls = calls.clone();
                Rc::new(move || calls.web_login.get())
            },
            restart_enabled: {
                let calls = calls.clone();
                Rc::new(move || calls.restart.get())
            },
        }
    }

    fn lock_ui(calls: &Rc<Calls>) -> (Rc<LockUi>, gtk::Window) {
        let app = gtk::Application::new(None::<&str>, gtk::gio::ApplicationFlags::NON_UNIQUE);
        let ui = LockUi::new(
            &app,
            port(calls),
            Box::new(|| logic::ClockFormat::TwentyFourHour),
        );
        ui.sync_connection_generation(Some(0));
        let window = ui.screen(None, None);
        window.present();
        (ui, window)
    }

    /// Lift the curtain as a click does and return (password, fingerprint).
    fn lift(ui: &Rc<LockUi>, calls: &Calls, key: Option<char>) -> (u64, u64) {
        let (curtain, input) = {
            let screens = ui.screens.borrow();
            (screens[0].curtain.clone(), screens[0].input.clone())
        };
        ui.lift(&curtain, &input, key);
        let begins = calls.begins.borrow();
        let n = begins.len();
        assert!(n >= 2);
        assert_eq!(begins[n - 2].0, AuthService::Password);
        assert_eq!(begins[n - 1].0, AuthService::Fingerprint);
        (begins[n - 2].1, begins[n - 1].1)
    }

    /// Which part of the lock screen [`bounds_preview`] brings up.
    #[derive(Clone, Copy)]
    pub(crate) enum Preview {
        /// The power rows.
        Power,
        /// The prompt with the Login Options menu open.
        LoginOptions,
        /// GDM's choice list in the entry's place.
        Choices,
        /// Web login's dialog in the entry's place.
        WebLogin,
        /// The clock page with a media player.
        Media,
        /// The parental controls shield in the prompt's place.
        Shield,
    }

    /// A lock screen showing `part`, for the accessible bounds test.
    pub(crate) fn bounds_preview(part: Preview) -> (Rc<LockUi>, gtk::Window) {
        let calls = Rc::new(Calls::default());
        calls.smartcard.set(true);
        calls.web_login.set(matches!(part, Preview::WebLogin));
        let (ui, window) = lock_ui(&calls);
        window.set_default_size(1920, 1080);
        match part {
            Preview::Power => {
                let screens = ui.screens.borrow();
                screens[0].power_rows.set_visible(true);
                for (_, row) in &screens[0].power_buttons {
                    row.set_visible(true);
                }
            }
            Preview::LoginOptions => {
                lift(&ui, &calls, None);
                ui.drive(|_, _| ());
                let menu = ui.screens.borrow()[0].auth_menu.clone();
                menu.button.set_active(true);
            }
            Preview::Choices => {
                let (password, _) = lift(&ui, &calls, None);
                ui.auth_event(
                    password,
                    AuthService::Password,
                    &AuthEvent::ChoiceQuery {
                        sequence: 1,
                        prompt: "Select a certificate".into(),
                        choices: vec![("cert-1".into(), "Ada (Authentication)".into())],
                    },
                );
            }
            Preview::WebLogin => {
                let curtain = ui.screens.borrow()[0].curtain.clone();
                let input = ui.screens.borrow()[0].input.clone();
                ui.lift(&curtain, &input, None);
                let web_id = calls
                    .begins
                    .borrow()
                    .iter()
                    .find(|(s, _)| *s == AuthService::WebLogin)
                    .expect("web login begun")
                    .1;
                ui.auth_event(
                    web_id,
                    AuthService::WebLogin,
                    &AuthEvent::WebLogin {
                        sequence: 1,
                        button: Some("Log In".into()),
                        message: "Log in online with another device".into(),
                        url: "https://idp.example.org/device/".into(),
                        code: Some("1234-5678".into()),
                    },
                );
            }
            Preview::Media => {
                let player = crate::lock_notifications::MediaEntry {
                    bus_name: "org.mpris.MediaPlayer2.bounds".to_owned(),
                    source: "Player".to_owned(),
                    source_icon: None,
                    title: "Track".to_owned(),
                    body: "Artist".to_owned(),
                    cover_url: None,
                    playing: true,
                    can_go_previous: true,
                    can_go_next: true,
                };
                ui.set_media(Rc::new(move || vec![player.clone()]), Rc::new(|_, _| {}));
                ui.refresh_media();
            }
            Preview::Shield => {
                lift(&ui, &calls, None);
                let input = ui.screens.borrow()[0].input.clone();
                input.shield.set_shown(true);
            }
        }
        (ui, window)
    }

    fn pump_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + limit;
        let context = glib::MainContext::default();
        while Instant::now() < deadline {
            if done() {
                return true;
            }
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
        done()
    }

    #[test]
    #[ignore = "requires admitted Xvfb GTK proof"]
    fn actual_gtk_auth_send_failure_and_generation_reset() {
        assert!(
            std::env::var_os("TUNA_REQUIRE_AUTH_TRANSPORT_GTK").is_some(),
            "dedicated admission required"
        );
        gtk::init().expect("actual GTK display required");
        let calls = Rc::new(Calls::default());
        let (ui, _window) = lock_ui(&calls);
        // No conversation backend: the password service is unavailable and
        // the prompt falls back to the single-password Unlock.
        let fall_back = |ui: &Rc<LockUi>, password: u64, fingerprint: u64| {
            ui.auth_event(password, AuthService::Password, &AuthEvent::Unavailable);
            ui.command_result(password, false);
            ui.auth_event(
                fingerprint,
                AuthService::Fingerprint,
                &AuthEvent::Unavailable,
            );
            ui.command_result(fingerprint, false);
            assert!(ui.auth.borrow().legacy());
        };
        let (password, fingerprint) = lift(&ui, &calls, None);
        fall_back(&ui, password, fingerprint);
        let entry = ui.screens.borrow()[0].entry.password.clone();
        let pending = || ui.auth.borrow().legacy_pending();
        entry.set_text("controlled-only");
        entry.emit_by_name::<()>("activate", &[]);
        assert_eq!(entry.text(), "");
        assert!(entry.is_sensitive());
        assert_eq!(pending(), None);
        calls.unlock_next.set(Some(9));
        entry.set_text("controlled-only");
        entry.emit_by_name::<()>("activate", &[]);
        assert_eq!(pending(), Some(9));
        assert!(!entry.is_sensitive());
        assert_eq!(calls.unlocks.get(), 2);
        entry.emit_by_name::<()>("activate", &[]);
        assert_eq!(
            calls.unlocks.get(),
            2,
            "stale captured activation while pending cannot send"
        );
        let begins = calls.begins.borrow().len();
        ui.sync_connection_generation(Some(1));
        assert_eq!(pending(), None);
        assert_eq!(entry.text(), "");
        assert!(entry.is_sensitive());
        assert_eq!(
            calls.unlocks.get(),
            2,
            "reset itself must not submit credentials"
        );
        assert_eq!(
            calls.begins.borrow().len(),
            begins,
            "nothing begins before the snapshot"
        );
        assert!(calls.answers.borrow().is_empty());
        ui.resume_verification();
        let (password, fingerprint) = lift(&ui, &calls, None);
        fall_back(&ui, password, fingerprint);
        entry.set_text("explicit-fresh-input");
        entry.emit_by_name::<()>("activate", &[]);
        assert_eq!(calls.unlocks.get(), 3);
    }

    #[test]
    #[ignore = "requires admitted Xvfb GTK proof"]
    fn actual_gtk_two_question_conversation_and_back_soft_reset() {
        assert!(
            std::env::var_os("TUNA_REQUIRE_AUTH_PROMPT_GTK").is_some(),
            "dedicated admission required"
        );
        gtk::init().expect("actual GTK display required");
        crate::motion::set(tuna_shell_control::MotionPolicy::from_gnome(
            false, false, 1.0,
        ));
        let calls = Rc::new(Calls::default());
        let (ui, window) = lock_ui(&calls);
        // The bottom corners follow the curtain (`_setTransitionProgress`):
        // half way they are at 65% and half faded; Reduced Motion fades.
        let (curtain, corners) = {
            let s = &ui.screens.borrow()[0];
            (s.curtain.clone(), s.corners.clone())
        };
        let look = || corners.each_ref().map(|c| (c.scale().0, c.alpha()));
        assert!(look().iter().all(|&(_, alpha)| alpha == 0.0), "clock");
        for (reduced, scale) in [(false, 0.65), (true, 1.0)] {
            crate::motion::set(tuna_shell_control::MotionPolicy::from_gnome(
                true, reduced, 1.0,
            ));
            let distance = curtain.swipe_begin(Source::Drag).unwrap();
            curtain.swipe_update(0.5 * distance, distance);
            for (drawn, alpha) in look() {
                assert!((drawn - scale).abs() < 1e-9, "reduced={reduced}: {drawn}");
                assert!((alpha - 0.5).abs() < 1e-9, "reduced={reduced}: {alpha}");
            }
            assert!(!corners[0].can_target(), "not yet the page shown");
            // Animations off: the cancelled swipe lands on the clock.
            crate::motion::set(tuna_shell_control::MotionPolicy::from_gnome(
                false, false, 1.0,
            ));
            assert_eq!(curtain.swipe_end(0.0, distance, true), Some(Page::Clock));
            assert!(look().iter().all(|&(_, alpha)| alpha == 0.0));
        }
        // A printable key lifts the curtain and starts the answer
        // (`_onKeyPress` → `startPreemptiveInput`).
        let (password, fingerprint) = lift(&ui, &calls, Some('f'));
        let (entry, cancel, message, next) = {
            let s = &ui.screens.borrow()[0];
            (
                s.entry.clone(),
                s.cancel.clone(),
                s.message.clone(),
                s.next.clone(),
            )
        };
        assert_eq!(look(), [(1.0, 1.0); 2]);
        assert!(corners[0].can_target() && !corners[1].can_target());
        let shown = |entry: &PromptEntry| entry.area.child().expect("an entry");
        let placeholder = |w: &gtk::Widget| w.property::<Option<String>>("placeholder-text");
        let back_targetable = || cancel.is_visible() && cancel.can_target();

        // Step 1: PAM's "Password:" in the hidden entry; Back hidden.
        ui.auth_event(
            password,
            AuthService::Password,
            &AuthEvent::Query {
                sequence: 1,
                question: "Password:".into(),
                secret: true,
            },
        );
        assert!(shown(&entry).is::<gtk::PasswordEntry>());
        assert_eq!(placeholder(&shown(&entry)).as_deref(), Some("Password"));
        assert!(shown(&entry).is_sensitive());
        assert!(!back_targetable());
        // The question refocused the entry: the wake character is kept,
        // unselected, so the next keys follow it.
        let typing = entry.editable();
        assert_eq!(secret_buffer::typed(&typing), "f");
        assert_eq!(typing.selection_bounds(), None);
        assert_eq!(typing.position(), 1);
        let mut at = typing.position();
        typing.insert_text("irst-secret", &mut at);
        next.emit_clicked();
        assert_eq!(
            *calls.answers.borrow(),
            vec![(1, "first-secret".to_owned())]
        );
        assert!(
            !shown(&entry).is_sensitive(),
            "insensitive until the next question"
        );

        // An info message, then step 2: a visible code entry, Back shown.
        ui.auth_event(
            password,
            AuthService::Password,
            &AuthEvent::Info {
                text: "Open your authenticator app".into(),
            },
        );
        assert_eq!(message.label(), "Open your authenticator app");
        assert!(!message.has_css_class("login-dialog-message-warning"));
        ui.auth_event(
            password,
            AuthService::Password,
            &AuthEvent::Query {
                sequence: 2,
                question: "Verification code: ".into(),
                secret: false,
            },
        );
        assert!(shown(&entry).is::<gtk::Entry>());
        assert!(!shown(&entry).is::<gtk::PasswordEntry>());
        assert_eq!(
            placeholder(&shown(&entry)).as_deref(),
            Some("Verification code")
        );
        assert_eq!(entry.text.text(), "", "the previous answer is gone");
        assert_eq!(entry.password.text(), "");
        assert!(shown(&entry).is_sensitive());
        assert!(back_targetable());
        entry.text.set_text("123456");
        entry.text.emit_by_name::<()>("activate", &[]);
        // The answer waits until the info message has been read (2 s).
        assert_eq!(calls.answers.borrow().len(), 1);
        assert!(pump_until(Duration::from_secs(5), || calls
            .answers
            .borrow()
            .len()
            == 2));
        assert_eq!(calls.answers.borrow()[1], (2, "123456".to_owned()));

        // A fingerprint problem: error style at once.
        ui.auth_event(
            fingerprint,
            AuthService::Fingerprint,
            &AuthEvent::Problem {
                text: "Failed to match fingerprint".into(),
            },
        );
        assert_eq!(message.label(), "Failed to match fingerprint");
        assert!(message.has_css_class("login-dialog-message-warning"));

        // Back at step 2: soft reset to step 1 once both conversations
        // retired.
        cancel.emit_clicked();
        assert_eq!(calls.cancels.get(), 1);
        assert!(shown(&entry).is::<gtk::PasswordEntry>());
        assert_eq!(placeholder(&shown(&entry)).as_deref(), Some("Password"));
        assert!(!back_targetable());
        assert_eq!(message.label(), "");
        assert_eq!(entry.text.text(), "");
        assert_eq!(ui.screens.borrow()[0].curtain.active(), Page::Prompt);
        let begins = calls.begins.borrow().len();
        ui.command_result(password, false);
        ui.command_result(fingerprint, false);
        let (password2, fingerprint2) = {
            let b = calls.begins.borrow();
            assert_eq!(b.len(), begins + 2, "both begin again after retirement");
            (b[begins].1, b[begins + 1].1)
        };
        // The old conversation's steps no longer reach the prompt.
        ui.auth_event(
            password,
            AuthService::Password,
            &AuthEvent::Query {
                sequence: 3,
                question: "Stale:".into(),
                secret: false,
            },
        );
        assert!(shown(&entry).is::<gtk::PasswordEntry>());
        ui.auth_event(
            fingerprint2,
            AuthService::Fingerprint,
            &AuthEvent::FingerprintScan { swipe: false },
        );
        assert_eq!(message.label(), "(or place finger on reader)");
        // Once the reader has waited GNOME's 500 ms, the method shows.
        let methods = ui.screens.borrow()[0].auth_indicator.clone();
        assert!(!methods.reveals_child());
        assert!(pump_until(Duration::from_secs(3), || methods.reveals_child()));
        assert!(message.has_css_class("login-dialog-message-hint"));
        ui.auth_event(
            password2,
            AuthService::Password,
            &AuthEvent::Query {
                sequence: 1,
                question: "Password:".into(),
                secret: true,
            },
        );
        assert!(shown(&entry).is_sensitive());
        assert!(!back_targetable());
        assert_eq!(ui.auth.borrow().prompt_step(), 1);
        // Typed into the hidden entry, then a visible question: nothing
        // hidden is revealed in the visible entry.
        entry.password.set_text("hidden-typed");
        ui.auth_event(
            password2,
            AuthService::Password,
            &AuthEvent::Query {
                sequence: 2,
                question: "Code:".into(),
                secret: false,
            },
        );
        assert!(shown(&entry).is::<gtk::Entry>());
        assert!(!shown(&entry).is::<gtk::PasswordEntry>());
        assert_eq!(entry.text.text(), "", "hidden text is not revealed");
        assert_eq!(entry.password.text(), "");
        assert_eq!(placeholder(&shown(&entry)).as_deref(), Some("Code"));
        assert_eq!(calls.answers.borrow().len(), 2, "nothing sent");
        // The swap itself (`updateEntry`): visible text is carried into
        // the hidden entry, hidden text never into the visible one.
        let lone = PromptEntry {
            area: gtk::Overlay::new(),
            password: gtk::PasswordEntry::new(),
            text: gtk::Entry::new(),
            secret: Cell::new(true),
        };
        lone.area.set_child(Some(&lone.password));
        lone.password.set_text("s3cret");
        lone.set_secret(false);
        assert!(lone.area.child().unwrap().is::<gtk::Entry>());
        assert_eq!(lone.text.text(), "");
        assert_eq!(lone.password.text(), "");
        lone.text.set_text("visible");
        lone.set_secret(true);
        assert!(lone.area.child().unwrap().is::<gtk::PasswordEntry>());
        assert_eq!(secret_buffer::typed(&lone.password), "visible");
        assert_eq!(lone.text.text(), "");
        // Unlocked: the lock window goes, not just its state.
        entry.text.set_text("typed-after");
        ui.auth.borrow_mut().forget();
        ui.release_screens();
        assert!(ui.screens.borrow().is_empty());
        assert_eq!(entry.text.text(), "", "wiped at once");
        // Destroyed from the main loop, after the session lock's own
        // unlock request (`::unlocked` precedes it).
        assert!(window.is_visible(), "not inside the unlocked handler");
        assert!(
            pump_until(Duration::from_secs(2), || !window.is_visible()),
            "the lock window is destroyed"
        );
        assert_eq!(entry.text.text(), "", "nothing typed survives");
    }

    /// Login Options (#366): hidden without a choice, lists the smart card
    /// when it is offered; choosing it asks for the PIN in an empty entry
    /// that nothing typed before it reaches.
    ///
    /// GTK runs on one thread of a process, so this runs only where
    /// `scripts/tuna-auth-no-replay-gtk-proof` admits it, alone.
    #[test]
    fn actual_gtk_login_options_choose_the_smart_card() {
        if std::env::var_os("TUNA_REQUIRE_AUTH_PROMPT_GTK").is_none() {
            eprintln!("Login Options GTK test: not admitted, skipped");
            return;
        }
        gtk::init().expect("actual GTK display required");
        crate::motion::set(tuna_shell_control::MotionPolicy::from_gnome(
            false, false, 1.0,
        ));
        let calls = Rc::new(Calls::default());
        let (ui, window) = lock_ui(&calls);
        let (menu, entry, other_user) = {
            let s = &ui.screens.borrow()[0];
            (s.auth_menu.clone(), s.entry.clone(), s.other_user.clone())
        };
        let item = |service| {
            let (_, item) = menu.items.iter().find(|(s, _)| *s == service).unwrap();
            item.clone()
        };
        // What every monitor's clock says.
        let clock_hints = || -> Vec<String> {
            let screens = ui.screens.borrow();
            let texts = screens.iter().map(|s| s.hint_label.label().to_string());
            texts.collect()
        };
        assert_eq!(clock_hints(), ["Click or press a key"]);
        let (password, fingerprint) = lift(&ui, &calls, Some('f'));
        assert!(!menu.button.is_visible(), "one method is no choice");
        calls.smartcard.set(true);
        ui.drive(|_, _| ());
        assert!(menu.button.is_visible());
        assert!(!menu.list.is_visible());
        // The keyboard alone gets there, which is how V-LOCK-SMARTCARD-UNCONFIGURED
        // (scripts/lib/vm_lock_smartcard.py) drives it blind, on a hardware
        // session: the Power button shown (Suspend is always offered), at
        // 1280x800, whether or not another user may log in. GTK orders the
        // focus by where the widgets are, so the size matters.
        let go = |direction: gtk::DirectionType| {
            window.emit_by_name::<()>("move-focus", &[&direction]);
        };
        let settle = || pump_until(Duration::from_millis(300), || false);
        let card = item(AuthService::Smartcard);
        let (power, rows) = {
            let s = &ui.screens.borrow()[0];
            for (action, row) in &s.power_buttons {
                row.set_visible(*action == crate::power::Action::Suspend);
            }
            (s.power_toggle.clone(), s.power_rows.clone())
        };
        power.set_visible(true);
        window.set_default_size(1280, 800);
        assert!(pump_until(Duration::from_secs(10), || {
            (window.width(), window.height()) == (1280, 800)
        }));
        for another in [true, false] {
            other_user.set_visible(another);
            entry.focus();
            settle();
            go(gtk::DirectionType::TabBackward);
            assert!(power.is_focus(), "Shift+Tab misses the Power button");
            go(gtk::DirectionType::TabBackward);
            assert!(menu.button.is_focus(), "Shift+Tab misses Login Options");
            menu.button.emit_by_name::<()>("activate", &[]);
            assert!(pump_until(Duration::from_secs(10), || card.is_mapped()));
            settle();
            for _ in 0..4 {
                go(gtk::DirectionType::TabForward);
                settle();
            }
            assert!(card.is_focus(), "Tab misses Smartcard");
            assert!(!rows.is_visible(), "the power rows stayed shut");
            menu.close();
        }
        other_user.set_visible(false);
        power.set_visible(false);
        entry.focus();
        menu.button.emit_clicked();
        assert!(menu.list.is_visible());
        assert!(item(AuthService::Password).is_active());
        assert_eq!(clock_hints(), ["Click or press a key"]);
        entry.password.set_text("typed-password");
        item(AuthService::Smartcard).emit_clicked();
        assert!(!menu.list.is_visible(), "choosing closes the menu");
        assert_eq!(entry.password.text(), "", "typed text went");
        assert!(!entry.current().is_sensitive(), "no PIN is asked yet");
        assert_eq!(clock_hints(), ["Insert smartcard"]);
        let begun = calls.begins.borrow().len();
        ui.command_result(password, false);
        ui.command_result(fingerprint, false);
        let (service, card) = calls.begins.borrow()[begun];
        assert_eq!(service, AuthService::Smartcard);
        ui.auth_event(
            card,
            AuthService::Smartcard,
            &AuthEvent::Query {
                sequence: 1,
                question: "PIN for Card:".into(),
                secret: true,
            },
        );
        assert!(entry.current().is::<gtk::PasswordEntry>());
        assert_eq!(
            entry
                .current()
                .property::<Option<String>>("placeholder-text")
                .as_deref(),
            Some("PIN for Card")
        );
        assert!(calls.answers.borrow().is_empty(), "nothing was carried");
        assert!(item(AuthService::Smartcard).is_active());
        // Choosing the one in use changes nothing and keeps its mark.
        let begun = calls.begins.borrow().len();
        menu.button.emit_clicked();
        item(AuthService::Smartcard).emit_clicked();
        assert!(item(AuthService::Smartcard).is_active());
        assert_eq!(calls.begins.borrow().len(), begun);
        entry.password.set_text("4711");
        entry.password.emit_by_name::<()>("activate", &[]);
        assert_eq!(*calls.answers.borrow(), [(1, "4711".to_owned())]);
        // Back at the clock the card's hint stays, on a monitor plugged in
        // now too, until the next prompt begins with the password.
        ui.cancel_prompt();
        assert_eq!(ui.screens.borrow()[0].curtain.active(), Page::Clock);
        assert_eq!(clock_hints(), ["Insert smartcard"]);
        let _late = ui.screen(None, None);
        assert_eq!(clock_hints(), ["Insert smartcard", "Insert smartcard"]);
        // Both cancelled conversations end: the next prompt may begin.
        let reader = *calls.begins.borrow().last().unwrap();
        assert_eq!(reader.0, AuthService::Fingerprint);
        ui.command_result(card, false);
        ui.command_result(reader.1, false);
        assert_eq!(clock_hints(), ["Insert smartcard", "Insert smartcard"]);
        let (password, fingerprint) = lift(&ui, &calls, None);
        assert!(item(AuthService::Password).is_active());
        assert_eq!(
            clock_hints(),
            ["Click or press a key", "Click or press a key"]
        );
        // An unavailable card goes back to the password, and so does the hint.
        ui.select_mechanism(AuthService::Smartcard);
        assert_eq!(clock_hints(), ["Insert smartcard", "Insert smartcard"]);
        let begun = calls.begins.borrow().len();
        ui.command_result(password, false);
        ui.command_result(fingerprint, false);
        let (service, card) = calls.begins.borrow()[begun];
        assert_eq!(service, AuthService::Smartcard);
        ui.auth_event(card, AuthService::Smartcard, &AuthEvent::Unavailable);
        ui.command_result(card, false);
        assert!(pump_until(Duration::from_secs(15), || {
            clock_hints() == ["Click or press a key", "Click or press a key"]
        }));
        // The next lock starts with the default text.
        ui.hints
            .set_auth_hint(Some(tuna_auth_prompt::SMARTCARD_CLOCK_HINT));
        ui.release_screens();
        let _next = ui.screen(None, None);
        assert_eq!(clock_hints(), ["Click or press a key"]);
    }

    /// Web login (#366) in the entry's place: a choice only once offered, its
    /// button, dialog, Cancel and Done, and the password's question still
    /// there behind it.
    ///
    /// Admitted like the Login Options test above.
    #[test]
    fn actual_gtk_web_login_replaces_the_entry_and_done_answers_once() {
        if std::env::var_os("TUNA_REQUIRE_AUTH_PROMPT_GTK").is_none() {
            eprintln!("web login GTK test: not admitted, skipped");
            return;
        }
        gtk::init().expect("actual GTK display required");
        crate::motion::set(tuna_shell_control::MotionPolicy::from_gnome(
            false, false, 1.0,
        ));
        let calls = Rc::new(Calls::default());
        calls.web_login.set(true);
        let (ui, window) = lock_ui(&calls);
        let (curtain, input) = {
            let s = &ui.screens.borrow()[0];
            (s.curtain.clone(), s.input.clone())
        };
        ui.lift(&curtain, &input, None);
        let begun = |service| {
            let begins = calls.begins.borrow();
            begins.iter().find(|(s, _)| *s == service).unwrap().1
        };
        let (password, web_id) = (begun(AuthService::Password), begun(AuthService::WebLogin));
        let (menu, entry, wiggle, web) = {
            let s = &ui.screens.borrow()[0];
            (
                s.auth_menu.clone(),
                s.entry.clone(),
                s.entry_wiggle.clone(),
                input.web_login.clone(),
            )
        };
        ui.auth_event(
            password,
            AuthService::Password,
            &AuthEvent::Query {
                sequence: 1,
                question: "Password: ".into(),
                secret: true,
            },
        );
        assert!(!menu.button.is_visible(), "nothing is offered yet");
        ui.auth_event(
            web_id,
            AuthService::WebLogin,
            &AuthEvent::WebLogin {
                sequence: 1,
                button: Some("Log In".into()),
                message: "Log in online".into(),
                url: "https://idp.example/device/".into(),
                code: Some("1234-5678".into()),
            },
        );
        assert!(menu.button.is_visible() && wiggle.is_visible());
        entry.password.set_text("typed-password");
        let begins = calls.begins.borrow().len();
        ui.select_mechanism(AuthService::WebLogin);
        assert_eq!(entry.password.text(), "", "typed text went");
        assert!(web.is_shown() && !wiggle.is_visible());
        let named = |class| by_class(web.root.upcast_ref(), class);
        let press = |label: &str| {
            let button = button_labelled(web.root.upcast_ref(), label);
            button.expect(label).emit_clicked();
        };
        let text = |class| {
            let label = named(class).unwrap();
            assert!(label.is_focusable(), "{class}");
            label.downcast::<gtk::Label>().unwrap().label()
        };
        let dialog = || named("web-login-prompt").unwrap().is_visible();
        assert!(!dialog());
        press("Log In");
        assert!(dialog());
        assert_eq!(text("web-login-url-label"), "idp.example/device");
        assert_eq!(text("web-login-code-label"), "1234-5678");
        press("Cancel");
        assert!(!dialog() && web.is_shown(), "back at the button");
        press("Log In");
        assert!(calls.answers.borrow().is_empty());
        press("Done");
        press("Done");
        assert_eq!(*calls.answers.borrow(), [(1, String::new())]);
        ui.select_mechanism(AuthService::Password);
        assert!(!web.is_shown() && wiggle.is_visible());
        assert!(entry.current().is_sensitive(), "the question still waits");
        assert_eq!(calls.begins.borrow().len(), begins, "nothing restarted");
        assert_eq!(calls.cancels.get(), 0);
        window.destroy();
    }

    /// The passkey chosen in Login Options (#366): the instruction to insert
    /// the key in the entry's place, then with the key in the PIN on the same
    /// entry, which never carries the typed password over, and the touch
    /// instruction once it was sent.
    ///
    /// Admitted like the Login Options test above.
    #[test]
    fn actual_gtk_passkey_asks_for_the_key_the_pin_and_the_touch() {
        if std::env::var_os("TUNA_REQUIRE_AUTH_PROMPT_GTK").is_none() {
            eprintln!("passkey GTK test: not admitted, skipped");
            return;
        }
        gtk::init().expect("actual GTK display required");
        crate::motion::set(tuna_shell_control::MotionPolicy::from_gnome(
            false, false, 1.0,
        ));
        let calls = Rc::new(Calls::default());
        calls.web_login.set(true);
        let (ui, window) = lock_ui(&calls);
        let (curtain, input) = {
            let s = &ui.screens.borrow()[0];
            (s.curtain.clone(), s.input.clone())
        };
        ui.lift(&curtain, &input, None);
        let begun = |service| {
            let begins = calls.begins.borrow();
            begins.iter().rev().find(|(s, _)| *s == service).unwrap().1
        };
        let ask_password = || {
            ui.auth_event(
                begun(AuthService::Password),
                AuthService::Password,
                &AuthEvent::Query {
                    sequence: 1,
                    question: "Password: ".into(),
                    secret: true,
                },
            );
        };
        let offer = |key_connected| {
            ui.auth_event(
                begun(AuthService::WebLogin),
                AuthService::Passkey,
                &AuthEvent::Passkey {
                    sequence: 1,
                    key_connected,
                    init_instruction: "Insert your passkey".into(),
                    pin_prompt: "Security key PIN".into(),
                    pin_attempts: 2,
                    touch_instruction: "Touch security key".into(),
                },
            );
        };
        let (menu, entry, message) = {
            let s = &ui.screens.borrow()[0];
            (s.auth_menu.clone(), s.entry.clone(), s.message.clone())
        };
        let title = || {
            let title = by_class(
                input.choices.root.upcast_ref(),
                "login-dialog-auth-list-title-label",
            );
            title.unwrap().downcast::<gtk::Label>().unwrap().label()
        };
        ask_password();
        offer(false);
        assert!(menu.button.is_visible() && !input.choices.is_shown());
        entry.password.set_text("typed-password");
        ui.select_mechanism(AuthService::Passkey);
        assert_eq!(entry.password.text(), "", "typed text went");
        assert!(input.choices.is_shown() && !entry.current().is_sensitive());
        assert_eq!(title(), "Insert your passkey");
        // Back starts over, with the password; the key is in by now.
        let ended = [
            AuthService::Password,
            AuthService::Fingerprint,
            AuthService::WebLogin,
        ]
        .map(begun);
        ui.cancel_prompt();
        assert_eq!(calls.cancels.get(), 1);
        for request in ended {
            ui.command_result(request, false);
        }
        assert!(!input.choices.is_shown());
        ask_password();
        offer(true);
        ui.select_mechanism(AuthService::Passkey);
        assert!(!input.choices.is_shown() && entry.current().is_sensitive());
        assert_eq!(
            entry.password.placeholder_text().unwrap(),
            "Security key PIN"
        );
        assert!(message.label().starts_with("You have 2 attempts left."));
        assert!(calls.answers.borrow().is_empty());
        entry.password.set_text("4711");
        entry.password.emit_activate();
        assert_eq!(*calls.answers.borrow(), [(1, "4711".to_owned())]);
        assert_eq!(entry.password.text(), "", "the PIN went");
        assert!(input.choices.is_shown());
        assert_eq!(title(), "Touch security key");
        // The password's question is still there, and has nothing of the PIN.
        ui.select_mechanism(AuthService::Password);
        assert!(!input.choices.is_shown() && entry.current().is_sensitive());
        assert_eq!(entry.password.text(), "");
        assert_eq!(calls.cancels.get(), 1, "leaving restarts nothing");
        window.destroy();
    }

    /// SSSD's smart card chosen in Login Options (#366), where it takes the
    /// place of GDM's: its certificates in the entry's place, then the PIN on
    /// the same entry, which never carries the typed password over; Back to
    /// the list, and a keypad's instruction alone.
    ///
    /// Admitted like the Login Options test above.
    #[test]
    fn actual_gtk_sssd_smart_card_lists_its_certificates_and_asks_the_pin() {
        if std::env::var_os("TUNA_REQUIRE_AUTH_PROMPT_GTK").is_none() {
            eprintln!("SSSD smart card GTK test: not admitted, skipped");
            return;
        }
        gtk::init().expect("actual GTK display required");
        crate::motion::set(tuna_shell_control::MotionPolicy::from_gnome(
            false, false, 1.0,
        ));
        let calls = Rc::new(Calls::default());
        calls.web_login.set(true);
        calls.smartcard.set(true);
        let (ui, window) = lock_ui(&calls);
        let (curtain, input, menu, entry, hint) = {
            let s = &ui.screens.borrow()[0];
            (
                s.curtain.clone(),
                s.input.clone(),
                s.auth_menu.clone(),
                s.entry.clone(),
                s.hint_label.clone(),
            )
        };
        ui.lift(&curtain, &input, None);
        let begun = |service| {
            let begins = calls.begins.borrow();
            begins.iter().rev().find(|(s, _)| *s == service).unwrap().1
        };
        ui.auth_event(
            begun(AuthService::Password),
            AuthService::Password,
            &AuthEvent::Query {
                sequence: 1,
                question: "Password: ".into(),
                secret: true,
            },
        );
        let listed = || -> Vec<AuthService> {
            let shown = menu.items.iter().filter(|(_, item)| item.get_visible());
            shown.map(|(service, _)| *service).collect()
        };
        assert_eq!(listed(), [AuthService::Password, AuthService::Smartcard]);
        let certificate = |sequence, uses_keypad| tuna_shell_control::SmartcardCertificate {
            sequence,
            title: format!("Ada {sequence}"),
            subtitle: Some("Signing".into()),
            pin_prompt: format!("PIN {sequence}"),
            uses_keypad,
        };
        ui.auth_event(
            begun(AuthService::WebLogin),
            AuthService::SssdSmartcard,
            &AuthEvent::SssdSmartcard {
                certificates: vec![certificate(2, false), certificate(3, false)],
            },
        );
        assert_eq!(
            listed(),
            [AuthService::Password, AuthService::SssdSmartcard]
        );
        assert!(!input.choices.is_shown(), "an offer alone changes nothing");
        entry.password.set_text("typed-password");
        let item = menu
            .items
            .iter()
            .find(|(s, _)| *s == AuthService::SssdSmartcard);
        let item = item.unwrap().1.clone();
        assert_eq!(item.label().unwrap(), "Smartcard");
        item.emit_clicked();
        assert_eq!(entry.password.text(), "", "typed text went");
        assert_eq!(hint.label(), "Insert smartcard");
        assert!(input.choices.is_shown() && !entry.current().is_sensitive());
        let root = input.choices.root.clone().upcast::<gtk::Widget>();
        let title = by_class(&root, "login-dialog-auth-list-title-label").unwrap();
        let title = title.downcast::<gtk::Label>().unwrap();
        assert_eq!(title.label(), "Select Identity");
        let rows = by_class(&root, "login-dialog-auth-list").unwrap();
        let rows = rows.downcast::<gtk::ListBox>().unwrap();
        assert!(rows.row_at_index(1).is_some() && rows.row_at_index(2).is_none());
        let second = || rows.row_at_index(1).unwrap();
        rows.emit_by_name::<()>("row-activated", &[&second()]);
        assert!(!input.choices.is_shown() && entry.current().is_sensitive());
        assert_eq!(entry.password.placeholder_text().unwrap(), "PIN 3");
        // Back: the list, and nothing of the PIN.
        entry.password.set_text("47");
        ui.cancel_prompt();
        assert!(input.choices.is_shown());
        assert_eq!(entry.password.text(), "");
        rows.emit_by_name::<()>("row-activated", &[&second()]);
        assert!(calls.answers.borrow().is_empty());
        entry.password.set_text("4711");
        entry.password.emit_activate();
        assert_eq!(*calls.answers.borrow(), [(3, "4711".to_owned())]);
        assert_eq!(entry.password.text(), "", "the PIN went");
        assert!(!entry.current().is_sensitive(), "it is being checked");
        // The password's question is still there, and has nothing of the PIN.
        ui.select_mechanism(AuthService::Password);
        assert!(entry.current().is_sensitive());
        assert_eq!(entry.password.text(), "");
        assert_eq!(calls.cancels.get(), 0, "nothing restarted");
        // A reader with its own keypad: its instruction, answered empty.
        ui.auth_event(
            begun(AuthService::WebLogin),
            AuthService::SssdSmartcard,
            &AuthEvent::SssdSmartcard {
                certificates: vec![certificate(4, true)],
            },
        );
        ui.select_mechanism(AuthService::SssdSmartcard);
        assert!(input.choices.is_shown() && !entry.current().is_sensitive());
        assert_eq!(title.label(), "PIN 4");
        assert!(rows.row_at_index(0).is_none());
        assert_eq!(calls.answers.borrow()[1..], [(4, String::new())]);
        window.destroy();
    }

    /// The web login dialog never asks for more than a small output, whose
    /// size a session-lock surface must have exactly (#2468): the prompt
    /// scrolls instead, and Cancel and Done come into view with the focus.
    ///
    /// Admitted like the Login Options test above.
    #[test]
    fn actual_gtk_web_login_dialog_fits_small_outputs() {
        if std::env::var_os("TUNA_REQUIRE_AUTH_PROMPT_GTK").is_none() {
            eprintln!("web login size GTK test: not admitted, skipped");
            return;
        }
        gtk::init().expect("actual GTK display required");
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("style.css"));
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().unwrap(),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        crate::motion::set(tuna_shell_control::MotionPolicy::from_gnome(
            false, false, 1.0,
        ));
        // 1280x800 (the nested proof), 1280x720, and 800x600 at scale 2,
        // each with a short address and one wider than any of them.
        let short = "https://idp.example.org/device/".to_owned();
        let long = format!("https://idp.example/{}", "device".repeat(40));
        let sizes = [(1280, 800), (1280, 720), (400, 300)];
        for ((width, height), url) in [&short, &long]
            .into_iter()
            .flat_map(|url| sizes.map(|size| (size, url)))
        {
            let calls = Rc::new(Calls::default());
            calls.web_login.set(true);
            let (ui, window) = lock_ui(&calls);
            window.set_default_size(width, height);
            let (curtain, input) = {
                let s = &ui.screens.borrow()[0];
                (s.curtain.clone(), s.input.clone())
            };
            ui.lift(&curtain, &input, None);
            let web_id = {
                let begins = calls.begins.borrow();
                begins
                    .iter()
                    .find(|(s, _)| *s == AuthService::WebLogin)
                    .unwrap()
                    .1
            };
            ui.auth_event(
                web_id,
                AuthService::WebLogin,
                &AuthEvent::WebLogin {
                    sequence: 1,
                    button: Some("Log In".into()),
                    message: "Log in online with another device".into(),
                    url: url.clone(),
                    code: Some("1234-5678".into()),
                },
            );
            ui.select_mechanism(AuthService::WebLogin);
            let web = input.web_login.root.clone().upcast::<gtk::Widget>();
            let button = |label: &str| button_labelled(&web, label).expect(label);
            // Placed for this output: the prompt's margin counts too.
            assert!(
                pump_until(Duration::from_secs(5), || button("Log In").has_focus()
                    && (window.width(), window.height()) == (width, height)),
                "{width}x{height}: got {}x{}, focus {}",
                window.width(),
                window.height(),
                button("Log In").has_focus()
            );
            pump_until(Duration::from_millis(200), || false);
            button("Log In").emit_clicked();
            // Measured before the next layout: the first surface committed
            // with the dialog already has to fit.
            let (min_width, ..) = window.measure(gtk::Orientation::Horizontal, -1);
            let (min_height, ..) = window.measure(gtk::Orientation::Vertical, width.max(min_width));
            assert!(
                min_width <= width && min_height <= height,
                "the lock window needs {min_width}x{min_height} on {width}x{height}"
            );
            // Done has the focus; Shift+Tab and Tab go to Cancel and back.
            let in_view = |label: &str| {
                let bounds = button(label).compute_bounds(&window).unwrap();
                bounds.height() > 0.0
                    && bounds.x() >= 0.0
                    && bounds.y() >= 0.0
                    && bounds.x() + bounds.width() <= width as f32
                    && bounds.y() + bounds.height() <= height as f32
            };
            for (direction, label) in [
                (None, "Done"),
                (Some(gtk::DirectionType::TabBackward), "Cancel"),
                (Some(gtk::DirectionType::TabForward), "Done"),
            ] {
                if let Some(direction) = direction {
                    window.child_focus(direction);
                }
                assert!(
                    pump_until(Duration::from_secs(2), || button(label).has_focus()
                        && in_view(label)),
                    "{label} on {width}x{height}: {:?}",
                    button(label).compute_bounds(&window)
                );
            }
            assert_eq!((window.width(), window.height()), (width, height));
            window.destroy();
        }
    }

    /// GDM's choice list (#366) in the entry's place: named rows, the first
    /// focused, the chosen key sent once, and nothing typed or chosen
    /// reaches the PIN question after it.
    ///
    /// Admitted like the Login Options test above.
    #[test]
    fn actual_gtk_choice_list_sends_the_chosen_key_once() {
        if std::env::var_os("TUNA_REQUIRE_AUTH_PROMPT_GTK").is_none() {
            eprintln!("choice list GTK test: not admitted, skipped");
            return;
        }
        gtk::init().expect("actual GTK display required");
        crate::motion::set(tuna_shell_control::MotionPolicy::from_gnome(
            false, false, 1.0,
        ));
        let calls = Rc::new(Calls::default());
        let (ui, window) = lock_ui(&calls);
        let (password, _) = lift(&ui, &calls, Some('f'));
        let (entry, wiggle, choices) = {
            let s = &ui.screens.borrow()[0];
            (
                s.entry.clone(),
                s.entry_wiggle.clone(),
                s.input.choices.clone(),
            )
        };
        assert_eq!(secret_buffer::typed(&entry.password), "f");
        let list = |sequence| AuthEvent::ChoiceQuery {
            sequence,
            prompt: "Select a certificate".into(),
            choices: vec![
                ("cert-1".into(), "Ada (Authentication)".into()),
                ("cert-2".into(), "Ada (Signing)".into()),
            ],
        };
        ui.auth_event(password, AuthService::Password, &list(1));
        assert!(choices.is_shown() && choices.root.is_visible());
        assert!(!wiggle.is_visible(), "the list replaces the entry");
        assert!(!entry.current().is_sensitive());
        assert_eq!(entry.password.text(), "", "typed text went");
        let title = by_class(
            choices.root.upcast_ref(),
            "login-dialog-auth-list-title-label",
        )
        .and_downcast::<gtk::Label>()
        .unwrap();
        assert_eq!(title.label(), "Select a certificate");
        let rows = by_class(choices.root.upcast_ref(), "login-dialog-auth-list")
            .and_downcast::<gtk::ListBox>()
            .unwrap();
        let row = |index| rows.row_at_index(index).unwrap();
        for (index, label) in [(0, "Ada (Authentication)"), (1, "Ada (Signing)")] {
            assert!(gtk::test_accessible_has_property(
                &row(index),
                gtk::AccessibleProperty::Label
            ));
            let shown = by_class(row(index).upcast_ref(), "login-dialog-auth-list-label")
                .and_downcast::<gtk::Label>()
                .unwrap();
            assert_eq!(shown.label(), label);
        }
        assert!(rows.row_at_index(2).is_none());
        let focused = |row: &gtk::ListBoxRow| {
            gtk::prelude::GtkWindowExt::focus(&window).as_ref() == Some(row.upcast_ref())
        };
        assert!(pump_until(Duration::from_secs(5), || focused(&row(0))));
        // The keys GTK binds on the list: Down, then Return.
        rows.emit_by_name::<()>(
            "move-cursor",
            &[&gtk::MovementStep::DisplayLines, &1i32, &false, &false],
        );
        assert!(focused(&row(1)));
        // A re-render keeps the row that has the focus.
        ui.drive(|_, _| ());
        ui.screens.borrow()[0].input.focus();
        assert!(focused(&row(1)));
        let chosen = row(1);
        rows.emit_by_name::<()>("activate-cursor-row", &[]);
        assert_eq!(*calls.answers.borrow(), [(1, "cert-2".to_owned())]);
        // The list is gone; activating its old row sends nothing.
        assert!(!choices.is_shown() && !choices.root.is_visible());
        rows.emit_by_name::<()>("row-activated", &[&chosen]);
        assert_eq!(calls.answers.borrow().len(), 1, "sent once");
        ui.auth_event(
            password,
            AuthService::Password,
            &AuthEvent::Query {
                sequence: 2,
                question: "PIN:".into(),
                secret: true,
            },
        );
        assert!(wiggle.is_visible() && entry.current().is_sensitive());
        assert_eq!(entry.password.text(), "");
        assert_eq!(calls.answers.borrow().len(), 1, "nothing answered the PIN");
        // Escape (`cancel`) with a list up drops it unanswered.
        ui.auth_event(password, AuthService::Password, &list(3));
        assert!(choices.is_shown());
        let cancels = calls.cancels.get();
        ui.cancel_prompt();
        assert!(!choices.is_shown());
        assert_eq!(calls.cancels.get(), cancels + 1);
        assert_eq!(calls.answers.borrow().len(), 1);
    }

    fn button_labelled(root: &gtk::Widget, label: &str) -> Option<gtk::Button> {
        let own = root.downcast_ref::<gtk::Button>();
        if let Some(button) = own.filter(|b| b.label().as_deref() == Some(label)) {
            return Some(button.clone());
        }
        std::iter::successors(root.first_child(), |w| w.next_sibling())
            .find_map(|child| button_labelled(&child, label))
    }

    fn by_class(root: &gtk::Widget, class: &str) -> Option<gtk::Widget> {
        if root.has_css_class(class) {
            return Some(root.clone());
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            if let Some(found) = by_class(&widget, class) {
                return Some(found);
            }
            child = widget.next_sibling();
        }
        None
    }

    /// The window's own controller of a type (the last one added).
    fn controller<T: IsA<gtk::glib::Object>>(window: &gtk::Window) -> T {
        let all = window.observe_controllers();
        (0..all.n_items())
            .find_map(|i| all.item(i)?.downcast::<T>().ok())
            .expect("the lock window has the controller")
    }

    fn press(window: &gtk::Window, key: gtk::gdk::Key) -> bool {
        use gtk::glib::translate::IntoGlib;
        controller::<gtk::EventControllerKey>(window).emit_by_name::<bool>(
            "key-pressed",
            &[&key.into_glib(), &0u32, &gtk::gdk::ModifierType::empty()],
        )
    }

    fn click(window: &gtk::Window) {
        controller::<gtk::GestureClick>(window)
            .emit_by_name::<()>("released", &[&1i32, &5.0f64, &5.0f64]);
    }

    /// Where AT-SPI puts `widget` in its window, and where it is drawn.
    /// GTK adds up each ancestor's position within its parent's content,
    /// which loses every ancestor's CSS padding and border
    /// (docs/upstream-reports/gtk-atspi-extents-ignore-padding.md).
    fn announced_and_drawn(widget: &gtk::Widget) -> ((f32, f32), (f32, f32)) {
        let at = |of: &gtk::Widget, within: &gtk::Widget| {
            let bounds = of.compute_bounds(within).expect("a laid out widget");
            (bounds.x(), bounds.y())
        };
        let (mut child, mut announced) = (widget.clone(), (0.0, 0.0));
        while let Some(parent) = child.parent() {
            let (x, y) = at(&child, &parent);
            announced = (announced.0 + x, announced.1 + y);
            child = parent;
        }
        (announced, at(widget, &child))
    }

    fn wheel_down(window: &gtk::Window) {
        controller::<gtk::EventControllerScroll>(window)
            .emit_by_name::<bool>("scroll", &[&0.0f64, &1.0f64]);
    }

    /// The end-session confirmation on the lock screen (#365), with the
    /// production dialog behind it: modal for keys, clicks and the wheel;
    /// its countdown never runs unseen while the lock surfaces are gone;
    /// it moves to and from the overlay window as the session is unlocked
    /// and locked; and what the lock screen doesn't offer waits for the
    /// unlock, unseen and unanswered.
    ///
    /// GTK runs on one thread of a process, so this runs only where the
    /// gtk-shell job admits it, alone; the job requires the pass marker,
    /// which a skipped run never prints.
    #[test]
    fn actual_gtk_power_card_is_modal_and_follows_the_lock() {
        use gtk::gdk::Key;
        if std::env::var("TUNA_REQUIRE_LOCK_POWER_CARD").as_deref() != Ok("1") {
            eprintln!("lock power-card GTK test: needs TUNA_REQUIRE_LOCK_POWER_CARD=1, skipped");
            return;
        }
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
        gtk::init().expect("actual GTK display required");
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("style.css"));
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().unwrap(),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        crate::motion::set(tuna_shell_control::MotionPolicy::from_gnome(
            false, false, 1.0,
        ));
        let calls = Rc::new(Calls::default());
        let (ui, window) = lock_ui(&calls);
        ui.wants_lock.set(true);
        let app = gtk::Application::new(
            Some("org.tuna.LockPowerCardProof"),
            gtk::gio::ApplicationFlags::NON_UNIQUE,
        );
        app.register(gio::Cancellable::NONE).unwrap();
        let power = crate::power::PowerUi::new(&app, Rc::new(|| {}));
        ui.set_power_ui(power.clone());
        let pump = |ms| pump_until(Duration::from_millis(ms), || false);
        let parts = || {
            let screens = ui.screens.borrow();
            let s = screens.last().expect("a lock screen");
            (
                s.card.clone(),
                s.card_cancel.clone(),
                s.card_confirm.clone(),
                s.curtain.clone(),
            )
        };

        // Modal: only the card's own keys do anything.
        calls.restart.set(true);
        power.open_restart(60);
        let (card, cancel, confirm, curtain) = parts();
        assert!(card.is_visible() && cancel.is_focus());
        assert!(!power.open_state().1, "no overlay behind the lock");
        // A pointer driven by AT-SPI extents hits the card's buttons.
        assert!(pump_until(Duration::from_secs(3), || cancel.width() > 0));
        for button in [&cancel, &confirm] {
            let (announced, drawn) = announced_and_drawn(button.upcast_ref());
            assert_eq!(
                announced,
                drawn,
                "{:?} is announced off itself",
                button.label()
            );
        }
        assert!(press(&window, Key::a));
        click(&window);
        wheel_down(&window);
        assert_eq!(curtain.active(), Page::Clock, "input lifted the curtain");
        assert!(press(&window, Key::Tab) && confirm.is_focus());
        assert!(press(&window, Key::Tab) && cancel.is_focus());
        assert!(!press(&window, Key::Return), "Return is Cancel's to take");
        assert_eq!(curtain.active(), Page::Clock);
        // A prompt that comes up by itself leaves Cancel the focus, and
        // has it once the card is gone.
        curtain.show_page(Page::Prompt);
        assert!(cancel.is_focus(), "the prompt took the card's focus");
        cancel.emit_clicked();
        assert!(!card.is_visible());
        assert_eq!(power.open_state().0, None);
        let entry = ui.screens.borrow()[0].entry.clone();
        assert!(entry.has_focus(), "the prompt has its focus back");

        // The same with GDM's choice list in the entry's place (#366):
        // neither the prompt's focus effect nor a list that arrives behind
        // the card takes the focus, and the list has it once the card is
        // gone.
        let (password, fingerprint) = lift(&ui, &calls, None);
        let choices = ui.screens.borrow()[0].input.choices.clone();
        let list = |sequence| AuthEvent::ChoiceQuery {
            sequence,
            prompt: "Select a certificate".into(),
            choices: vec![(format!("cert-{sequence}"), "Ada".into())],
        };
        let listed = || {
            gtk::prelude::GtkWindowExt::focus(&window)
                .is_some_and(|focus| focus.is_ancestor(&choices.root))
        };
        ui.auth_event(password, AuthService::Password, &list(1));
        assert!(choices.is_shown());
        assert!(pump_until(Duration::from_secs(3), listed));
        power.open_restart(60);
        assert!(cancel.is_focus(), "the card opens on Cancel over a list");
        cancel.emit_clicked();
        assert!(!card.is_visible());
        assert!(listed(), "the list has the focus back");
        assert!(!entry.has_focus(), "the hidden entry took the focus");
        power.open_restart(60);
        ui.auth_event(password, AuthService::Password, &list(2));
        assert!(cancel.is_focus(), "the focus effect took the card's focus");
        pump(300);
        assert!(choices.is_shown());
        assert!(cancel.is_focus(), "an arriving list took the card's focus");
        cancel.emit_clicked();
        assert!(listed(), "the new list has the focus");

        ui.cancel_prompt();
        curtain.show_page(Page::Clock);

        // And with web login there (#366), begun once the cancelled
        // conversations have retired.
        ui.command_result(password, false);
        ui.command_result(fingerprint, false);
        calls.web_login.set(true);
        let input = ui.screens.borrow()[0].input.clone();
        ui.lift(&curtain, &input, None);
        let web_id = {
            let begins = calls.begins.borrow();
            let web = begins.iter().rev().find(|b| b.0 == AuthService::WebLogin);
            web.expect("web login begins with the prompt").1
        };
        let offer = |sequence| AuthEvent::WebLogin {
            sequence,
            button: None,
            message: "Log in online".into(),
            url: format!("https://idp.example/{sequence}"),
            code: None,
        };
        let in_web = || {
            gtk::prelude::GtkWindowExt::focus(&window)
                .is_some_and(|focus| focus.is_ancestor(&input.web_login.root))
        };
        ui.auth_event(web_id, AuthService::WebLogin, &offer(1));
        ui.select_mechanism(AuthService::WebLogin);
        assert!(input.web_login.is_shown());
        assert!(pump_until(Duration::from_secs(3), in_web));
        power.open_restart(60);
        assert!(cancel.is_focus(), "the card opens on Cancel over web login");
        ui.auth_event(web_id, AuthService::WebLogin, &offer(2));
        pump(300);
        assert!(input.web_login.is_shown());
        assert!(cancel.is_focus(), "a web login offer took the card's focus");
        cancel.emit_clicked();
        assert!(in_web(), "web login has the focus back");
        ui.select_mechanism(AuthService::Password);
        calls.web_login.set(false);
        ui.cancel_prompt();
        curtain.show_page(Page::Clock);

        // A second `Open` takes the old card away as it arrives, not when
        // its own dialog opens: that waits for gnome-software and may be
        // refused, and nothing is left to answer the old card's buttons.
        power.open_restart(60);
        assert!(press(&window, Key::Tab) && confirm.is_focus());
        power.open_arrives();
        assert!(!card.is_visible(), "a superseded card stayed up");
        assert_eq!(power.open_state(), (None, false));
        power.open_restart(60);
        assert!(card.is_visible());
        assert!(cancel.is_focus(), "the new card opens on Cancel");
        // Also with no lock surface to take it from: the next one is clean.
        ui.release_screens();
        power.open_arrives();
        let window = ui.screen(None, None);
        window.present();
        assert!(!parts().0.is_visible(), "a superseded card came back");

        // Lock surfaces gone, the session still locked: the countdown
        // waits, and the card is on the next lock screen at once.
        power.open_restart(2);
        ui.release_screens();
        pump(3500);
        assert_eq!(
            power.open_state(),
            (Some(2), false),
            "the countdown ran with nothing on screen"
        );
        let window = ui.screen(None, None);
        window.present();
        assert!(parts().0.is_visible(), "the card came back");
        assert!(press(&window, Key::Escape));
        assert_eq!(power.open_state().0, None);

        // Unlocked with the card up: the overlay window has the dialog.
        power.open_restart(60);
        assert!(!power.open_state().1);
        ui.release_screens();
        ui.wants_lock.set(false);
        assert!(
            pump_until(Duration::from_secs(3), || power.open_state().1),
            "no dialog after the unlock"
        );
        // Closed just as the session locks, before the dialog has moved:
        // gone at once, since a fade gets no frames behind the lock.
        let animate = |on| {
            crate::motion::set(tuna_shell_control::MotionPolicy::from_gnome(on, false, 1.0));
        };
        animate(true);
        ui.wants_lock.set(true);
        power.cancel_from_lock();
        assert!(!power.open_state().1, "the closed overlay is still fading");
        animate(false);
        ui.wants_lock.set(false);
        power.open_restart(60);
        assert!(power.open_state().1);
        // Locked with the overlay up: back on the lock screen.
        ui.wants_lock.set(true);
        let window = ui.screen(None, None);
        window.present();
        let (card, _, confirm, _) = parts();
        assert!(pump_until(Duration::from_secs(3), || card.is_visible()));
        assert!(!power.open_state().1, "the overlay stayed behind the lock");
        assert!(power.open_state().0.is_some());
        confirm.emit_clicked();
        assert!(!card.is_visible());
        assert_eq!(power.open_state().0, None, "confirmed");

        // Opened before the lock, and not to be had from the lock screen:
        // it isn't shown there, its countdown waits, and it is back after.
        calls.restart.set(false);
        ui.release_screens();
        ui.wants_lock.set(false);
        for action in [crate::power::Action::Restart, crate::power::Action::LogOut] {
            power.open_action(action, 2);
            assert!(power.open_state().1);
            ui.wants_lock.set(true);
            let window = ui.screen(None, None);
            window.present();
            let (card, ..) = parts();
            pump(3500);
            assert!(!card.is_visible(), "{action:?} is on the lock screen");
            assert_eq!(power.open_state(), (Some(2), false), "{action:?} ran out");
            ui.release_screens();
            ui.wants_lock.set(false);
            assert!(
                pump_until(Duration::from_secs(3), || power.open_state().1),
                "{action:?} is gone after the unlock"
            );
            power.cancel_from_lock();
        }

        // The setting is followed while the card is up, and a card it no
        // longer allows can't be confirmed.
        ui.wants_lock.set(true);
        let window = ui.screen(None, None);
        window.present();
        calls.restart.set(true);
        power.open_restart(60);
        let (card, _, confirm, curtain) = parts();
        assert!(card.is_visible());
        calls.restart.set(false);
        confirm.emit_clicked();
        assert!(!card.is_visible(), "the card stayed up");
        assert!(power.open_state().0.is_some(), "a stale card was confirmed");
        calls.restart.set(true);
        power.lock_rule_changed();
        assert!(card.is_visible(), "the setting is back, the card isn't");
        power.cancel_from_lock();

        // Control: without the card the same input lifts the curtain.
        assert_eq!(curtain.active(), Page::Clock);
        click(&window);
        assert_eq!(curtain.active(), Page::Prompt);
        curtain.show_page(Page::Clock);
        wheel_down(&window);
        assert_eq!(curtain.active(), Page::Prompt);
        curtain.show_page(Page::Clock);
        assert!(press(&window, Key::a));
        assert_eq!(curtain.active(), Page::Prompt);
        println!(
            "LOCK-POWER-CARD pass the lock screen's confirmation keeps keys, clicks and the wheel from the prompt; a newer Open takes it away at once; its countdown waits while no lock surface shows it; it moves to the overlay on unlock and back on lock; without restart-enabled it waits for the unlock instead"
        );
    }

    /// Two ends of a private D-Bus connection, with no bus between them.
    fn dbus_pair() -> (gio::DBusConnection, gio::DBusConnection) {
        let end = |socket: std::os::unix::net::UnixStream, guid: Option<&str>| {
            let socket = gio::Socket::from_fd(std::os::fd::OwnedFd::from(socket)).unwrap();
            let flags = match guid {
                Some(_) => gio::DBusConnectionFlags::AUTHENTICATION_SERVER,
                None => gio::DBusConnectionFlags::AUTHENTICATION_CLIENT,
            };
            gio::DBusConnection::new_sync(
                &socket.connection_factory_create_connection(),
                guid,
                flags,
                None,
                gio::Cancellable::NONE,
            )
            .unwrap()
        };
        let (server, client) = std::os::unix::net::UnixStream::pair().unwrap();
        let guid = gio::dbus_generate_guid();
        let server = std::thread::spawn(move || end(server, Some(guid.as_str())));
        let client = end(client, None);
        (server.join().unwrap(), client)
    }

    /// The polkit agent's dialog on the lock screen (#1637), with the
    /// production agent asked over D-Bus and a stand-in helper: only a
    /// parent's approval of more time is asked for there; it is modal,
    /// survives the lock windows being rebuilt, and answering it neither
    /// unlocks nor reaches the prompt; everything else waits for the
    /// unlock. Admitted like the test above.
    #[test]
    fn actual_gtk_polkit_dialog_on_the_lock_screen() {
        use gtk::gdk::Key;
        if std::env::var("TUNA_REQUIRE_LOCK_POLKIT").as_deref() != Ok("1") {
            eprintln!("lock polkit GTK test: needs TUNA_REQUIRE_LOCK_POLKIT=1, skipped");
            return;
        }
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
        let dir = tempfile::tempdir().unwrap();
        let helper = dir.path().join("helper");
        write_executable(
            &helper,
            "#!/bin/sh\nread c\necho \"PAM_PROMPT_ECHO_OFF Password: \"\nread p\n\
             [ \"$p\" = right ] && echo SUCCESS || echo FAILURE\n",
        );
        std::env::set_var("TUNA_POLKIT_HELPER", &helper);
        gtk::init().expect("actual GTK display required");
        crate::motion::set(tuna_shell_control::MotionPolicy::from_gnome(
            false, false, 1.0,
        ));
        let calls = Rc::new(Calls::default());
        let (ui, window) = lock_ui(&calls);
        ui.wants_lock.set(true);
        let app = gtk::Application::new(
            Some("org.tuna.LockPolkitProof"),
            gtk::gio::ApplicationFlags::NON_UNIQUE,
        );
        app.register(gio::Cancellable::NONE).unwrap();
        let power = crate::power::PowerUi::new(&app, Rc::new(|| {}));
        ui.set_power_ui(power.clone());
        let agent = crate::polkit::PolkitAgent::new(&app);
        ui.host_polkit(&agent);

        let (served, bus) = dbus_pair();
        agent.serve(&served).unwrap();
        // polkit's side: each call's outcome, once it is answered.
        type Reply = Rc<RefCell<Option<Result<(), String>>>>;
        let call = |method: &str, args: glib::Variant| -> Reply {
            let reply = Reply::default();
            let answered = reply.clone();
            bus.call(
                None,
                "/org/tuna/PolkitAgent",
                "org.freedesktop.PolicyKit1.AuthenticationAgent",
                method,
                Some(&args),
                None,
                gio::DBusCallFlags::NONE,
                60_000,
                gio::Cancellable::NONE,
                move |result| {
                    let result = result.map(|_| ()).map_err(|e| e.to_string());
                    *answered.borrow_mut() = Some(result);
                },
            );
            reply
        };
        let begin = |action: &str, cookie: &str| {
            let uid = rustix::process::getuid().as_raw();
            let who = std::collections::HashMap::from([("uid".to_owned(), uid.to_variant())]);
            let details = std::collections::HashMap::<String, String>::new();
            call(
                "BeginAuthentication",
                (
                    action,
                    "Proof",
                    "",
                    details,
                    cookie,
                    vec![("unix-user", who)],
                )
                    .to_variant(),
            )
        };
        let extend = |cookie| begin("org.freedesktop.Malcontent.SessionLimits.Extend", cookie);
        let soon = |done: &dyn Fn() -> bool| pump_until(Duration::from_secs(3), done);
        let cancelled = |reply: &Reply| matches!(&*reply.borrow(), Some(Err(e)) if e.contains("Error.Cancelled"));
        let overlay = || {
            gtk::Window::list_toplevels()
                .iter()
                .any(|w| w.has_css_class("tuna-polkit") && w.is_visible())
        };
        // The dialog's card, where it is drawn on a lock screen.
        let card = || {
            let screens = ui.screens.borrow();
            let shades = screens.iter().filter(|s| s.dialog_shade.is_visible());
            shades.filter_map(|s| s.dialog_shade.first_child()).next()
        };
        let password = |card: &gtk::Widget| {
            by_class(card, "prompt-dialog-password-entry")
                .and_downcast::<gtk::PasswordEntry>()
                .unwrap()
        };
        let focused = |window: &gtk::Window, inside: &gtk::Widget| {
            gtk::prelude::GtkWindowExt::focus(window).is_some_and(|f| f.is_ancestor(inside))
        };
        let screen = |i: usize| {
            let screens = ui.screens.borrow();
            let s = &screens[i];
            (s.curtain.clone(), s.entry.clone(), s.input.clone())
        };

        // Locked with the time up: another action waits, unseen.
        agent.set_limited(true);
        agent.set_locked(true);
        let first = begin("org.tuna.proof", "first");
        let second = begin("org.tuna.proof", "second");
        let dropped = begin("org.tuna.proof", "dropped");
        pump_until(Duration::from_millis(300), || false);
        assert!(card().is_none() && !overlay(), "a waiting request showed");
        for reply in [&first, &second, &dropped] {
            assert!(reply.borrow().is_none(), "answered while locked");
        }
        call("CancelAuthentication", ("dropped",).to_variant());
        assert!(soon(&|| cancelled(&dropped)), "a waiting cookie's cancel");

        // The approval shows, over the prompt that is up, and is modal.
        let (curtain, entry, input) = screen(0);
        ui.lift(&curtain, &input, None);
        assert!(entry.has_focus());
        entry.editable().set_text("half");
        let begun = calls.begins.borrow().len();
        let approval = extend("approval");
        assert!(soon(&|| card().is_some()), "no dialog on the lock screen");
        assert!(!overlay());
        let shown = card().unwrap();
        let secret = password(&shown);
        assert!(focused(&window, &shown), "its entry has no focus");
        for key in [Key::a, Key::Return, Key::Tab] {
            assert!(!press(&window, key), "the dialog's own window took {key:?}");
        }
        click(&window);
        wheel_down(&window);
        for _ in 0..8 {
            window.child_focus(gtk::DirectionType::TabForward);
            let focus = gtk::prelude::GtkWindowExt::focus(&window);
            assert!(
                focus.is_none_or(|f| f.is_ancestor(&shown)),
                "Tab left the dialog"
            );
        }
        ui.focus_input(&input);
        assert!(!entry.has_focus(), "the prompt took the dialog's focus");

        // Wrong, then right: polkit has its answer, the prompt has none.
        let label = |class| {
            by_class(&shown, class)
                .filter(|l| l.is_visible())
                .and_downcast::<gtk::Label>()
                .map(|l| l.label().to_string())
        };
        let answer = |secret: &gtk::PasswordEntry, text: &str| {
            assert!(
                soon(&|| {
                    secret.set_text(text);
                    secret.emit_activate();
                    !secret.is_sensitive()
                }),
                "the helper never asked"
            );
        };
        answer(&secret, "wrong");
        assert!(soon(&|| label("prompt-dialog-error-label").is_some()));
        assert!(label("prompt-dialog-error-label")
            .unwrap()
            .starts_with("Sorry"));
        assert!(approval.borrow().is_none());
        assert!(soon(&|| focused(&window, &shown)));

        // The end-session confirmation goes over it, and gives the focus
        // back. The lock screen asks it only for what it offers.
        calls.restart.set(true);
        power.open_restart(60);
        let (confirm_card, cancel) = {
            let screens = ui.screens.borrow();
            (screens[0].card.clone(), screens[0].card_cancel.clone())
        };
        assert!(confirm_card.is_visible(), "no confirmation over the dialog");
        assert!(cancel.is_focus(), "the confirmation opens on Cancel");
        assert!(press(&window, Key::a));
        assert!(press(&window, Key::Escape));
        assert_eq!(power.open_state().0, None);
        assert!(card().is_some(), "Escape went through the confirmation");
        assert!(focused(&window, &shown));

        // Its lock window goes: the dialog is on the next one.
        ui.release_screens();
        assert!(card().is_none() && shown.parent().is_none());
        let window = ui.screen(None, None);
        window.present();
        assert_eq!(card().as_ref(), Some(&shown), "lost with its window");
        assert!(focused(&window, &shown));
        // On two monitors both are shaded and one has the card.
        let other = ui.screen(None, None);
        other.present();
        assert!(ui.screens.borrow().iter().all(Screen::modal));
        let (curtain, _, _) = screen(1);
        click(&other);
        wheel_down(&other);
        assert_eq!(curtain.active(), Page::Clock, "the other monitor's curtain");
        // The monitor with the card is unplugged.
        let at = ui
            .screens
            .borrow()
            .iter()
            .position(|s| shown.is_ancestor(&s.dialog_shade))
            .unwrap();
        let gone = ui.screens.borrow_mut().remove(at);
        gone.window.destroy();
        drop(gone);
        ui.place_dialog();
        assert_eq!(card().as_ref(), Some(&shown), "lost with its monitor");
        let window = ui.screens.borrow()[0].window.clone();
        let (curtain, entry, input) = screen(0);
        assert!(focused(&window, &shown));

        curtain.show_page(Page::Prompt);
        answer(&secret, "right");
        assert!(soon(&|| approval.borrow().is_some()));
        assert_eq!(*approval.borrow(), Some(Ok(())));
        assert!(card().is_none() && !overlay());
        assert!(secret.text().is_empty());
        assert_eq!(calls.unlocks.get(), 0, "answering it unlocked");
        assert!(calls.answers.borrow().is_empty(), "the prompt was answered");
        assert_eq!(calls.begins.borrow().len(), begun);
        assert!(ui.wants_lock.get() && first.borrow().is_none());
        input.refocus();
        assert!(entry.has_focus(), "the prompt can have its focus");

        // Escape cancels the next one and the prompt has the focus back.
        let escaped = extend("escaped");
        assert!(soon(&|| card().is_some()));
        assert!(!entry.has_focus());
        assert!(press(&window, Key::Escape));
        assert!(soon(&|| cancelled(&escaped)));
        assert!(card().is_none());
        assert_eq!(curtain.active(), Page::Prompt, "Escape reached the prompt");
        assert!(entry.has_focus(), "the prompt has its focus back");

        // The parental limit is reached: the shield replaces the prompt.
        let asked = Rc::new(Cell::new(0));
        {
            let asked = asked.clone();
            ui.set_extension_request(Rc::new(move || asked.set(asked.get() + 1)));
        }
        calls.smartcard.set(true);
        ui.render();
        let menu = ui.screens.borrow()[0].auth_menu.button.clone();
        assert!(menu.is_visible());
        entry.editable().set_text("half");
        ui.set_parental_limit(true);
        ui.set_parental_limit(true);
        let shield = |window: &gtk::Window| {
            by_class(window.upcast_ref(), "parental-controls-shield").expect("no shield")
        };
        let shown = shield(&window);
        assert!(soon(&|| shown.is_mapped()), "the shield does not show");
        assert!(!entry.area.is_mapped() && !menu.is_visible());
        assert_eq!(entry.editable().text(), "", "typed text stayed");
        for (class, text) in [
            (
                "parental-controls-shield-title",
                "Screen Time Limit Reached",
            ),
            (
                "parental-controls-shield-description",
                "Daily limit for screen time on this device has been reached. Resume tomorrow.",
            ),
        ] {
            let label = by_class(&shown, class).and_downcast::<gtk::Label>();
            assert_eq!(label.unwrap().label(), text);
        }
        let ignore = button_labelled(&shown, "Ignore").unwrap();
        let answered = calls.answers.borrow().len();
        // What a typed password and Return do: nothing.
        let type_password = |window: &gtk::Window| {
            for key in [Key::s, Key::Return] {
                press(window, key);
            }
            entry.editable().emit_by_name::<()>("activate", &[]);
            if let Some(focus) = gtk::prelude::GtkWindowExt::focus(window) {
                focus.activate();
            }
        };
        assert!(!ignore.is_focus(), "Ignore took the focus by itself");
        type_password(&window);
        assert_eq!((asked.get(), calls.unlocks.get()), (0, 0));
        assert_eq!(calls.answers.borrow().len(), answered);
        assert!(entry.editable().text().is_empty());
        window.child_focus(gtk::DirectionType::TabForward);
        assert!(ignore.is_focus(), "Tab does not reach Ignore");
        for key in [Key::Return, Key::space] {
            assert!(!press(&window, key), "the window took Ignore's {key:?}");
        }
        ignore.activate();
        assert!(soon(&|| asked.get() == 1), "Ignore asked for nothing");

        // The controls around the shield keep their Return; with the focus
        // on the shield itself, or nowhere, it presses nothing.
        let (toggle, rows, other_user) = {
            let screens = ui.screens.borrow();
            let s = &screens[0];
            (
                s.power_toggle.clone(),
                s.power_rows.clone(),
                s.other_user.clone(),
            )
        };
        toggle.set_visible(true);
        toggle.set_active(true);
        other_user.set_visible(true);
        let row = rows
            .first_child()
            .and_then(|list| list.first_child())
            .expect("no power rows");
        let enters = [Key::Return, Key::KP_Enter, Key::ISO_Enter];
        for (name, control) in [
            ("Power", toggle.upcast_ref::<gtk::Widget>()),
            ("Suspend", &row),
            ("the switch-user button", other_user.upcast_ref()),
        ] {
            assert!(control.grab_focus(), "{name} takes no focus");
            for key in enters {
                assert!(!press(&window, key), "the window took {name}'s {key:?}");
            }
            assert!(control.is_focus(), "{name} lost the focus");
        }
        // Nor does the verification running underneath take their focus.
        let running = calls
            .begins
            .borrow()
            .iter()
            .rev()
            .find_map(|(service, id)| (*service == AuthService::Password).then_some(*id));
        ui.auth_event(
            running.expect("no verification"),
            AuthService::Password,
            &AuthEvent::Query {
                sequence: 0,
                question: "Password:".into(),
                secret: true,
            },
        );
        assert!(ui.auth.borrow().view().sensitive, "the question is up");
        assert!(other_user.is_focus(), "the question took the focus");
        toggle.set_active(false);
        toggle.set_visible(false);
        other_user.set_visible(false);
        assert!(shown.grab_focus() && shown.is_focus());
        for key in enters {
            assert!(press(&window, key), "{key:?} went through the shield");
        }
        gtk::prelude::GtkWindowExt::set_focus(&window, gtk::Widget::NONE);
        for key in enters {
            assert!(press(&window, key), "{key:?} without a focus was kept");
        }
        assert_eq!(asked.get(), 1);

        // The approval opens over the shield and leaves it usable, without
        // the focus going to Ignore by itself.
        let over = extend("over-the-shield");
        assert!(soon(&|| card().is_some()));
        assert!(focused(&window, &card().unwrap()));
        assert!(shown.is_mapped());
        assert!(press(&window, Key::Escape));
        assert!(soon(&|| cancelled(&over)));
        pump_until(Duration::from_millis(300), || false);
        assert!(shown.is_mapped() && !ignore.is_focus());
        type_password(&window);
        assert_eq!(asked.get(), 1);
        window.child_focus(gtk::DirectionType::TabForward);
        assert!(ignore.is_focus());

        // A monitor plugged in meanwhile shows it too.
        let other = ui.screen(None, None);
        other.present();
        assert!(shield(&other).get_visible());
        drop(ui.screens.borrow_mut().pop());
        other.destroy();

        // Escape goes back to the clock, and the key that lifts the curtain
        // again is not kept.
        assert!(press(&window, Key::Escape));
        assert_eq!(curtain.active(), Page::Clock);
        assert!(soon(&|| !curtain.prompt_shown()));
        assert!(press(&window, Key::s));
        assert_eq!(curtain.active(), Page::Prompt);
        assert!(shown.is_visible() && entry.editable().text().is_empty());
        assert!(!ignore.is_focus());

        // A release behind the clock takes the shield away as well.
        assert!(press(&window, Key::Escape));
        assert!(soon(&|| !curtain.prompt_shown()));
        ui.set_parental_limit(false);
        assert!(!shown.get_visible() && entry.area.get_visible());
        ui.set_parental_limit(true);
        assert!(shown.get_visible());
        assert!(press(&window, Key::Return));
        assert!(shown.is_visible());

        // The release gives a clean prompt back, still locked; under a
        // dialog without the focus.
        ui.set_parental_limit(false);
        assert!(!shown.is_visible() && menu.is_visible());
        assert!(entry.has_focus() && entry.current().is_sensitive());
        assert!(entry.editable().text().is_empty());
        assert!(ui.wants_lock.get());
        ui.set_parental_limit(true);
        let over = extend("released-under-it");
        assert!(soon(&|| card().is_some()));
        ui.set_parental_limit(false);
        assert!(focused(&window, &card().unwrap()));
        assert!(press(&window, Key::Escape));
        assert!(soon(&|| cancelled(&over)));
        assert!(entry.has_focus());
        assert_eq!((asked.get(), calls.unlocks.get()), (1, 0));

        // The unlock cancels one still open; what waited is asked for in
        // turn, on the overlay.
        let unanswered = extend("unanswered");
        assert!(soon(&|| card().is_some()));
        ui.release_screens();
        ui.wants_lock.set(false);
        agent.set_locked(false);
        assert!(soon(&|| cancelled(&unanswered)));
        assert!(soon(&overlay), "what waited is not shown");
        // Locked again over it: hidden, still waiting, still first.
        ui.wants_lock.set(true);
        ui.screen(None, None).present();
        agent.set_locked(true);
        assert!(!overlay() && card().is_none());
        pump_until(Duration::from_millis(200), || false);
        assert!(first.borrow().is_none() && second.borrow().is_none());
        ui.release_screens();
        ui.wants_lock.set(false);
        agent.set_locked(false);
        assert!(soon(&overlay));
        answer(&secret, "right");
        assert!(soon(&|| first.borrow().is_some()));
        assert_eq!(*first.borrow(), Some(Ok(())));
        assert!(second.borrow().is_none());
        assert!(soon(&overlay), "the second one's turn");
        call("CancelAuthentication", ("second",).to_variant());
        assert!(soon(&|| cancelled(&second)));
        assert!(soon(&|| !overlay()));
        println!(
            "LOCK-POLKIT pass only a parent's approval of more time is asked for on the lock screen, modally and without unlocking or answering the prompt; it survives its lock window; other requests wait for the unlock, oldest first; at the parental limit a shield replaces the prompt, takes no password, asks for more time by its Ignore alone and goes with the limit"
        );
    }

    /// #1122: a settled lock screen asks its frame clock for nothing, so
    /// the session owes it no frame callbacks while it sits (blanked or
    /// not), and the clock and prompt still sit a third of the way down.
    #[test]
    #[ignore = "requires owned Xvfb/private D-Bus and explicit lock idle-frames admission"]
    fn actual_gtk_settled_lock_screen_requests_no_frames() {
        assert_eq!(
            std::env::var("TUNA_REQUIRE_LOCK_IDLE_FRAMES").as_deref(),
            Ok("1")
        );
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
        gtk::init().expect("actual GTK display required");
        let calls = Rc::new(Calls::default());
        let app = gtk::Application::new(None::<&str>, gtk::gio::ApplicationFlags::NON_UNIQUE);
        let ui = LockUi::new(
            &app,
            port(&calls),
            Box::new(|| logic::ClockFormat::TwentyFourHour),
        );
        ui.sync_connection_generation(Some(0));
        let window = ui.screen(None, None);
        window.set_default_size(1280, 800);
        window.present();
        assert!(pump_until(Duration::from_secs(5), || window.is_mapped()
            && window.height() > 0));
        // Whatever the first frames ease settles well within this.
        pump_until(Duration::from_secs(2), || false);
        let (clock_top, prompt_top) = logic::lock_offsets(window.height());
        let clock_box = by_class(window.upcast_ref(), "unlock-dialog-clock").unwrap();
        // The page the curtain places is the prompt's scroller.
        let prompt = by_class(window.upcast_ref(), "login-dialog-prompt-layout")
            .and_then(|prompt| prompt.ancestor(gtk::ScrolledWindow::static_type()))
            .unwrap();
        // Not the unallocated window's: the placement followed the layout.
        assert_ne!(clock_top, logic::lock_offsets(0).0);
        assert_eq!(clock_box.margin_top(), clock_top);
        assert_eq!(prompt.margin_top(), prompt_top);

        let clock = window
            .frame_clock()
            .expect("a realized window has a frame clock");
        let frames = Rc::new(Cell::new(0u32));
        let counter = {
            let frames = frames.clone();
            clock.connect_after_paint(move |_| frames.set(frames.get() + 1))
        };
        pump_until(Duration::from_millis(1500), || false);
        assert_eq!(frames.get(), 0, "a settled lock screen runs no frames");
        // The counter sees a frame the window does ask for.
        window.queue_draw();
        assert!(pump_until(Duration::from_secs(2), || frames.get() > 0));
        pump_until(Duration::from_millis(500), || false);
        let drawn = frames.get();
        pump_until(Duration::from_millis(1000), || false);
        assert_eq!(frames.get(), drawn, "and stops again after it");
        clock.disconnect(counter);
        println!(
            "LOCK-IDLE-FRAMES pass a settled lock screen runs no frame clock; clock and prompt at GNOME's offsets"
        );
    }
}

#[cfg(test)]
mod lock_retry_tests {
    use super::lock_retry_delay;
    use std::time::Duration;

    #[test]
    fn refused_locks_are_retried_with_a_bounded_backoff() {
        let delays: Vec<_> = (0..8).map(lock_retry_delay).collect();
        assert_eq!(
            delays,
            [100, 200, 400, 800, 1600, 3200, 5000, 5000].map(Duration::from_millis)
        );
        assert_eq!(lock_retry_delay(u32::MAX), Duration::from_secs(5));
    }

    /// The prompt entry's start inset lives on its text, never on the
    /// entry's padding. GTK leaves an entry's start padding out of the
    /// AT-SPI extents it reports for the entry's icons, so a padded entry
    /// announced the peek icon 17px left of where it is drawn: a click at
    /// the reported centre landed in the text and never revealed the
    /// password (V-LOCKDOWN-SHOW-PASSWORD on the installed image, and the
    /// nested G-LOCKDOWN-SHOW-PASSWORD that clicks the same extents).
    #[test]
    fn prompt_entry_keeps_icon_extents_true_by_insetting_the_text() {
        let css = include_str!("style.css");
        let rule = |selector: &str| {
            let start = css
                .find(&format!("{selector} {{"))
                .unwrap_or_else(|| panic!("no rule for {selector}"));
            let body = &css[start..];
            body[..body.find('}').expect("rule closes")].to_owned()
        };
        let entry = rule("window.tuna-lock entry.login-dialog-prompt-entry");
        assert!(
            entry.contains("padding: 0 46px 0 0;"),
            "the entry must have no start padding: {entry}"
        );
        assert!(
            rule("window.tuna-lock entry.login-dialog-prompt-entry > text")
                .contains("margin-left: 17px;"),
            "the text carries GNOME's 17px start inset"
        );
        for selector in [
            "window.tuna-lock entry.login-dialog-prompt-entry:focus-within",
            "window.tuna-lock entry.login-dialog-prompt-entry image",
        ] {
            let body = rule(selector);
            assert!(
                !body.contains("padding"),
                "{selector} must not pad the entry"
            );
        }
    }
}

#[cfg(test)]
mod lock_power_tests {
    use super::{card_key, CardKey};

    #[test]
    fn an_open_card_keeps_every_key_from_the_prompt() {
        use super::gtk::gdk::Key;
        assert_eq!(card_key(Key::Escape), CardKey::Cancel);
        for key in [Key::Return, Key::KP_Enter, Key::space] {
            assert_eq!(card_key(key), CardKey::Press);
        }
        for key in [Key::Tab, Key::ISO_Left_Tab, Key::Left, Key::Right] {
            assert_eq!(card_key(key), CardKey::OtherButton);
        }
        for key in [Key::a, Key::BackSpace, Key::Shift_L, Key::F4] {
            assert_eq!(card_key(key), CardKey::Ignore);
        }
    }

    #[test]
    fn power_rows_and_card_are_styled_for_the_lock_curtain() {
        let css = include_str!("style.css");
        for selector in [
            "window.tuna-lock .unlock-power-rows",
            "window.tuna-lock .unlock-power-shade",
            "window.tuna-lock .unlock-power-card",
        ] {
            assert!(
                css.contains(&format!("{selector} {{")),
                "no rule: {selector}"
            );
        }
    }

    #[test]
    fn lock_power_actions_hidden_unless_key_on_and_allowed() {
        use crate::power::{lock_power_actions_visible as visible, Action};
        let both = [Action::Restart, Action::PowerOff];
        assert!(!visible(false, &both, true));
        assert!(visible(true, &both, true));
        assert!(!visible(true, &both, false));
        // Suspend alone keeps the Power toggle, whatever the key and policy.
        assert!(visible(false, &[Action::Suspend], false));
        assert!(!visible(true, &[Action::LogOut], true));
    }
}
