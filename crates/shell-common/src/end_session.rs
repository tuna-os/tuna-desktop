//! The rules of GNOME Shell 51's end-session dialog (endSessionDialog.js,
//! P-SY-07) and what it asks of logind, AccountsService and
//! gnome-software, without a toolkit. `power.rs` draws it in the GTK
//! shell and Runa Tuna's `power.rs` with Rune, so this file must not name
//! GTK. Its tests are `power.rs`'s.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gio::prelude::*;

use crate::NAME;

pub const LOGIND: &str = "org.freedesktop.login1";
pub const MANAGER_PATH: &str = "/org/freedesktop/login1";
pub const MANAGER_IFACE: &str = "org.freedesktop.login1.Manager";
/// GNOME's session section title (endSessionDialog.js `_sessionSection`).
pub const OTHER_USERS: &str = "Other users are logged in";
/// endSessionDialog.js `MAX_USERS_IN_SESSION_DIALOG`.
pub const MAX_USERS_IN_SESSION_DIALOG: usize = 5;
/// endSessionDialog.js `LOW_BATTERY_THRESHOLD` (percent).
pub const LOW_BATTERY_THRESHOLD: f64 = 30.0;
/// endSessionDialog.js `_batteryWarning`.
pub const LOW_BATTERY_WARNING: &str = "Low battery power: please plug in before installing updates";
/// endSessionDialog.js `checkBoxText` of Restart and Power Off.
pub const INSTALL_UPDATES: &str = "Install pending software updates";
/// The Restart button's Alt alternative (endSessionDialog.js `_updateButtons`).
pub const BOOT_OPTIONS: &str = "Boot Options";
/// loginManager.js `setRebootToBootLoaderMenu`: show the menu for 60 s.
pub const BOOT_LOADER_MENU_TIMEOUT_US: u64 = 60_000_000;
pub const ACCOUNTS: &str = "org.freedesktop.Accounts";
pub const ACCOUNTS_USER: &str = "org.freedesktop.Accounts.User";
pub const UPOWER: &str = "org.freedesktop.UPower";
pub const DISPLAY_DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
/// gnome-software's offline updates (endSessionDialog.js
/// `SoftwareOfflineUpdatesProxy`).
pub const SOFTWARE: &str = "org.gnome.Software";
pub const OFFLINE_UPDATES_PATH: &str = "/org/gnome/Software/OfflineUpdates";
pub const OFFLINE_UPDATES_IFACE: &str = "org.gnome.Software.OfflineUpdates";

/// UPower's DisplayDevice as endSessionDialog.js `_isBatteryLow` reads
/// it: present, neither charging (1) nor fully charged (4), and below
/// [`LOW_BATTERY_THRESHOLD`].
pub fn battery_low(present: bool, state: u32, percentage: f64) -> bool {
    present && state != 1 && state != 4 && percentage < LOW_BATTERY_THRESHOLD
}

/// gnome-software's `GetState` answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateState {
    None,
    Prepared,
    Scheduled,
}

impl UpdateState {
    pub fn parse(state: &str) -> Self {
        match state {
            "prepared" => Self::Prepared,
            "scheduled" => Self::Scheduled,
            _ => Self::None,
        }
    }

    pub fn pending(self) -> bool {
        self != Self::None
    }
}

/// What one open dialog shows, endSessionDialog.js `DialogContent` with
/// the offline-update state it was opened with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Content {
    pub action: Action,
    /// `DialogType.UPDATE_RESTART`.
    pub update_restart: bool,
    /// gnome-software's state; `None` when it is not running.
    pub updates: Option<UpdateState>,
}

impl Content {
    /// Whether "Install pending software updates" shows (`OpenAsync`).
    pub fn checkbox_visible(self) -> bool {
        matches!(self.action, Action::Restart | Action::PowerOff)
            && !self.update_restart
            && self.updates.is_some_and(UpdateState::pending)
    }

    /// `_shouldShowLowBatteryWarning`.
    pub fn battery_warning(self, low: bool, checked: bool) -> bool {
        self.action != Action::LogOut
            && low
            && (checked || self.updates == Some(UpdateState::Scheduled))
    }

    /// `showOtherSessions`.
    pub fn shows_other_sessions(self) -> bool {
        matches!(self.action, Action::Restart | Action::PowerOff)
    }

