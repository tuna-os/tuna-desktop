//! Power menu and end-session dialog (GNOME 51 shape, #62, #589).
//!
//! The quick-settings power button opens an in-panel menu: Suspend,
//! Restart…, Power Off…, Log Out… and, on a hardware session, Switch
//! User… (`user_switch.rs`, which owns that row's rule and activation).
//! As GNOME Shell 51's `systemActions.js`, each of the other rows asks
//! the session manager on the session bus
//! (`org.gnome.SessionManager`: the compositor's `session_manager`, or
//! gnome-session where it runs): `Suspend()`, `Reboot()`, `Shutdown()`
//! and `Logout(0)`. The manager suspends at once; for the rest it checks
//! `disable-log-out`, `logout-prompt` and its logout inhibitors and opens
//! the dialog below, and it carries the confirmed end of the session out
//! itself (logind's `PowerOff`/`Reboot`, or the session leader's exit).
//!
//! The dialog is GNOME Shell 51's `org.gnome.SessionManager.EndSessionDialog`
//! on the shell's bus connection (endSessionDialog.js): a dimmed
//! full-screen layer with the 60-second countdown (shown in steps of ten
//! until the last ten seconds), the applications whose logout inhibitors
//! the manager passed ("Some applications are busy or have unsaved
//! work"), for Restart and Power Off the other users' logind sessions
//! ("Other users are logged in", greeter, closing and this session left
//! out), Cancel, and the action. Log Out names the user by their
//! AccountsService real name. When gnome-software has an offline update
//! prepared or scheduled, Restart and Power Off offer "Install pending
//! software updates" (a scheduled one turns Restart into "Restart &
//! Install Updates"), and with the battery discharging below 30 % the
//! dialog warns to plug in first. Holding Alt on Restart shows "Boot
//! Options" where logind can reboot into the boot loader menu. The
//! manager opens it for the menu and
//! for gnome-settings-daemon's power, logout, reboot and shutdown keys.
//! As in GNOME, Cancel emits `Canceled` then `Closed`, a confirmation or
//! the countdown's end emits `ConfirmedShutdown`, `ConfirmedReboot` or
//! `ConfirmedLogout`, and `Close` emits `Closed`; the shell itself never
//! ends the session.
//!
//! In the nested preview (`TUNA_SESSION_KIND=nested`) logind's session
//! is the host's: only Log Out is offered. It goes through the session
//! manager when that is this compositor's (the compositor's manager ends
//! only itself there); inside a host desktop whose session manager owns
//! the name, the dialog opens locally and Log Out ends this compositor,
//! never the host session.
//!
//! The rules and D-Bus calls that need no toolkit are in `end_session.rs`,
//! which Runa Tuna uses too.
//!
//! Before sleep, logind's `PrepareForSleep(true)` locks the screen, so
//! the session resumes locked from any suspend (menu, lid, idle).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

pub use crate::end_session::*;

/// GNOME's end-session countdown.
pub const COUNTDOWN_S: u32 = 60;

/// The session manager the menu asks (systemActions.js `_session`).
const SESSION_MANAGER: &str = "org.gnome.SessionManager";
const SESSION_MANAGER_PATH: &str = "/org/gnome/SessionManager";
const INHIBITOR_IFACE: &str = "org.gnome.SessionManager.Inhibitor";
/// `GnomeSession.InhibitFlags.LOGOUT`.
const INHIBIT_LOGOUT: u32 = 1;
/// GNOME's application section title (endSessionDialog.js).
pub const BUSY_APPLICATIONS: &str = "Some applications are busy or have unsaved work";
/// Whether the power menu itself shows under a lockdown policy: any
/// visible row keeps it (GNOME 51 `status/system.js` ShutdownItem
/// `_sync`), so a nested session (whose only row is Log Out) shows no
/// menu while `disable-log-out` denies, and hardware keeps Suspend.
pub fn power_menu_visible_for(actions: &[Action], logout_allowed: bool) -> bool {
    actions
        .iter()
        .any(|action| action_allowed(*action, logout_allowed))
}

/// Whether a pending end-session dialog must die under the live policy:
/// a Log Out, Restart or Power Off countdown open when `disable-log-out`
/// engages (gnome-session refuses to leave the Running phase then).
/// An idle dialog never cancels.
pub fn should_cancel_pending(pending: Option<Action>, logout_allowed: bool) -> bool {
    matches!(pending, Some(action) if !action_allowed(action, logout_allowed))
}

/// What the end-session confirmation shows when it is drawn inside the
/// lock surface instead of on the overlay layer (the compositor draws
/// only lock surfaces while locked, so an overlay dialog is invisible).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockCard {
    pub action: Action,
    pub title: String,
    pub body: String,
    pub confirm: String,
}

/// Where the open end-session dialog can be seen now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogPlace {
    /// Unlocked: its own overlay window.
    Overlay,
    /// Locked: the card on the lock surfaces.
    LockScreen,
    /// Locked with no lock surface (the only monitor is unplugged, or a
    /// refused lock is being asked for again), or asking for what the lock
    /// screen doesn't offer ([`lock_card_allowed`]): nowhere, so its
    /// countdown waits rather than ending the session unseen.
    Nowhere,
}

/// The lock screen's end of the confirmation: `Some(card)` shows or
/// updates it, `None` takes it away. Returns where the dialog is seen.
pub type LockCardHost = Rc<dyn Fn(Option<LockCard>) -> DialogPlace>;

/// Whether this shell runs inside another desktop.
pub fn is_nested() -> bool {
    std::env::var("TUNA_SESSION_KIND").map_or(true, |kind| kind != "hardware")
}

/// The session manager method a menu row calls and its arguments
/// (systemActions.js `activateSuspend`, `activateRestart`,
/// `activatePowerOff`, `activateLogout`).
pub fn manager_call(action: Action) -> (&'static str, Option<glib::Variant>) {
    match action {
        Action::Suspend => ("Suspend", None),
        Action::Restart => ("Reboot", None),
        Action::PowerOff => ("Shutdown", None),
        Action::LogOut => ("Logout", Some((0u32,).to_variant())),
    }
}

/// Ask the session manager for `action`. `Shutdown` and `Reboot` answer
/// once the dialog is confirmed or cancelled, so the call never times
/// out; a cancelled request is quiet (`logErrorUnlessCancelled`).
fn call_manager(bus: &gio::DBusConnection, action: Action) {
    let (method, args) = manager_call(action);
    eprintln!("tuna-shell-gtk: power menu: {method} via {SESSION_MANAGER}");
    bus.call(
        Some(SESSION_MANAGER),
        SESSION_MANAGER_PATH,
        SESSION_MANAGER,
        method,
        args.as_ref(),
        None,
        gio::DBusCallFlags::NONE,
        i32::MAX,
        None::<&gio::Cancellable>,
        move |reply| match reply {
            Ok(_) => {}
            Err(e) if e.matches(gio::IOErrorEnum::Cancelled) => {
                eprintln!("tuna-shell-gtk: power menu: {method} cancelled");
            }
            Err(e) => eprintln!("tuna-shell-gtk: power menu: {method} failed: {e}"),
        },
    );
}

/// Whether the session manager on `bus` is this shell's compositor
/// (the parent process), whose manager ends only itself in a nested
/// preview; a host desktop's would end the host session.
async fn manager_is_compositors(bus: &gio::DBusConnection) -> bool {
    let call = |method: &'static str, arg: String| {
        bus.call_future(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            method,
            Some(&(arg,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            5000,
        )
    };
    let Ok(owner) = call("GetNameOwner", SESSION_MANAGER.to_owned()).await else {
        return false;
    };
    let Some(owner) = owner.child_value(0).get::<String>() else {
        return false;
    };
    let Ok(pid) = call("GetConnectionUnixProcessID", owner).await else {
        return false;
    };
    pid.child_value(0).get::<u32>() == Some(std::os::unix::process::parent_id())
}

/// End the supervising compositor, this process's parent, which shuts
/// down cleanly on SIGTERM. An adoptive parent is never signalled.
fn end_compositor() {
    let parent = std::os::unix::process::parent_id();
    let comm = std::fs::read_to_string(format!("/proc/{parent}/comm")).unwrap_or_default();
    if parent > 1 && is_compositor_comm(&comm) {
        unsafe {
            libc::kill(parent as libc::pid_t, libc::SIGTERM);
        }
    } else {
        eprintln!("tuna-shell-gtk: parent {parent} is not the compositor; Log Out not sent");
    }
}

/// Whether a `/proc/<pid>/comm` value names the compositor. The kernel
/// keeps the first 15 bytes of the executable name, which is all of
/// `tuna-compositor`.
fn is_compositor_comm(comm: &str) -> bool {
    comm.trim_end() == "tuna-compositor"
}

/// The nested preview's own Log Out, when the session manager on its bus
/// is a host desktop's: end this compositor, never the host session.
/// Nothing else is offered there.
fn perform_local(action: Action) {
    if action == Action::LogOut {
        end_compositor();
    }
}

/// One inhibitor the manager passed `Open`, as endSessionDialog.js
/// `_onInhibitorLoaded` lists it: an installed application (its app id
/// names a desktop file) holding a logout inhibitor, with its reason.
/// Services and other flags are left out.
async fn inhibiting_app(
    bus: &gio::DBusConnection,
    path: &str,
) -> Option<(tuna_shell_host::apps::AppEntry, String)> {
    let get = |method: &'static str| {
        bus.call_future(
            Some(SESSION_MANAGER),
            path,
            INHIBITOR_IFACE,
            method,
            None,
            None,
            gio::DBusCallFlags::NONE,
            5000,
        )
    };
    let app_id = get("GetAppId").await.ok()?.child_value(0).get::<String>()?;
    let app = crate::notify::desktop_app(app_id.trim_end_matches(".desktop"))?;
    let flags = get("GetFlags").await.ok()?.child_value(0).get::<u32>()?;
    if flags & INHIBIT_LOGOUT == 0 {
        return None;
    }
    let reason = get("GetReason")
        .await
        .ok()?
        .child_value(0)
        .get::<String>()?;
    Some((app, reason))
}