    /// Title, countdown sentence and confirm label (`_sync`, with the
    /// user's real name once AccountsService has loaded it).
    pub fn text(
        self,
        checked: bool,
        real_name: Option<&str>,
        seconds: u32,
    ) -> (String, String, &'static str) {
        let unit = if seconds == 1 { "second" } else { "seconds" };
        match (self.action, real_name) {
            (Action::Restart, _) if self.update_restart => (
                "Restart & Install Updates".into(),
                format!(
                    "The system will automatically restart and install updates in {seconds} {unit}"
                ),
                "Restart & Install",
            ),
            (Action::Restart, _) if checked => (
                "Install Updates & Restart".into(),
                self.action.countdown_text(seconds),
                "Restart",
            ),
            (Action::PowerOff, _) if checked => (
                "Install Updates & Power Off".into(),
                self.action.countdown_text(seconds),
                "Power Off",
            ),
            (Action::LogOut, Some(name)) => (
                format!("Log Out {name}"),
                format!("{name} will be logged out automatically in {seconds} {unit}"),
                "Log Out",
            ),
            (action, _) => (
                action.title().into(),
                action.countdown_text(seconds),
                action.title(),
            ),
        }
    }
}

/// What a confirmation tells gnome-software first (endSessionDialog.js
/// `_confirm`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostUpdate {
    Nothing,
    /// `SetAction(action)`.
    SetAction(&'static str),
    /// `SetAction("shutdown")`; when it takes, reboot to install instead.
    ShutdownAfterInstall,
    /// `Cancel()`: the prepared update is declined.
    Cancel,
}

pub fn post_update(content: Content, checked: bool, signal: &str) -> PostUpdate {
    if content.checkbox_visible() {
        if !checked {
            return PostUpdate::Cancel;
        }
        return match signal {
            "ConfirmedReboot" => PostUpdate::SetAction("reboot"),
            "ConfirmedShutdown" => PostUpdate::ShutdownAfterInstall,
            _ => PostUpdate::Nothing,
        };
    }
    if content.update_restart && content.updates.is_some_and(UpdateState::pending) {
        return PostUpdate::SetAction("reboot");
    }
    PostUpdate::Nothing
}

/// libaccountsservice `act_user_get_real_name`: `RealName`, or the user
/// name when it is empty.
pub fn real_name(real: &str, user_name: &str) -> String {
    if real.is_empty() {
        user_name.to_owned()
    } else {
        real.to_owned()
    }
}

/// Whether endSessionDialog.js `_loadSessions` lists a logind session:
/// a user session (no greeter), not closing, and not this one.
pub fn lists_session(class: &str, state: &str, id: &str, own: &str) -> bool {
    class == "user" && state != "closing" && id != own
}

/// What `_loadSessions` puts around the name of a remote or console
/// session; other sessions have none.
pub fn session_format(remote: bool, kind: &str) -> Option<&'static str> {
    if remote {
        Some("%s (remote)")
    } else if kind == "tty" {
        Some("%s (console)")
    } else {
        None
    }
}

/// A listed session's title (`_loadSessions`): the real name (else the
/// user name) marked remote or console, and otherwise the user name
/// itself, as GNOME 51 labels it.
pub fn session_label(user_name: &str, real_name: Option<&str>, remote: bool, kind: &str) -> String {
    match session_format(remote, kind) {
        Some(format) => format.replacen("%s", real_name.unwrap_or(user_name), 1),
        None => user_name.to_owned(),
    }
}

/// loginManager.js `canRebootToBootLoaderMenu`: `yes` or `challenge`.
pub fn boot_loader_menu_available(answer: &str) -> bool {
    matches!(answer, "yes" | "challenge")
}

/// The seconds the countdown shows with `left` of `total` remaining:
/// endSessionDialog.js `_roundSecondsToInterval(total, left, 10)`, which
/// steps by ten (rounding up) until the last ten seconds.
pub fn display_seconds(total: u32, left: u32) -> u32 {
    pub const INTERVAL: u32 = 10;
    if left <= INTERVAL {
        return left;
    }
    let time = left + INTERVAL - 1;
    if time > total {
        total
    } else {
        time - time % INTERVAL
    }
}

/// GNOME Shell's end-session dialog object on the shell's connection.
pub const END_SESSION_DIALOG_PATH: &str = "/org/gnome/SessionManager/EndSessionDialog";
pub const END_SESSION_DIALOG_IFACE: &str = "org.gnome.SessionManager.EndSessionDialog";
pub const END_SESSION_DIALOG_XML: &str = r#"<node>
  <interface name="org.gnome.SessionManager.EndSessionDialog">
    <method name="Open">
      <arg type="u" direction="in"/>
      <arg type="u" direction="in"/>
      <arg type="u" direction="in"/>
      <arg type="ao" direction="in"/>
    </method>
    <method name="Close"/>
    <signal name="ConfirmedLogout"/>
    <signal name="ConfirmedReboot"/>
    <signal name="ConfirmedShutdown"/>
    <signal name="Canceled"/>
    <signal name="Closed"/>
  </interface>
</node>"#;

/// The action an `Open` dialog type asks for: gnome-session's
/// `GsmShellEndSessionDialogType` (0 log out, 1 shutdown, 2 restart).
/// GNOME Shell's own type 3, the offline-update restart, is
/// [`open_type`]'s.
pub fn dialog_action(kind: u32) -> Option<Action> {
    match kind {
        0 => Some(Action::LogOut),
        1 => Some(Action::PowerOff),
        2 => Some(Action::Restart),
        _ => None,
    }
}

/// An `Open` type and whether it is GNOME Shell's `UPDATE_RESTART` (3).
pub fn open_type(kind: u32) -> Option<(Action, bool)> {
    match kind {
        3 => Some((Action::Restart, true)),
        kind => dialog_action(kind).map(|action| (action, false)),
    }
}

/// The signal a confirmed `action` emits (endSessionDialog.js `DialogContent`).
pub fn confirmed_signal(action: Action) -> Option<&'static str> {
    match action {
        Action::LogOut => Some("ConfirmedLogout"),
        Action::PowerOff => Some("ConfirmedShutdown"),
        Action::Restart => Some("ConfirmedReboot"),
        Action::Suspend => None,
    }
}

/// One end-session action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Suspend,
    Restart,
    PowerOff,
    LogOut,
}

impl Action {
    /// Dialog title and confirm button label.
    pub fn title(self) -> &'static str {
        match self {
            Action::Suspend => "Suspend",
            Action::Restart => "Restart",
            Action::PowerOff => "Power Off",
            Action::LogOut => "Log Out",
        }
    }

    /// GNOME's countdown sentence for `seconds` left.
    pub fn countdown_text(self, seconds: u32) -> String {
        let unit = if seconds == 1 { "second" } else { "seconds" };
        match self {
            Action::Restart => {
                format!("The system will restart automatically in {seconds} {unit}")
            }
            Action::PowerOff => {
                format!("The system will power off automatically in {seconds} {unit}")
            }
            // GNOME 51's strings, without a closing period.
            Action::LogOut => format!("You will be logged out automatically in {seconds} {unit}"),
            Action::Suspend => String::new(),
        }
    }
}

/// Which menu rows a session offers.
pub fn menu_actions(nested: bool) -> &'static [Action] {
    if nested {
        &[Action::LogOut]
    } else {
        &[
            Action::Suspend,
            Action::Restart,
            Action::PowerOff,
            Action::LogOut,
        ]
    }
}

/// Whether `action` may run while `logout_allowed` reflects the live
/// `disable-log-out` key. GNOME 51 gates every session-ending action
/// on it: gnome-session 51.0 `gsm-manager.c` answers `CanShutdown` and
/// `CanReboot` `UNAVAILABLE` and refuses `Shutdown`, `Reboot` and
/// `Logout` ("Logout has been locked down") while it is set, and
/// gnome-shell's `systemActions.js` re-queries both on the key's
/// change, hiding Restart… and Power Off… with Log Out…. Suspend
/// (`CanSuspend`) ignores the key and always runs.
pub fn action_allowed(action: Action, logout_allowed: bool) -> bool {
    action == Action::Suspend || logout_allowed
}

/// `org.gnome.desktop.screensaver restart-enabled`: whether the lock
/// screen offers Restart… and Power Off… (gnome-shell 51.0
/// `js/misc/systemActions.js` `_updatePowerOff` / `_updateReboot` gate
/// both on it while the session is locked).
pub const KEY_RESTART_ENABLED: &str = "restart-enabled";

/// The screensaver settings when the schema carries `restart-enabled`.
pub fn restart_settings() -> Option<gio::Settings> {
    const SCHEMA: &str = "org.gnome.desktop.screensaver";
    gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(SCHEMA, true))
        .filter(|schema| schema.has_key(KEY_RESTART_ENABLED))
        .map(|_| gio::Settings::new(SCHEMA))
}