/// The power surfaces: the menu rows for quick settings, the dialog.
pub struct PowerUi {
    nested: bool,
    dialog: gtk::ApplicationWindow,
    /// The modal fade in and out (`ModalDialog`, 100 ms).
    fade: crate::transient::ModalFade,
    title: gtk::Label,
    body: gtk::Label,
    confirm: gtk::Button,
    /// Restart's Alt alternative, "Boot Options" (`_rebootButtonAlt`).
    boot_options: gtk::Button,
    /// "Install pending software updates" (`_checkBox`).
    updates_check: gtk::CheckButton,
    /// `_batteryWarning`.
    battery_warning: gtk::Label,
    /// "Some applications are busy or have unsaved work" and its list.
    applications: gtk::Box,
    application_list: gtk::Box,
    /// "Other users are logged in" and its list (`_sessionSection`).
    sessions: gtk::Box,
    session_list: gtk::Box,
    /// The lock screen's confirmation card, once it registers.
    lock_card: RefCell<Option<LockCardHost>>,
    /// Where the open dialog was last drawn; `None` while closed.
    drawn_on: Cell<Option<DialogPlace>>,
    /// The open dialog's content.
    content: Cell<Content>,
    /// The user's AccountsService real name, once loaded.
    real_name: RefCell<Option<String>>,
    /// The accounts the open dialog names, followed while it is open.
    accounts: RefCell<Vec<Rc<FollowedAccount>>>,
    /// logind can reboot into the boot loader menu (`_canRebootToBootLoaderMenu`).
    can_boot_menu: Cell<bool>,
    /// Alt swaps Restart for Boot Options (`_altCapture.enabled`).
    alt_capture: Cell<bool>,
    /// Inhibitors still listed or loading (`_applications.length`).
    inhibitors: Cell<usize>,
    pending: Cell<Option<Action>>,
    /// A confirmed dialog whose service call has not yet completed.
    /// Close still owes its waiting manager a Closed signal.
    confirming: Cell<bool>,
    /// The open dialog is the nested preview's own (no manager waits on
    /// its answer; it acts itself).
    local: Cell<bool>,
    /// Invalidates asynchronous loads and confirmations when a request
    /// is replaced, canceled or closed.
    serial: Cell<u64>,
    total: Cell<u32>,
    left: Cell<u32>,
    timer: RefCell<Option<glib::SourceId>>,
    /// The session bus, where the dialog's D-Bus signals go.
    bus: RefCell<Option<gio::DBusConnection>>,
    /// The system bus: logind, AccountsService.
    system: RefCell<Option<gio::DBusConnection>>,
    /// UPower's DisplayDevice (`_powerProxy`).
    upower: RefCell<Option<gio::DBusProxy>>,
}

impl PowerUi {
    /// Build the dialog; `lock` locks the session (before sleep).
    pub fn new(app: &gtk::Application, lock: Rc<dyn Fn()>) -> Rc<Self> {
        let nested = is_nested();
        let dialog = gtk::ApplicationWindow::new(app);
        dialog.add_css_class("tuna-end-session");
        dialog.init_layer_shell();
        dialog.set_layer(Layer::Overlay);
        dialog.set_namespace(Some(tuna_shell_control::END_SESSION_NAMESPACE));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            dialog.set_anchor(edge, true);
        }
        // Cover the top bar too: a modal dims the whole screen.
        dialog.set_exclusive_zone(-1);
        dialog.set_keyboard_mode(KeyboardMode::Exclusive);
        dialog.set_title(Some("End Session"));
        // GNOME's ModalDialog (.modal-dialog.end-session-dialog): a 24em
        // card, the title and countdown centered, two 43px buttons.
        let card = gtk::Box::new(gtk::Orientation::Vertical, 18);
        card.add_css_class("modal-dialog");
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        card.set_size_request(400, -1);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
        content.add_css_class("modal-dialog-content-box");
        let title = gtk::Label::new(None);
        title.add_css_class("message-dialog-title");
        let body = gtk::Label::new(None);
        body.add_css_class("message-dialog-description");
        body.set_wrap(true);
        body.set_max_width_chars(1);
        body.set_hexpand(true);
        body.set_justify(gtk::Justification::Center);
        content.append(&title);
        content.append(&body);
        // GNOME's ModalDialog is a dialog to assistive technology: named by
        // the title, described by the countdown.
        card.set_accessible_role(gtk::AccessibleRole::Dialog);
        card.update_relation(&[
            gtk::accessible::Relation::LabelledBy(&[title.upcast_ref()]),
            gtk::accessible::Relation::DescribedBy(&[body.upcast_ref()]),
        ]);
        // MessageDialogContent's check box and battery warning.
        let updates_check = gtk::CheckButton::with_label(INSTALL_UPDATES);
        updates_check.set_halign(gtk::Align::Center);
        updates_check.set_visible(false);
        crate::ibus_property_menu::expose_toggle_action(&updates_check);
        let battery_warning = gtk::Label::new(Some(LOW_BATTERY_WARNING));
        battery_warning.add_css_class("end-session-dialog-battery-warning");
        battery_warning.set_wrap(true);
        battery_warning.set_max_width_chars(1);
        battery_warning.set_hexpand(true);
        battery_warning.set_justify(gtk::Justification::Center);
        battery_warning.set_visible(false);
        content.append(&updates_check);
        content.append(&battery_warning);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        buttons.add_css_class("modal-dialog-button-box");
        buttons.set_homogeneous(true);
        let cancel = gtk::Button::with_label("Cancel");
        cancel.add_css_class("modal-dialog-button");
        let confirm = gtk::Button::with_label("");
        confirm.add_css_class("modal-dialog-button");
        let boot_options = gtk::Button::with_label(BOOT_OPTIONS);
        boot_options.add_css_class("modal-dialog-button");
        boot_options.set_visible(false);
        buttons.append(&cancel);
        buttons.append(&confirm);
        buttons.append(&boot_options);
        // endSessionDialog.js `_applicationSection` and `_sessionSection`:
        // Dialog.ListSections under the message, shown while listing.
        let (applications, application_list) = list_section(BUSY_APPLICATIONS);
        let (sessions, session_list) = list_section(OTHER_USERS);
        card.append(&content);
        card.append(&applications);
        card.append(&sessions);
        card.append(&buttons);
        dialog.set_child(Some(&card));