/// `restart-enabled` now; false (the schema default) when absent.
pub fn restart_enabled() -> bool {
    restart_settings().is_some_and(|s| s.boolean(KEY_RESTART_ENABLED))
}

/// Whether the locked screen offers `action`'s row: the session offers
/// it (`actions`), and Suspend always (systemActions.js 51.0
/// `_updateSuspend` reads neither key), Restart and Power Off only with
/// `restart-enabled` on and `disable-log-out` allowing them.
pub fn lock_power_action_visible(
    action: Action,
    restart_enabled: bool,
    actions: &[Action],
    logout_allowed: bool,
) -> bool {
    actions.contains(&action)
        && action_allowed(action, logout_allowed)
        && match action {
            Action::Suspend => true,
            Action::Restart | Action::PowerOff => restart_enabled,
            Action::LogOut => false,
        }
}

/// Whether the locked screen shows its Power toggle: any row is offered.
pub fn lock_power_actions_visible(
    restart_enabled: bool,
    actions: &[Action],
    logout_allowed: bool,
) -> bool {
    actions
        .iter()
        .any(|action| lock_power_action_visible(*action, restart_enabled, actions, logout_allowed))
}

/// Whether the locked screen shows the confirmation of `action` and takes
/// an answer to it: only where it offers the action itself, whether the
/// dialog was opened there or before the lock.
pub fn lock_card_allowed(action: Action, restart_enabled: bool, logout_allowed: bool) -> bool {
    lock_power_action_visible(action, restart_enabled, &[action], logout_allowed)
}

/// One D-Bus call with a 5 s timeout.
pub async fn call(
    bus: &gio::DBusConnection,
    name: &str,
    path: &str,
    iface: &str,
    method: &str,
    args: Option<glib::Variant>,
    flags: gio::DBusCallFlags,
) -> Result<glib::Variant, glib::Error> {
    bus.call_future(
        Some(name),
        path,
        iface,
        method,
        args.as_ref(),
        None,
        flags,
        5000,
    )
    .await
}

/// Every property of `iface` on `path`.
pub async fn properties(
    bus: &gio::DBusConnection,
    name: &str,
    path: &str,
    iface: &str,
) -> Option<glib::VariantDict> {
    let all = call(
        bus,
        name,
        path,
        "org.freedesktop.DBus.Properties",
        "GetAll",
        Some((iface,).to_variant()),
        gio::DBusCallFlags::NONE,
    )
    .await
    .ok()?;
    Some(glib::VariantDict::new(Some(&all.child_value(0))))
}

pub fn dict_string(dict: &glib::VariantDict, key: &str) -> String {
    dict.lookup::<String>(key)
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// gnome-software's offline update state (endSessionDialog.js
/// `_getUpdateState`), or `None` when gnome-software is not running
/// (it is never started for the dialog).
pub async fn offline_update_state(bus: &gio::DBusConnection) -> Option<UpdateState> {
    let state = call(
        bus,
        SOFTWARE,
        OFFLINE_UPDATES_PATH,
        OFFLINE_UPDATES_IFACE,
        "GetState",
        None,
        gio::DBusCallFlags::NO_AUTO_START,
    )
    .await;
    match state {
        Ok(state) => Some(UpdateState::parse(
            &state.child_value(0).get::<String>().unwrap_or_default(),
        )),
        Err(e)
            if e.matches(gio::DBusError::ServiceUnknown)
                || e.matches(gio::DBusError::NameHasNoOwner) =>
        {
            None
        }
        Err(e) => {
            // GNOME keeps the proxy and treats the state as neither.
            eprintln!("{NAME}: Failed to get update info from gnome-software: {e}");
            Some(UpdateState::None)
        }
    }
}

/// Tell gnome-software what follows the offline update
/// (`_setPostUpdateAction`); whether it took.
pub async fn set_post_update_action(bus: &gio::DBusConnection, action: &str) -> bool {
    let set = call(
        bus,
        SOFTWARE,
        OFFLINE_UPDATES_PATH,
        OFFLINE_UPDATES_IFACE,
        "SetAction",
        Some((action,).to_variant()),
        gio::DBusCallFlags::NO_AUTO_START,
    )
    .await;
    if let Err(e) = &set {
        eprintln!("{NAME}: offline update SetAction({action}): {e}");
    }
    set.is_ok()
}

/// `_triggerOfflineUpdateCancel`.
pub async fn cancel_offline_update(bus: &gio::DBusConnection) {
    if let Err(e) = call(
        bus,
        SOFTWARE,
        OFFLINE_UPDATES_PATH,
        OFFLINE_UPDATES_IFACE,
        "Cancel",
        None,
        gio::DBusCallFlags::NO_AUTO_START,
    )
    .await
    {
        eprintln!("{NAME}: offline update Cancel: {e}");
    }
}

/// Tell gnome-software what `plan` says of a confirmation about to go out
/// as `signal`. The signal to send: installing reboots, and gnome-software
/// powers off once the update is in.
pub async fn tell_updates(
    bus: &gio::DBusConnection,
    plan: PostUpdate,
    signal: &'static str,
) -> &'static str {
    match plan {
        PostUpdate::Nothing => {}
        PostUpdate::SetAction(action) => {
            set_post_update_action(bus, action).await;
        }
        PostUpdate::ShutdownAfterInstall => {
            if set_post_update_action(bus, "shutdown").await {
                return "ConfirmedReboot";
            }
        }
        PostUpdate::Cancel => cancel_offline_update(bus).await,
    }
    signal
}

/// A user as AccountsService knows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// `act_user_get_real_name`.
    pub real_name: String,
    /// The avatar file, when there is one.
    pub icon: Option<String>,
}

/// AccountsService's current record of `user_name` at `path`.
pub async fn account(system: &gio::DBusConnection, path: &str, user_name: &str) -> Option<Account> {
    let user = properties(system, ACCOUNTS, path, ACCOUNTS_USER).await?;
    let name = dict_string(&user, "UserName");
    Some(Account {
        real_name: real_name(
            &dict_string(&user, "RealName"),
            if name.is_empty() { user_name } else { &name },
        ),
        icon: Some(dict_string(&user, "IconFile"))
            .filter(|icon| std::path::Path::new(icon).is_file()),
    })
}

/// A user followed in AccountsService, as libaccountsservice follows an
/// `ActUser`, until dropped.
pub struct FollowedAccount {
    system: gio::DBusConnection,
    user_name: String,
    changed: Box<dyn Fn(Option<Account>)>,
    /// `None` until the user is found.
    pub signal: RefCell<Option<gio::SignalSubscription>>,
    /// A read of the record is out.
    reading: Cell<bool>,
    /// The record changed since that read was sent.
    stale: Cell<bool>,
}

impl FollowedAccount {
    /// Read the record at `path` and hand it on. One read is out at a
    /// time, so an older record never lands after a newer one; a change
    /// meanwhile reads once more.
    pub fn read(self: &Rc<Self>, path: &str) {
        if self.reading.replace(true) {
            self.stale.set(true);
            return;
        }
        let (weak, path) = (Rc::downgrade(self), path.to_owned());
        let (system, user_name) = (self.system.clone(), self.user_name.clone());
        glib::spawn_future_local(async move {
            loop {
                let account = account(&system, &path, &user_name).await;
                let Some(me) = weak.upgrade() else {
                    return;
                };
                (me.changed)(account);
                if !me.stale.replace(false) {
                    me.reading.set(false);
                    return;
                }
            }
        });
    }
}

/// Hand `changed` the account of `user_name`, or `None` while the user is
/// not loaded (AccountsService absent or the user unknown), and again on
/// every `Changed` AccountsService emits for them. Returns at once;
/// `changed` hears nothing more once the returned account is dropped.
pub fn follow_account(
    system: &gio::DBusConnection,
    user_name: &str,
    changed: impl Fn(Option<Account>) + 'static,
) -> Rc<FollowedAccount> {
    let followed = Rc::new(FollowedAccount {
        system: system.clone(),
        user_name: user_name.to_owned(),
        changed: Box::new(changed),
        signal: RefCell::new(None),
        reading: Cell::new(false),
        stale: Cell::new(false),
    });
    let weak = Rc::downgrade(&followed);
    let (system, user_name) = (system.clone(), user_name.to_owned());
    glib::spawn_future_local(async move {
        let found = call(
            &system,
            ACCOUNTS,
            "/org/freedesktop/Accounts",
            ACCOUNTS,
            "FindUserByName",
            Some((user_name,).to_variant()),
            gio::DBusCallFlags::NONE,
        )
        .await
        .ok()
        .and_then(|found| found.child_value(0).str().map(str::to_owned));
        let Some(me) = weak.upgrade() else {
            return;
        };
        let Some(path) = found else {
            (me.changed)(None);
            return;
        };
        // Subscribed before the first read, so no change falls in between.
        let object = path.clone();
        *me.signal.borrow_mut() = Some(system.subscribe_to_signal(
            Some(ACCOUNTS),
            Some(ACCOUNTS_USER),
            Some("Changed"),
            Some(&path),
            None,
            gio::DBusSignalFlags::NONE,
            move |_| {
                if let Some(me) = weak.upgrade() {
                    me.read(&object);
                }
            },
        ));
        me.read(&path);
    });
    followed
}