        let ui = Rc::new(Self {
            fade: crate::transient::ModalFade::new(&dialog),
            nested,
            dialog,
            title,
            body,
            confirm,
            boot_options,
            updates_check,
            battery_warning,
            applications,
            application_list,
            sessions,
            session_list,
            lock_card: RefCell::new(None),
            drawn_on: Cell::new(None),
            content: Cell::new(Content {
                action: Action::LogOut,
                update_restart: false,
                updates: None,
            }),
            real_name: RefCell::new(None),
            accounts: RefCell::new(Vec::new()),
            can_boot_menu: Cell::new(false),
            alt_capture: Cell::new(false),
            inhibitors: Cell::new(0),
            pending: Cell::new(None),
            confirming: Cell::new(false),
            local: Cell::new(false),
            serial: Cell::new(0),
            total: Cell::new(0),
            left: Cell::new(0),
            timer: RefCell::new(None),
            bus: RefCell::new(None),
            system: RefCell::new(None),
            upower: RefCell::new(None),
        });
        {
            let me = ui.clone();
            cancel.connect_clicked(move |_| me.cancel());
        }
        {
            let me = ui.clone();
            ui.confirm.connect_clicked(move |_| me.run_pending(false));
        }
        {
            let me = ui.clone();
            ui.boot_options
                .connect_clicked(move |_| me.run_pending(true));
        }
        {
            // The check box re-syncs the title and warning (`clicked`).
            let me = ui.clone();
            ui.updates_check.connect_toggled(move |_| me.sync());
        }
        {
            // Escape cancels, as in GNOME; Alt swaps Restart for Boot
            // Options while held (`_onKeyCaptured`).
            let keys = gtk::EventControllerKey::new();
            keys.set_propagation_phase(gtk::PropagationPhase::Capture);
            let me = ui.clone();
            keys.connect_key_pressed(move |_, key, _, _| {
                if key == gtk::gdk::Key::Escape {
                    me.cancel();
                    return glib::Propagation::Stop;
                }
                me.alt_held(key, true);
                glib::Propagation::Proceed
            });
            let me = ui.clone();
            keys.connect_key_released(move |_, key, _, _| me.alt_held(key, false));
            ui.dialog.add_controller(keys);
        }
        // System bus: the before-sleep lock, the boot loader menu check
        // (`_getCanRebootToBootLoaderMenu`) and UPower's display device.
        let weak = Rc::downgrade(&ui);
        gio::bus_get(
            gio::BusType::System,
            None::<&gio::Cancellable>,
            move |conn| {
                let Ok(conn) = conn else {
                    return;
                };
                if let Some(me) = weak.upgrade() {
                    *me.system.borrow_mut() = Some(conn.clone());
                    me.watch_battery(&conn);
                    let (me, conn) = (me.clone(), conn.clone());
                    glib::spawn_future_local(async move {
                        me.can_boot_menu
                            .set(can_reboot_to_boot_loader_menu(&conn).await);
                    });
                }
                let sub = conn.subscribe_to_signal(
                    Some(LOGIND),
                    Some(MANAGER_IFACE),
                    Some("PrepareForSleep"),
                    Some(MANAGER_PATH),
                    None,
                    gio::DBusSignalFlags::NONE,
                    move |signal| {
                        let going = signal
                            .parameters
                            .try_child_value(0)
                            .and_then(|v| v.get::<bool>())
                            .unwrap_or(false);
                        if going {
                            lock();
                        }
                    },
                );
                // Held for the session, with the subscription.
                std::mem::forget(sub);
                std::mem::forget(conn);
            },
        );
        // Administrative lockdown (#357 follow-up): a pending Log Out,
        // Restart or Power Off dialog dies when `disable-log-out`
        // engages, so an already-open countdown can never end the
        // session after the flip.
        if let Some(lockdown) = crate::lockdown::settings() {
            let weak = Rc::downgrade(&ui);
            lockdown.connect_changed(None, move |_, _| {
                if let Some(me) = weak.upgrade() {
                    me.apply_lockdown(crate::lockdown::read().entry_visibility().log_out);
                }
            });
            // Keep the settings object (and its signal) alive.
            std::mem::forget(lockdown);
        }
        serve_end_session_dialog(&ui);
        ui
    }

    /// Menu rows for this session, wired to their actions. Each row
    /// calls `close_menu` first (the quick-settings popover goes away).
    /// The actions the power menu offers here.
    pub fn actions(&self) -> &'static [Action] {
        menu_actions(self.nested)
    }

    /// Whether the menu carries Switch User… (`user_switch.rs`): a
    /// hardware session's only; a nested preview's logind seat is the
    /// host's, so switching there would leave the host desktop.
    pub fn offers_switch_user(&self) -> bool {
        !self.nested
    }

    /// Run a menu choice through the session manager, as GNOME Shell
    /// 51's `systemActions.js`: Suspend at once, the rest through the
    /// manager's end-session dialog. A Log Out, Restart or Power Off
    /// while `disable-log-out` denies is refused (the action is not
    /// available), live per activation.
    pub fn activate(self: &Rc<Self>, action: Action) {
        if !action_allowed(action, crate::lockdown::read().entry_visibility().log_out) {
            eprintln!("tuna-shell-gtk: {action:?} refused by administrator policy");
            return;
        }
        let Some(bus) = self.bus.borrow().clone() else {
            eprintln!("tuna-shell-gtk: no session bus for {action:?}");
            return;
        };
        if !self.nested {
            call_manager(&bus, action);
            return;
        }
        let me = self.clone();
        glib::spawn_future_local(async move {
            if manager_is_compositors(&bus).await {
                call_manager(&bus, action);
            } else {
                eprintln!(
                    "tuna-shell-gtk: power menu: the session manager is not this compositor's; {action:?} stays local"
                );
                let content = Content {
                    action,
                    update_restart: false,
                    updates: None,
                };
                me.ask_for(content, COUNTDOWN_S, Vec::new(), true);
            }
        });
    }

    /// Open the dialog for `content` with a fresh countdown of `seconds`
    /// (`Open`'s `seconds_to_stay_open`), listing the applications behind
    /// `inhibitors` and, for Restart and Power Off, the other users'
    /// sessions; `local` when the nested preview opens it itself.
    /// A Log Out, Restart or Power Off request while `disable-log-out`
    /// denies never opens (live read per open, so no stale path can
    /// bypass it). Whether it opened.
    fn ask_for(
        self: &Rc<Self>,
        content: Content,
        seconds: u32,
        inhibitors: Vec<String>,
        local: bool,
    ) -> bool {
        let action = content.action;
        if !action_allowed(action, crate::lockdown::read().entry_visibility().log_out) {
            return false;
        }
        self.stop_updates();
        let serial = self.serial.get() + 1;
        self.serial.set(serial);
        self.confirming.set(false);
        self.pending.set(Some(action));
        self.content.set(content);
        self.local.set(local);
        self.total.set(seconds);
        self.left.set(seconds);
        // `OpenAsync`: the check box shows with an update pending and
        // starts checked unless the battery is low.
        self.updates_check.set_visible(content.checkbox_visible());
        self.updates_check
            .set_active(content.checkbox_visible() && !self.battery_is_low());
        // `_updateButtons`: Boot Options backs ConfirmedReboot where
        // logind can reboot into the boot loader menu.
        self.alt_capture.set(
            !local
                && self.can_boot_menu.get()
                && confirmed_signal(action) == Some("ConfirmedReboot"),
        );
        self.confirm.set_visible(true);
        self.boot_options.set_visible(false);
        self.list_inhibitors(inhibitors, serial);
        self.list_sessions(content, serial);
        self.load_real_name(content);
        self.sync();
        self.place(true);
        let me = self.clone();
        let id = glib::timeout_add_local(Duration::from_secs(1), move || {
            if me.place(false) == DialogPlace::Nowhere {
                return glib::ControlFlow::Continue;
            }
            let left = me.left.get().saturating_sub(1);
            me.left.set(left);
            me.sync();
            if left == 0 {
                me.timer.borrow_mut().take();
                me.run_pending(false);
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
        *self.timer.borrow_mut() = Some(id);
        true
    }

    /// endSessionDialog.js `_sync`: title, countdown, confirm label and
    /// battery warning from the open dialog's state.
    fn sync(&self) {
        if self.pending.get().is_none() {
            return;
        }
        let content = self.content.get();
        let checked = self.updates_check.is_visible() && self.updates_check.is_active();
        let seconds = display_seconds(self.total.get(), self.left.get());
        let (title, body, confirm) =
            content.text(checked, self.real_name.borrow().as_deref(), seconds);
        self.title.set_text(&title);
        self.body.set_text(&body);
        self.confirm.set_label(confirm);
        self.battery_warning
            .set_visible(content.battery_warning(self.battery_is_low(), checked));
        if self.drawn_on.get().is_some() {
            self.place(false);
        }
    }

    /// The lock screen registers where the confirmation is drawn while
    /// the session is locked.
    pub fn set_lock_card_host(&self, host: LockCardHost) {
        *self.lock_card.borrow_mut() = Some(host);
    }

    /// Draw the open dialog where it can be seen: offered to the lock
    /// screen every time, so it follows the session being locked, lock
    /// surfaces that go and come back, and the unlock. `opening` a dialog
    /// gives Cancel the focus, also over a dialog it replaces.
    fn place(&self, opening: bool) -> DialogPlace {
        let was = self.drawn_on.get();
        let host = self.lock_card.borrow().clone();
        let place = host.map_or(DialogPlace::Overlay, |host| {
            if opening {
                host(None);
            }
            host(Some(LockCard {
                action: self.content.get().action,
                title: self.title.text().into(),
                body: self.body.text().into(),
                confirm: self.confirm.label().unwrap_or_default().into(),
            }))
        });
        self.drawn_on.set(Some(place));
        if place != DialogPlace::Overlay {
            self.fade.hide_now();
        } else if opening || was != Some(DialogPlace::Overlay) {
            self.fade.present();
            // Cancel holds the focus when the dialog opens, as in GNOME.
            if let Some(cancel) = self.confirm.prev_sibling().and_downcast::<gtk::Button>() {
                cancel.grab_focus();
            }
        }
        place
    }

    /// Take the closed dialog off the screen, wherever it is.
    fn dismiss(&self) {
        self.drawn_on.set(None);
        let host = self.lock_card.borrow().clone();
        match host.map_or(DialogPlace::Overlay, |host| host(None)) {
            DialogPlace::Overlay => self.fade.hide(),
            // Locked, maybe before the dialog has moved off its overlay.
            DialogPlace::LockScreen | DialogPlace::Nowhere => self.fade.hide_now(),
        }
    }

    /// Open Restart's dialog as the session manager's `Open` does.
    #[cfg(test)]
    pub fn open_restart(self: &Rc<Self>, seconds: u32) {
        self.open_action(Action::Restart, seconds);
    }

    #[cfg(test)]
    pub fn open_action(self: &Rc<Self>, action: Action, seconds: u32) {
        let content = Content {
            action,
            update_restart: false,
            updates: None,
        };
        assert!(self.ask_for(content, seconds, Vec::new(), false));
    }

    /// List `count` busy applications and `count` other users in the open
    /// dialog, as the manager and logind would.
    #[cfg(test)]
    pub fn list_preview(&self, count: usize) {
        for i in 0..count {
            let app = tuna_shell_host::apps::AppEntry {
                app_id: format!("org.example.App{i}.desktop"),
                name: format!("Photograph Library and Video Editor {i}"),
                generic_name: None,
                keywords: Vec::new(),
                argv: Vec::new(),
                icon: None,
                categories: Vec::new(),
                new_window: Default::default(),
                terminal: false,
                startup_wm_class: None,
            };
            self.add_application(&app, "Exporting the holiday videos to an external drive");
            // Titled by user name: no account answers to update it.
            let _update = self.add_session(OtherSession {
                user_name: format!("alexandra.featherstonehaugh{i}"),
                remote: true,
                kind: "tty".to_owned(),
            });
        }
        self.applications.set_visible(true);
        self.sessions.set_visible(true);
    }

    /// A D-Bus `Open` as it arrives, before gnome-software has answered.
    #[cfg(test)]
    pub fn open_arrives(&self) {
        self.supersede();
    }

    /// The open dialog's seconds left, and whether its overlay shows.
    #[cfg(test)]
    pub fn open_state(&self) -> (Option<u32>, bool) {
        (
            self.pending.get().map(|_| self.left.get()),
            self.dialog.is_visible(),
        )
    }

    /// What the lock screen may show has changed: move the open dialog.
    pub fn lock_rule_changed(&self) {
        self.sync();
    }

    /// What the open dialog asks for.
    pub fn asks_for(&self) -> Option<Action> {
        self.pending.get()
    }

    /// The lock card's Cancel (or Escape).
    pub fn cancel_from_lock(&self) {
        self.cancel();
    }

    /// The lock card's confirm button.
    pub fn confirm_from_lock(self: &Rc<Self>) {
        self.run_pending(false);
    }

    /// `_isBatteryLow`, from UPower's cached DisplayDevice properties.
    fn battery_is_low(&self) -> bool {
        let Some(proxy) = self.upower.borrow().clone() else {
            return false;
        };
        let get = |name: &str| proxy.cached_property(name);
        battery_low(
            get("IsPresent")
                .and_then(|v| v.get::<bool>())
                .unwrap_or(false),
            get("State").and_then(|v| v.get::<u32>()).unwrap_or(0),
            get("Percentage")
                .and_then(|v| v.get::<f64>())
                .unwrap_or(100.0),
        )
    }

    /// `_powerProxy`: UPower's DisplayDevice, re-syncing on changes.
    fn watch_battery(self: &Rc<Self>, system: &gio::DBusConnection) {
        let weak = Rc::downgrade(self);
        gio::DBusProxy::new(
            system,
            gio::DBusProxyFlags::DO_NOT_AUTO_START,
            None,
            Some(UPOWER),
            DISPLAY_DEVICE,
            "org.freedesktop.UPower.Device",
            None::<&gio::Cancellable>,
            move |proxy| {
                let (Ok(proxy), Some(me)) = (proxy, weak.upgrade()) else {
                    return;
                };
                let weak = Rc::downgrade(&me);
                proxy.connect_local("g-properties-changed", false, move |_| {
                    if let Some(me) = weak.upgrade() {
                        me.sync();
                    }
                    None
                });
                *me.upower.borrow_mut() = Some(proxy);
                me.sync();
            },
        );
    }

    /// The user's real name for Log Out (`this._user.get_real_name()`),
    /// followed in AccountsService while a Log Out dialog is open.
    fn load_real_name(self: &Rc<Self>, content: Content) {
        if content.action != Action::LogOut {
            return;
        }
        let Some(system) = self.system.borrow().clone() else {
            return;
        };
        let weak = Rc::downgrade(self);
        let user_name = glib::user_name();
        let followed = follow_account(&system, &user_name.to_string_lossy(), move |account| {
            let Some(me) = weak.upgrade() else {
                return;
            };
            *me.real_name.borrow_mut() = account.map(|account| account.real_name);
            me.sync();
        });
        self.accounts.borrow_mut().push(followed);
    }

    /// Fill "Other users are logged in" (`_loadSessions`), for Restart
    /// and Power Off.
    fn list_sessions(self: &Rc<Self>, content: Content, serial: u64) {
        while let Some(row) = self.session_list.first_child() {
            self.session_list.remove(&row);
        }
        self.sessions.set_visible(false);
        if !content.shows_other_sessions() {
            return;
        }
        let Some(system) = self.system.borrow().clone() else {
            return;
        };
        let me = self.clone();
        glib::spawn_future_local(async move {
            let sessions = other_sessions(&system).await;
            if me.serial.get() != serial {
                return;
            }
            // Confirmed meanwhile: nothing is open to list them in.
            if me.pending.get().is_none() {
                return;
            }
            me.sessions.set_visible(!sessions.is_empty());
            for session in sessions {
                let user_name = session.user_name.clone();
                let followed = follow_account(&system, &user_name, me.add_session(session));
                me.accounts.borrow_mut().push(followed);
            }
        });
    }

    /// One session's Dialog.ListSectionItem: the user's 64 px avatar
    /// (UserWidget.Avatar) and title, by user name until the returned
    /// update hears of the user's account.
    fn add_session(&self, session: OtherSession) -> impl Fn(Option<Account>) + 'static {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.add_css_class("dialog-list-item");
        let avatar = gtk::Image::new();
        avatar.set_pixel_size(64);
        let title = gtk::Label::new(None);
        title.add_css_class("dialog-list-item-title");
        title.set_xalign(0.0);
        title.set_valign(gtk::Align::Center);
        row.append(&avatar);
        row.append(&title);
        self.session_list.append(&row);
        let update = move |account: Option<Account>| {
            // Loaded again even at the same path: AccountsService keeps
            // every avatar of a user in one file.
            match account.as_ref().and_then(|account| account.icon.as_deref()) {
                Some(icon) => avatar.set_from_file(Some(icon)),
                None => avatar.set_icon_name(Some("avatar-default-symbolic")),
            }
            title.set_text(&session_label(
                &session.user_name,
                account.as_ref().map(|account| account.real_name.as_str()),
                session.remote,
                &session.kind,
            ));
        };
        update(None);
        update
    }

    /// `_onKeyCaptured`: while Alt is held, Boot Options stands in for
    /// Restart.
    fn alt_held(&self, key: gtk::gdk::Key, pressed: bool) {
        if !self.alt_capture.get() || !matches!(key, gtk::gdk::Key::Alt_L | gtk::gdk::Key::Alt_R) {
            return;
        }
        self.confirm.set_visible(!pressed);
        self.boot_options.set_visible(pressed);
    }

    /// Fill the application section from the manager's inhibitors
    /// (endSessionDialog.js `OpenAsync`, `_onInhibitorLoaded`): shown
    /// while any is still loading or names an application that inhibits
    /// logging out.
    fn list_inhibitors(self: &Rc<Self>, inhibitors: Vec<String>, serial: u64) {
        while let Some(row) = self.application_list.first_child() {
            self.application_list.remove(&row);
        }
        self.inhibitors.set(inhibitors.len());
        self.applications.set_visible(!inhibitors.is_empty());
        let Some(bus) = self.bus.borrow().clone() else {
            return;
        };
        for path in inhibitors {
            let (me, bus) = (self.clone(), bus.clone());
            glib::spawn_future_local(async move {
                let app = inhibiting_app(&bus, &path).await;
                if me.serial.get() != serial {
                    return;
                }
                match app {
                    Some((app, reason)) => me.add_application(&app, &reason),
                    None => {
                        let left = me.inhibitors.get().saturating_sub(1);
                        me.inhibitors.set(left);
                        me.applications.set_visible(left > 0);
                    }
                }
            });
        }
    }

    /// One Dialog.ListSectionItem: the app's 64 px icon, name and reason.
    fn add_application(&self, app: &tuna_shell_host::apps::AppEntry, reason: &str) {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.add_css_class("dialog-list-item");
        let icon = app
            .icon
            .as_deref()
            .and_then(crate::notify::source_icon)
            .map(|icon| gtk::Image::from_gicon(&icon))
            .unwrap_or_else(|| gtk::Image::from_icon_name("application-x-executable"));
        icon.set_pixel_size(64);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_valign(gtk::Align::Center);
        let name = gtk::Label::new(Some(&app.name));
        name.add_css_class("dialog-list-item-title");
        name.set_xalign(0.0);
        let description = gtk::Label::new(Some(reason));
        description.add_css_class("dialog-list-item-description");
        description.set_xalign(0.0);
        description.set_wrap(true);
        text.append(&name);
        text.append(&description);
        row.append(&icon);
        row.append(&text);
        self.application_list.append(&row);
    }

    /// End the open dialog's countdown and stop following its accounts.
    fn stop_updates(&self) {
        self.accounts.borrow_mut().clear();
        if let Some(id) = self.timer.borrow_mut().take() {
            id.remove();
        }
    }

    /// A signal for the session manager awaiting this dialog's answer;
    /// the nested preview's own dialog has none.
    fn emit(&self, signal: &str) {
        if self.local.get() {
            return;
        }
        if let Some(bus) = self.bus.borrow().as_ref() {
            let _ = bus.emit_signal(
                None,
                END_SESSION_DIALOG_PATH,
                END_SESSION_DIALOG_IFACE,
                signal,
                None,
            );
        }
    }

    fn cancel(&self) {
        self.serial.set(self.serial.get() + 1);
        self.stop_updates();
        let confirming = self.confirming.replace(false);
        let open = self.pending.take().is_some() || confirming;
        self.dismiss();
        if open {
            self.emit("Canceled");
            self.emit("Closed");
        }
    }

    /// A new `Open` replaces whatever dialog or confirmation is under
    /// way, unanswered; nothing shows until it opens its own. Its serial.
    fn supersede(&self) -> u64 {
        let serial = self.serial.get() + 1;
        self.serial.set(serial);
        self.stop_updates();
        self.pending.set(None);
        self.confirming.set(false);
        self.alt_capture.set(false);
        self.dismiss();
        serial
    }

    /// `Close`: dismiss without an answer.
    fn close(&self) {
        self.serial.set(self.serial.get() + 1);
        self.stop_updates();
        let confirming = self.confirming.replace(false);
        let open = self.pending.take().is_some() || confirming;
        self.dismiss();
        if open {
            self.emit("Closed");
        }
    }

    /// Cancel a pending session-ending dialog while `disable-log-out`
    /// denies. The live watcher calls this on every policy change;
    /// harmless when nothing is pending.
    pub fn apply_lockdown(&self, logout_allowed: bool) {
        if should_cancel_pending(self.pending.get(), logout_allowed) {
            self.cancel();
        }
    }

    /// Confirm the open dialog (endSessionDialog.js `_confirm`), through
    /// Boot Options when `boot_menu` (`_confirmRebootToBootLoaderMenu`):
    /// logind is told to show the boot loader menu, gnome-software what
    /// follows a pending update, and then the confirmation goes out.
    fn run_pending(self: &Rc<Self>, boot_menu: bool) {
        self.stop_updates();
        self.dismiss();
        self.alt_capture.set(false);
        let Some(action) = self.pending.take() else {
            return;
        };
        // Re-check at fire time: an action denied since the dialog
        // opened must not end the session (gnome-session refuses
        // `end_phase` from Running while locked down).
        if !action_allowed(action, crate::lockdown::read().entry_visibility().log_out) {
            eprintln!("tuna-shell-gtk: {action:?} refused by administrator policy");
            self.emit("Canceled");
            self.emit("Closed");
            return;
        }
        // The manager ends the session on the confirmation; only the
        // nested preview's own dialog acts here.
        if self.local.get() {
            perform_local(action);
            return;
        }
        let Some(mut signal) = confirmed_signal(action) else {
            return;
        };
        let (Some(bus), system) = (self.bus.borrow().clone(), self.system.borrow().clone()) else {
            return;
        };
        let checked = self.updates_check.is_visible() && self.updates_check.is_active();
        let plan = post_update(self.content.get(), checked, signal);
        let serial = self.serial.get();
        self.confirming.set(true);
        let me = self.clone();
        glib::spawn_future_local(async move {
            if let (true, Some(system)) = (boot_menu, system.as_ref()) {
                // Awaited, so logind holds the flag before the manager
                // asks it to reboot.
                if let Err(e) = call(
                    system,
                    LOGIND,
                    MANAGER_PATH,
                    MANAGER_IFACE,
                    "SetRebootToBootLoaderMenu",
                    Some((BOOT_LOADER_MENU_TIMEOUT_US,).to_variant()),
                    gio::DBusCallFlags::NONE,
                )
                .await
                {
                    eprintln!("tuna-shell-gtk: SetRebootToBootLoaderMenu: {e}");
                }
            }
            if me.serial.get() != serial {
                return;
            }
            signal = tell_updates(&bus, plan, signal).await;
            // A newer Open or Close invalidates a confirmation whose
            // logind/software call was still in flight. Signals carry
            // no request id: a stale one would answer the new request.
            if me.serial.get() != serial {
                return;
            }
            me.confirming.set(false);
            if !action_allowed(action, crate::lockdown::read().entry_visibility().log_out) {
                me.emit("Canceled");
                me.emit("Closed");
                return;
            }
            let _ = bus.emit_signal(
                None,
                END_SESSION_DIALOG_PATH,
                END_SESSION_DIALOG_IFACE,
                signal,
                None,
            );
        });
    }
}

/// A Dialog.ListSection: its title over a scrolled list, hidden until
/// something is listed. An empty title takes no room.
pub(crate) fn list_section(title: &str) -> (gtk::Box, gtk::Box) {
    let section = gtk::Box::new(gtk::Orientation::Vertical, 18);
    section.add_css_class("dialog-list");
    let heading = gtk::Label::new(Some(title));
    heading.add_css_class("dialog-list-title");
    heading.set_visible(!title.is_empty());
    heading.set_wrap(true);
    heading.set_max_width_chars(1);
    heading.set_hexpand(true);
    heading.set_justify(gtk::Justification::Center);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 12);
    list.add_css_class("dialog-list-box");
    let scroll = gtk::ScrolledWindow::new();
    scroll.add_css_class("dialog-list-scrollview");
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_propagate_natural_height(true);
    scroll.set_max_content_height(200);
    scroll.set_child(Some(&list));
    section.append(&heading);
    section.append(&scroll);
    section.set_visible(false);
    (section, list)
}

/// Export the dialog as GNOME Shell does, on the shared session
/// connection that also carries `org.gnome.Shell`.
fn serve_end_session_dialog(ui: &Rc<PowerUi>) {
    let info = gio::DBusNodeInfo::for_xml(END_SESSION_DIALOG_XML)
        .ok()
        .and_then(|node| node.lookup_interface(END_SESSION_DIALOG_IFACE));
    let Some(info) = info else {
        eprintln!("tuna-shell-gtk: end-session dialog interface did not parse");
        return;
    };
    let weak = Rc::downgrade(ui);
    gio::bus_get(
        gio::BusType::Session,
        None::<&gio::Cancellable>,
        move |conn| {
            let Ok(conn) = conn else {
                return;
            };
            let Some(ui) = weak.upgrade() else {
                return;
            };
            *ui.bus.borrow_mut() = Some(conn.clone());
            let weak = Rc::downgrade(&ui);
            let registered = conn
                .register_object(END_SESSION_DIALOG_PATH, &info)
                .method_call(move |_, _, _, _, method, params, invocation| {
                    let Some(ui) = weak.upgrade() else {
                        invocation.return_dbus_error(
                            "org.freedesktop.DBus.Error.Failed",
                            "the shell is shutting down",
                        );
                        return;
                    };
                    match method {
                        "Open" => {
                            let Some((kind, seconds, inhibitors)) = open_args(&params) else {
                                invocation.return_dbus_error(
                                    "org.freedesktop.DBus.Error.InvalidArgs",
                                    "Open takes (uuuao)",
                                );
                                return;
                            };
                            let Some((action, update_restart)) = open_type(kind) else {
                                // endSessionDialog.js ModalDialogError.UNKNOWN_TYPE.
                                invocation.return_dbus_error(
                                    "org.gnome.Shell.ModalDialog.Error.UnknownType",
                                    "Unknown dialog type requested",
                                );
                                return;
                            };
                            // Reserve the request before any await.
                            // Close and a newer Open invalidate this
                            // load as well as any older confirmation.
                            let serial = ui.supersede();
                            // `OpenAsync` asks gnome-software first; a
                            // scheduled update turns Restart into
                            // `UPDATE_RESTART`.
                            let bus = ui.bus.borrow().clone();
                            glib::spawn_future_local(async move {
                                let updates = match &bus {
                                    Some(bus) => offline_update_state(bus).await,
                                    None => None,
                                };
                                if ui.serial.get() != serial {
                                    invocation.return_dbus_error(
                                        "org.freedesktop.DBus.Error.Cancelled",
                                        "The end-session dialog request was superseded",
                                    );
                                    return;
                                }
                                let content = Content {
                                    action,
                                    update_restart: update_restart
                                        || (action == Action::Restart
                                            && updates == Some(UpdateState::Scheduled)),
                                    updates,
                                };
                                if ui.ask_for(content, seconds, inhibitors, false) {
                                    eprintln!(
                                        "tuna-shell-gtk: end-session dialog: {} opened over D-Bus (updates {updates:?})",
                                        action.title()
                                    );
                                    invocation.return_value(None);
                                } else {
                                    invocation.return_dbus_error(
                                        "org.freedesktop.DBus.Error.AccessDenied",
                                        "Ending the session is disabled by the administrator",
                                    );
                                }
                            });
                        }
                        "Close" => {
                            ui.close();
                            invocation.return_value(None);
                        }
                        _ => invocation
                            .return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method),
                    }
                })
                .build();
            if let Err(e) = registered {
                eprintln!("tuna-shell-gtk: end-session dialog object: {e}");
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::os::unix::process::CommandExt;

    #[test]
    fn a_process_running_the_compositor_binary_is_recognised_by_its_comm() {
        let dir = std::env::temp_dir().join(format!("tuna-comm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("tuna-compositor");
        // A symlink, not a copy: the kernel names the process after the
        // path it executes, and a freshly written executable can fail with
        // ETXTBSY when another test thread forks while it is still open.
        let _ = std::fs::remove_file(&exe);
        std::os::unix::fs::symlink("/bin/sh", &exe).unwrap();
        // argv[0] stays the real program name: multicall binaries (busybox,
        // uutils coreutils on Ubuntu 26.04) dispatch on it and refuse a
        // `tuna-compositor` they do not implement, exiting at once. The
        // kernel takes comm from the executed path, not argv[0].
        let mut child = std::process::Command::new(&exe)
            .arg0("sh")
            .args(["-c", "echo ready && read -r line"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // spawn() returns once the exec has begun, but the kernel renames
        // the task late in exec, so comm may still name this test thread.
        // Output from the new program proves the exec finished.
        let mut ready = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        let pid = child.id();
        assert_eq!(ready, "ready\n", "child {pid} exited before it ran");
        let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(is_compositor_comm(&comm), "comm was {comm:?}");
        assert!(!is_compositor_comm("tuna-shell-gtk\n"));
    }

    #[test]
    fn nested_sessions_only_offer_log_out() {
        assert_eq!(menu_actions(true), [Action::LogOut]);
        assert_eq!(
            menu_actions(false),
            [
                Action::Suspend,
                Action::Restart,
                Action::PowerOff,
                Action::LogOut
            ]
        );
    }

    #[test]
    fn lock_power_rows_follow_restart_enabled_and_policy() {
        let rows = |key, actions: &[Action], logout| {
            actions
                .iter()
                .copied()
                .filter(|action| lock_power_action_visible(*action, key, actions, logout))
                .collect::<Vec<_>>()
        };
        let hw = menu_actions(false);
        let all = [Action::Suspend, Action::Restart, Action::PowerOff];
        assert_eq!(rows(false, hw, true), [Action::Suspend]);
        assert_eq!(rows(true, hw, true), all);
        // disable-log-out denies Restart and Power Off, never Suspend.
        assert_eq!(rows(true, hw, false), [Action::Suspend]);
        assert_eq!(rows(false, hw, false), [Action::Suspend]);
        // A nested session offers only Log Out, which never shows here.
        assert_eq!(rows(true, menu_actions(true), true), []);
        // An action the session does not offer has no row.
        assert!(!lock_power_action_visible(Action::Suspend, true, &[], true));
        assert!(lock_power_actions_visible(false, hw, false));
        assert!(!lock_power_actions_visible(true, menu_actions(true), true));
        assert!(!lock_power_actions_visible(true, &[], true));
    }

    /// A question from before the lock is held to the same rule as the rows.
    #[test]
    fn the_lock_screen_asks_only_for_what_it_offers() {
        for action in [Action::Restart, Action::PowerOff] {
            assert!(lock_card_allowed(action, true, true));
            assert!(!lock_card_allowed(action, false, true));
            assert!(!lock_card_allowed(action, true, false));
        }
        assert!(!lock_card_allowed(Action::LogOut, true, true));
    }

    #[test]
    fn lockdown_hides_nested_menu_but_keeps_hardware_menu() {
        // Negative: nested sessions lose their only row and show no menu.
        assert!(!power_menu_visible_for(menu_actions(true), false));
        // Positive: allowed policies show both menus.
        assert!(power_menu_visible_for(menu_actions(true), true));
        assert!(power_menu_visible_for(menu_actions(false), true));
        // Hardware keeps its power rows while Log Out hides.
        assert!(power_menu_visible_for(menu_actions(false), false));
    }

    #[test]
    fn disable_log_out_denies_every_session_ending_action_but_suspend() {
        // Open/fire gate (gnome-session 51 CanShutdown/CanReboot and
        // Logout): Log Out, Restart and Power Off need the policy;
        // Suspend has no lockdown gate and always runs.
        for action in [Action::LogOut, Action::Restart, Action::PowerOff] {
            assert!(!action_allowed(action, false), "{action:?} denied");
            assert!(action_allowed(action, true), "{action:?} allowed");
        }
        assert!(action_allowed(Action::Suspend, false));
        assert!(action_allowed(Action::Suspend, true));
        // Pending-dialog denial: an open session-ending countdown dies
        // when the policy engages; Suspend and an idle dialog never do.
        for action in [Action::LogOut, Action::Restart, Action::PowerOff] {
            assert!(should_cancel_pending(Some(action), false), "{action:?}");
            assert!(!should_cancel_pending(Some(action), true), "{action:?}");
        }
        assert!(!should_cancel_pending(None, false));
        assert!(!should_cancel_pending(Some(Action::Suspend), false));
    }

    #[test]
    fn end_session_dialog_types_and_signals_match_gnome_51() {
        // gnome-session 51 GsmShellEndSessionDialogType.
        assert_eq!(dialog_action(0), Some(Action::LogOut));
        assert_eq!(dialog_action(1), Some(Action::PowerOff));
        assert_eq!(dialog_action(2), Some(Action::Restart));
        assert_eq!(dialog_action(3), None);
        assert_eq!(dialog_action(u32::MAX), None);
        // endSessionDialog.js confirm buttons' signals.
        assert_eq!(
            confirmed_signal(Action::PowerOff),
            Some("ConfirmedShutdown")
        );
        assert_eq!(confirmed_signal(Action::Restart), Some("ConfirmedReboot"));
        assert_eq!(confirmed_signal(Action::LogOut), Some("ConfirmedLogout"));
        assert_eq!(confirmed_signal(Action::Suspend), None);
        // The interface parses and declares exactly GNOME's members.
        let node = gio::DBusNodeInfo::for_xml(END_SESSION_DIALOG_XML).unwrap();
        let iface = node.lookup_interface(END_SESSION_DIALOG_IFACE).unwrap();
        assert!(iface.lookup_method("Open").is_some());
        assert!(iface.lookup_method("Close").is_some());
        // gsm-shell.c sends `(uuu@ao)`: type, timestamp, seconds, inhibitors.
        let inhibitors = glib::Variant::array_from_iter_with_type(
            glib::VariantTy::OBJECT_PATH,
            [
                glib::variant::ObjectPath::try_from("/org/gnome/SessionManager/Inhibitor1")
                    .unwrap()
                    .to_variant(),
            ],
        );
        let open = glib::Variant::tuple_from_iter([
            1u32.to_variant(),
            0u32.to_variant(),
            60u32.to_variant(),
            inhibitors,
        ]);
        assert_eq!(
            open_args(&open),
            Some((1, 60, vec!["/org/gnome/SessionManager/Inhibitor1".into()]))
        );
        assert_eq!(open_args(&(1u32, 0u32, 60u32).to_variant()), None);
        for signal in [
            "ConfirmedLogout",
            "ConfirmedReboot",
            "ConfirmedShutdown",
            "Canceled",
            "Closed",
        ] {
            assert!(iface.lookup_signal(signal).is_some(), "{signal}");
        }
    }

    #[test]
    fn countdown_text_matches_gnome() {
        assert_eq!(
            Action::PowerOff.countdown_text(60),
            "The system will power off automatically in 60 seconds"
        );
        assert_eq!(
            Action::Restart.countdown_text(1),
            "The system will restart automatically in 1 second"
        );
        assert_eq!(
            Action::LogOut.countdown_text(5),
            "You will be logged out automatically in 5 seconds"
        );
    }

    #[test]
    fn countdown_steps_by_ten_until_the_last_ten_seconds_like_gnome() {
        // endSessionDialog.js _roundSecondsToInterval(60, left, 10).
        let shown: Vec<u32> = (1..=60)
            .rev()
            .map(|left| display_seconds(60, left))
            .collect();
        let mut expected = Vec::new();
        for step in [60, 50, 40, 30, 20] {
            expected.extend(std::iter::repeat_n(step, 10));
        }
        expected.extend((1..=10).rev());
        assert_eq!(shown, expected);
        // A shorter Open rounds up no higher than its own total.
        assert_eq!(display_seconds(15, 15), 15);
        assert_eq!(display_seconds(15, 12), 15);
        assert_eq!(display_seconds(15, 10), 10);
        assert_eq!(display_seconds(60, 0), 0);
    }

    #[test]
    fn menu_rows_ask_the_session_manager_like_system_actions() {
        // systemActions.js: SuspendAsync(), RebootAsync(), ShutdownAsync()
        // and LogoutAsync(0) on org.gnome.SessionManager.
        assert_eq!(manager_call(Action::Suspend), ("Suspend", None));
        assert_eq!(manager_call(Action::Restart), ("Reboot", None));
        assert_eq!(manager_call(Action::PowerOff), ("Shutdown", None));
        assert_eq!(
            manager_call(Action::LogOut),
            ("Logout", Some((0u32,).to_variant()))
        );
    }

    #[test]
    fn other_sessions_are_filtered_and_titled_like_gnome_51() {
        // _loadSessions: user sessions only, none closing, not our own.
        assert!(lists_session("user", "active", "c2", "c1"));
        assert!(lists_session("user", "online", "c3", "c1"));
        assert!(!lists_session("greeter", "active", "c5", "c1"));
        assert!(!lists_session("user", "closing", "c6", "c1"));
        assert!(!lists_session("user", "active", "c1", "c1"));
        // Remote and console sessions carry the real name; a graphical
        // one shows the user name (GNOME 51's `userLabelText = userName`).
        assert_eq!(session_label("carol", None, true, "tty"), "carol (remote)");
        assert_eq!(
            session_label("bob", Some("Bob Builder"), false, "tty"),
            "Bob Builder (console)"
        );
        assert_eq!(
            session_label("alice", Some("Alice Liddell"), false, "wayland"),
            "alice"
        );
    }

    #[test]
    fn log_out_names_the_user_by_real_name_like_gnome_51() {
        let logout = Content {
            action: Action::LogOut,
            update_restart: false,
            updates: None,
        };
        assert_eq!(
            logout.text(false, Some("Proof Person"), 60),
            (
                "Log Out Proof Person".to_owned(),
                "Proof Person will be logged out automatically in 60 seconds".to_owned(),
                "Log Out"
            )
        );
        // Not loaded: the plain strings.
        assert_eq!(
            logout.text(false, None, 1),
            (
                "Log Out".to_owned(),
                "You will be logged out automatically in 1 second".to_owned(),
                "Log Out"
            )
        );
        // act_user_get_real_name: an empty RealName falls back to the user name.
        assert_eq!(real_name("", "proof"), "proof");
        assert_eq!(real_name("Proof Person", "proof"), "Proof Person");
        // Restart and Power Off never name the user.
        let restart = Content {
            action: Action::Restart,
            ..logout
        };
        assert_eq!(restart.text(false, Some("Proof Person"), 60).0, "Restart");
    }

    #[test]
    fn low_battery_warning_follows_gnome_51() {
        // _isBatteryLow: present, discharging, below 30 %.
        assert!(battery_low(true, 2, 29.9));
        assert!(!battery_low(true, 2, 30.0));
        assert!(!battery_low(true, 1, 10.0), "charging");
        assert!(!battery_low(true, 4, 10.0), "fully charged");
        assert!(!battery_low(false, 2, 10.0), "no battery");
        let scheduled = Content {
            action: Action::PowerOff,
            update_restart: false,
            updates: Some(UpdateState::Scheduled),
        };
        // Shown when updates are to install: checked or already scheduled.
        assert!(scheduled.battery_warning(true, false));
        assert!(!scheduled.battery_warning(false, true));
        let prepared = Content {
            updates: Some(UpdateState::Prepared),
            ..scheduled
        };
        assert!(prepared.battery_warning(true, true));
        assert!(!prepared.battery_warning(true, false));
        // No updates, no warning; Log Out never warns.
        assert!(!Content {
            updates: None,
            ..scheduled
        }
        .battery_warning(true, false));
        assert!(!Content {
            action: Action::LogOut,
            ..scheduled
        }
        .battery_warning(true, true));
    }

    #[test]
    fn offline_updates_shape_the_dialog_like_gnome_51() {
        assert_eq!(UpdateState::parse("prepared"), UpdateState::Prepared);
        assert_eq!(UpdateState::parse("scheduled"), UpdateState::Scheduled);
        assert_eq!(UpdateState::parse("none"), UpdateState::None);
        assert_eq!(open_type(3), Some((Action::Restart, true)));
        assert_eq!(open_type(2), Some((Action::Restart, false)));
        assert_eq!(open_type(4), None);
        let restart = Content {
            action: Action::Restart,
            update_restart: false,
            updates: Some(UpdateState::Prepared),
        };
        assert!(restart.checkbox_visible());
        assert!(!Content {
            updates: Some(UpdateState::None),
            ..restart
        }
        .checkbox_visible());
        assert!(!Content {
            updates: None,
            ..restart
        }
        .checkbox_visible());
        assert_eq!(restart.text(true, None, 60).0, "Install Updates & Restart");
        let poweroff = Content {
            action: Action::PowerOff,
            ..restart
        };
        assert_eq!(
            poweroff.text(true, None, 60).0,
            "Install Updates & Power Off"
        );
        let update_restart = Content {
            update_restart: true,
            updates: Some(UpdateState::Scheduled),
            ..restart
        };
        assert!(!update_restart.checkbox_visible());
        assert_eq!(
            update_restart.text(false, None, 60),
            (
                "Restart & Install Updates".to_owned(),
                "The system will automatically restart and install updates in 60 seconds"
                    .to_owned(),
                "Restart & Install"
            )
        );
        // _confirm.
        assert_eq!(
            post_update(restart, true, "ConfirmedReboot"),
            PostUpdate::SetAction("reboot")
        );
        assert_eq!(
            post_update(poweroff, true, "ConfirmedShutdown"),
            PostUpdate::ShutdownAfterInstall
        );
        assert_eq!(
            post_update(restart, false, "ConfirmedReboot"),
            PostUpdate::Cancel
        );
        assert_eq!(
            post_update(update_restart, false, "ConfirmedReboot"),
            PostUpdate::SetAction("reboot")
        );
        assert_eq!(
            post_update(
                Content {
                    updates: None,
                    ..restart
                },
                false,
                "ConfirmedReboot"
            ),
            PostUpdate::Nothing
        );
    }

    #[test]
    fn boot_options_need_logind_yes_or_challenge() {
        assert!(boot_loader_menu_available("yes"));
        assert!(boot_loader_menu_available("challenge"));
        assert!(!boot_loader_menu_available("no"));
        assert!(!boot_loader_menu_available("na"));
    }

    const ACCOUNTS_XML: &str = r#"<node>
      <interface name="org.freedesktop.Accounts">
        <method name="FindUserByName"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
      </interface>
      <interface name="org.freedesktop.Accounts.User">
        <property name="UserName" type="s" access="read"/>
        <property name="RealName" type="s" access="read"/>
        <property name="IconFile" type="s" access="read"/>
        <signal name="Changed"/>
      </interface>
    </node>"#;

    /// Over a private bus: a new real name or avatar reaches the dialog
    /// with AccountsService's `Changed`, until the dialog stops following.
    #[test]
    fn account_changes_are_followed_live_until_dropped() {
        use crate::launcher_entries::tests::{connect, private_bus, spin_until};
        const USER: &str = "/org/freedesktop/Accounts/User1002";
        let Some(bus) = private_bus() else {
            eprintln!("skipped: no dbus-daemon");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let icon = dir.path().join("bob");
        std::fs::write(&icon, "avatar").unwrap();
        let icon = icon.to_str().unwrap().to_owned();
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let service = connect(&bus.1);
                let node = gio::DBusNodeInfo::for_xml(ACCOUNTS_XML).unwrap();
                let _accounts = service
                    .register_object(
                        "/org/freedesktop/Accounts",
                        &node.lookup_interface(ACCOUNTS).unwrap(),
                    )
                    .method_call(|_, _, _, _, _, params, invocation| {
                        if params.child_value(0).str() == Some("bob") {
                            let path = glib::variant::ObjectPath::try_from(USER).unwrap();
                            invocation.return_value(Some(&(path,).to_variant()));
                        } else {
                            invocation.return_dbus_error(
                                "org.freedesktop.Accounts.Error.Failed",
                                "unknown user",
                            );
                        }
                    })
                    .build()
                    .unwrap();
                let record = Rc::new(RefCell::new(("Bob Builder".to_owned(), String::new())));
                let served = record.clone();
                let _user = service
                    .register_object(USER, &node.lookup_interface(ACCOUNTS_USER).unwrap())
                    .property(move |_, _, _, _, property| match property {
                        "RealName" => served.borrow().0.to_variant(),
                        "IconFile" => served.borrow().1.to_variant(),
                        _ => "bob".to_variant(),
                    })
                    .build()
                    .unwrap();
                let owned = Rc::new(Cell::new(false));
                let acquired = owned.clone();
                gio::bus_own_name_on_connection(
                    &service,
                    ACCOUNTS,
                    gio::BusNameOwnerFlags::NONE,
                    move |_, _| acquired.set(true),
                    |_, _| {},
                );
                spin_until("AccountsService owned", || owned.get());
                let change = |name: &str, icon: &str| {
                    *record.borrow_mut() = (name.to_owned(), icon.to_owned());
                    service
                        .emit_signal(None::<&str>, USER, ACCOUNTS_USER, "Changed", None)
                        .unwrap();
                };

                let shell = connect(&bus.1);
                let seen: Rc<RefCell<Vec<Option<Account>>>> = Rc::default();
                let bob = |name: &str, icon: Option<&str>| {
                    Some(Account {
                        real_name: name.to_owned(),
                        icon: icon.map(str::to_owned),
                    })
                };
                let follow = |user: &str| {
                    let seen = seen.clone();
                    follow_account(&shell, user, move |account| seen.borrow_mut().push(account))
                };

                // An unknown user is not loaded, and nothing is followed.
                let alice = follow("alice");
                spin_until("the unknown user", || !seen.borrow().is_empty());
                assert_eq!(*seen.borrow(), [None]);
                assert!(alice.signal.borrow().is_none());
                seen.borrow_mut().clear();

                let followed = follow("bob");
                spin_until("the account loaded", || !seen.borrow().is_empty());
                assert_eq!(*seen.borrow(), [bob("Bob Builder", None)]);
                change("Robert Builder", &icon);
                spin_until("the new name and avatar", || {
                    seen.borrow().last() == Some(&bob("Robert Builder", Some(&icon)))
                });
                // A new avatar in the same file is a change too.
                change("Robert Builder", &icon);
                spin_until("the replaced avatar", || seen.borrow().len() == 3);

                // The dialog closed: later changes reach nobody.
                drop(followed);
                change("Bob", "");
                let after = std::time::Instant::now();
                spin_until("the quiet period", || {
                    after.elapsed() > Duration::from_millis(300)
                });
                assert_eq!(seen.borrow().len(), 3);
            })
            .unwrap();
    }

    /// An AccountsService on a private bus that knows bob and answers a
    /// read of bob's record only when told to, as it was when asked for.
    struct HeldAccounts {
        service: gio::DBusConnection,
        record: Rc<RefCell<String>>,
        held: Rc<RefCell<Vec<(gio::DBusMethodInvocation, String)>>>,
        _objects: [gio::RegistrationId; 2],
    }

    const BOB: &str = "/org/freedesktop/Accounts/User1002";

    impl HeldAccounts {
        fn new(address: &str) -> Self {
            use crate::launcher_entries::tests::{connect, spin_until};
            let service = connect(address);
            let node = gio::DBusNodeInfo::for_xml(ACCOUNTS_XML).unwrap();
            let manager = service
                .register_object(
                    "/org/freedesktop/Accounts",
                    &node.lookup_interface(ACCOUNTS).unwrap(),
                )
                .method_call(|_, _, _, _, _, _, invocation| {
                    let path = glib::variant::ObjectPath::try_from(BOB).unwrap();
                    invocation.return_value(Some(&(path,).to_variant()));
                })
                .build()
                .unwrap();
            let record = Rc::new(RefCell::new("Bob Builder".to_owned()));
            let held: Rc<RefCell<Vec<_>>> = Rc::default();
            let (now, queue) = (record.clone(), held.clone());
            // Without a property getter, GetAll comes to the method call.
            let user = service
                .register_object(BOB, &node.lookup_interface(ACCOUNTS_USER).unwrap())
                .method_call(move |_, _, _, _, _, _, invocation| {
                    queue.borrow_mut().push((invocation, now.borrow().clone()));
                })
                .build()
                .unwrap();
            let owned = Rc::new(Cell::new(false));
            let acquired = owned.clone();
            gio::bus_own_name_on_connection(
                &service,
                ACCOUNTS,
                gio::BusNameOwnerFlags::NONE,
                move |_, _| acquired.set(true),
                |_, _| {},
            );
            spin_until("AccountsService owned", || owned.get());
            Self {
                service,
                record,
                held,
                _objects: [manager, user],
            }
        }

        fn rename(&self, name: &str) {
            *self.record.borrow_mut() = name.to_owned();
            self.service
                .emit_signal(None::<&str>, BOB, ACCOUNTS_USER, "Changed", None)
                .unwrap();
        }

        /// Answer the newest read held and let the answer arrive; whether
        /// there was one.
        fn answer_newest(&self) -> bool {
            let Some((invocation, name)) = self.held.borrow_mut().pop() else {
                return false;
            };
            let properties = glib::VariantDict::new(None);
            properties.insert("UserName", "bob");
            properties.insert("RealName", name);
            invocation.return_value(Some(&glib::Variant::tuple_from_iter([properties.end()])));
            quiet_period();
            true
        }
    }

    /// Let everything already on its way arrive.
    fn quiet_period() {
        let started = std::time::Instant::now();
        crate::launcher_entries::tests::spin_until("the quiet period", || {
            started.elapsed() > Duration::from_millis(300)
        });
    }

    /// Changes in quick succession, whose reads AccountsService may answer
    /// in any order, leave the newest record shown.
    #[test]
    fn quick_account_changes_end_at_the_newest_record() {
        use crate::launcher_entries::tests::{connect, private_bus, spin_until};
        let Some(bus) = private_bus() else {
            eprintln!("skipped: no dbus-daemon");
            return;
        };
        glib::MainContext::new()
            .with_thread_default(|| {
                let accounts = HeldAccounts::new(&bus.1);
                let shell = connect(&bus.1);
                let seen: Rc<RefCell<Vec<String>>> = Rc::default();
                let names = seen.clone();
                let changed = move |account: Option<Account>| {
                    names
                        .borrow_mut()
                        .push(account.map_or_else(String::new, |account| account.real_name));
                };
                let followed = follow_account(&shell, "bob", changed);
                spin_until("the first read", || !accounts.held.borrow().is_empty());
                accounts.answer_newest();
                assert_eq!(*seen.borrow(), ["Bob Builder"]);

                accounts.rename("Bobby Builder");
                quiet_period();
                accounts.rename("Robert Builder");
                quiet_period();
                while accounts.answer_newest() {}
                assert_eq!(seen.borrow().last().unwrap(), "Robert Builder");

                // A read still out when the dialog closes reaches nobody.
                let delivered = seen.borrow().len();
                accounts.rename("Bob");
                spin_until("the last read", || !accounts.held.borrow().is_empty());
                drop(followed);
                accounts.answer_newest();
                assert_eq!(seen.borrow().len(), delivered);
            })
            .unwrap();
    }

    /// "Other users are logged in" lists its rows by user name as soon as
    /// logind has answered; AccountsService fills them in when it does.
    #[test]
    #[ignore = "requires owned Xvfb/private D-Bus and explicit end-session admission"]
    fn actual_gtk_other_users_show_before_accountsservice_answers() {
        use crate::launcher_entries::tests::{connect, private_bus, spin_until};
        const LOGIND_XML: &str = r#"<node>
          <interface name="org.freedesktop.login1.Manager">
            <method name="GetSessionByPID"><arg type="u" direction="in"/><arg type="o" direction="out"/></method>
            <method name="ListSessions"><arg type="a(susso)" direction="out"/></method>
          </interface>
          <interface name="org.freedesktop.login1.Session">
            <property name="Id" type="s" access="read"/>
            <property name="Class" type="s" access="read"/>
            <property name="State" type="s" access="read"/>
            <property name="Type" type="s" access="read"/>
            <property name="Remote" type="b" access="read"/>
          </interface>
        </node>"#;
        const OWN: &str = "/org/freedesktop/login1/session/own";
        const OTHER: &str = "/org/freedesktop/login1/session/other";
        assert_eq!(
            std::env::var("TUNA_REQUIRE_END_SESSION_UI").as_deref(),
            Ok("1")
        );
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
        gtk::init().expect("actual GTK display required");
        let bus = private_bus().expect("dbus-daemon required");
        let accounts = HeldAccounts::new(&bus.1);
        let node = gio::DBusNodeInfo::for_xml(LOGIND_XML).unwrap();
        let object = |path: &str| glib::variant::ObjectPath::try_from(path).unwrap();
        let _manager = accounts
            .service
            .register_object(MANAGER_PATH, &node.lookup_interface(MANAGER_IFACE).unwrap())
            .method_call(move |_, _, _, _, method, _, invocation| {
                let answer = if method == "ListSessions" {
                    (vec![("tuna-other", 1002u32, "bob", "", object(OTHER))],).to_variant()
                } else {
                    (object(OWN),).to_variant()
                };
                invocation.return_value(Some(&answer));
            })
            .build()
            .unwrap();
        let session = node
            .lookup_interface("org.freedesktop.login1.Session")
            .unwrap();
        let _sessions = [(OWN, "tuna-own"), (OTHER, "tuna-other")].map(|(path, id)| {
            accounts
                .service
                .register_object(path, &session)
                .property(move |_, _, _, _, property| match property {
                    "Id" => id.to_variant(),
                    "Class" => "user".to_variant(),
                    "State" => "active".to_variant(),
                    "Type" => "tty".to_variant(),
                    _ => false.to_variant(),
                })
                .build()
                .unwrap()
        });
        let owned = Rc::new(Cell::new(false));
        let acquired = owned.clone();
        gio::bus_own_name_on_connection(
            &accounts.service,
            LOGIND,
            gio::BusNameOwnerFlags::NONE,
            move |_, _| acquired.set(true),
            |_, _| {},
        );
        spin_until("logind owned", || owned.get());

        let app = gtk::Application::builder()
            .application_id("org.tuna.EndSessionUsersProof")
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let ui = PowerUi::new(&app, Rc::new(|| {}));
        // A screen reader names the dialog by its title, as it does GNOME
        // Shell's ModalDialog (G-ORCA-SPEECH-DIALOG).
        let card = ui
            .title
            .parent()
            .and_then(|content| content.parent())
            .expect("the title sits in the card");
        assert_eq!(card.accessible_role(), gtk::AccessibleRole::Dialog);
        for relation in [
            gtk::AccessibleRelation::LabelledBy,
            gtk::AccessibleRelation::DescribedBy,
        ] {
            assert!(
                gtk::test_accessible_has_relation(&card, relation),
                "{relation:?}"
            );
        }
        println!("END-SESSION-DIALOG-NAME pass the card is a dialog named by its title");
        // The host's system bus, where there is one, has arrived by now.
        quiet_period();
        *ui.system.borrow_mut() = Some(connect(&bus.1));
        let content = Content {
            action: Action::Restart,
            update_restart: false,
            updates: None,
        };
        let open = || {
            ui.pending.set(Some(Action::Restart));
            ui.list_sessions(content, ui.serial.get());
            spin_until("the read of bob's account", || {
                !accounts.held.borrow().is_empty()
            });
        };
        let titles = || {
            let mut titles = Vec::new();
            let mut row = ui.session_list.first_child();
            while let Some(shown) = row {
                let title = shown.last_child().and_downcast::<gtk::Label>().unwrap();
                titles.push(title.text().to_string());
                row = shown.next_sibling();
            }
            titles
        };
        open();
        assert!(
            ui.sessions.get_visible(),
            "the section waits for AccountsService"
        );
        assert_eq!(titles(), ["bob (console)"]);
        accounts.answer_newest();
        spin_until("bob's real name", || titles() == ["Bob Builder (console)"]);

        // Confirmed while the account is still loading: it is let go.
        accounts.rename("Robert Builder");
        spin_until("the read of the change", || {
            !accounts.held.borrow().is_empty()
        });
        ui.stop_updates();
        ui.pending.set(None);
        accounts.answer_newest();
        assert!(ui.accounts.borrow().is_empty());
        assert_eq!(titles(), ["Bob Builder (console)"]);
        println!("END-SESSION-USERS-PROMPT pass the other users' section shows by user name while AccountsService has not answered, then takes the real name; a closed dialog's late answer changes nothing");
    }
}