/// This process's logind session id (loginManager.js
/// `getCurrentSessionProxy`): `XDG_SESSION_ID`, else the session of
/// this PID.
pub async fn own_session_id(system: &gio::DBusConnection) -> Option<String> {
    if let Some(id) = std::env::var("XDG_SESSION_ID")
        .ok()
        .filter(|id| !id.is_empty())
    {
        return Some(id);
    }
    let path = call(
        system,
        LOGIND,
        MANAGER_PATH,
        MANAGER_IFACE,
        "GetSessionByPID",
        Some((std::process::id(),).to_variant()),
        gio::DBusCallFlags::NONE,
    )
    .await
    .ok()?
    .child_value(0);
    let session = properties(
        system,
        LOGIND,
        path.str()?,
        "org.freedesktop.login1.Session",
    )
    .await?;
    Some(dict_string(&session, "Id"))
}

/// Another user's logind session, as the dialog lists it.
pub struct OtherSession {
    pub user_name: String,
    pub remote: bool,
    /// logind's `Type`.
    pub kind: String,
}

/// The other users' sessions (endSessionDialog.js `_loadSessions`), at
/// most [`MAX_USERS_IN_SESSION_DIALOG`].
pub async fn other_sessions(system: &gio::DBusConnection) -> Vec<OtherSession> {
    let Some(own) = own_session_id(system).await else {
        return Vec::new();
    };
    let Ok(list) = call(
        system,
        LOGIND,
        MANAGER_PATH,
        MANAGER_IFACE,
        "ListSessions",
        None,
        gio::DBusCallFlags::NONE,
    )
    .await
    else {
        return Vec::new();
    };
    let mut listed = Vec::new();
    for entry in list.child_value(0).iter() {
        let user_name = entry.child_value(2).get::<String>().unwrap_or_default();
        let Some(path) = entry.child_value(4).str().map(str::to_owned) else {
            continue;
        };
        let Some(session) =
            properties(system, LOGIND, &path, "org.freedesktop.login1.Session").await
        else {
            continue;
        };
        if !lists_session(
            &dict_string(&session, "Class"),
            &dict_string(&session, "State"),
            &dict_string(&session, "Id"),
            &own,
        ) {
            continue;
        }
        let remote = session
            .lookup::<bool>("Remote")
            .ok()
            .flatten()
            .unwrap_or(false);
        listed.push(OtherSession {
            user_name,
            remote,
            kind: dict_string(&session, "Type"),
        });
        if listed.len() == MAX_USERS_IN_SESSION_DIALOG {
            break;
        }
    }
    listed
}

/// loginManager.js `canRebootToBootLoaderMenu`.
pub async fn can_reboot_to_boot_loader_menu(system: &gio::DBusConnection) -> bool {
    call(
        system,
        LOGIND,
        MANAGER_PATH,
        MANAGER_IFACE,
        "CanRebootToBootLoaderMenu",
        None,
        gio::DBusCallFlags::NONE,
    )
    .await
    .ok()
    .and_then(|answer| answer.child_value(0).get::<String>())
    .is_some_and(|answer| boot_loader_menu_available(&answer))
}

/// `Open`'s dialog type, seconds to stay open and inhibitor object
/// paths, when the call is `(uuuao)`.
pub fn open_args(params: &glib::Variant) -> Option<(u32, u32, Vec<String>)> {
    if params.type_().as_str() != "(uuuao)" {
        return None;
    }
    let inhibitors = params
        .child_value(3)
        .iter()
        .filter_map(|path| path.str().map(str::to_owned))
        .collect();
    Some((
        params.child_value(0).get()?,
        params.child_value(2).get()?,
        inhibitors,
    ))
}
