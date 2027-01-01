//! `org.gnome.SessionManager` inhibitors, session activity and the end of
//! the session: the part of gnome-session 51's manager that GNOME
//! Settings Daemon's plugins use.
//!
//! The Tuna session starts gnome-settings-daemon's own plugin units
//! (`share/systemd/user/tuna-session.target`). gsd-power reads two manager
//! properties before it arms any idle timer: `InhibitedActions` (no
//! dimming, blanking or automatic suspend while an idle or suspend
//! inhibitor is held) and `SessionIsActive` (only the foreground session
//! dims). gsd-screensaver-proxy forwards `org.freedesktop.ScreenSaver`
//! `Inhibit` to `Inhibit` here with the idle flag. The idle lock honours
//! the same idle inhibitors, as GNOME Shell's screen shield does through
//! gnome-session's presence (an idle inhibitor keeps the session from
//! becoming idle). gsd-media-keys calls `Shutdown` for the power key under
//! `power-button-action` interactive and for its shutdown key, `Reboot`
//! and `Logout(0)` for its reboot and logout keys, and the shell's power
//! menu calls `Suspend`, `Reboot`, `Shutdown` and `Logout(0)` as GNOME
//! Shell 51's `systemActions.js` does; the end-of-session requests open
//! the shell's `org.gnome.SessionManager.EndSessionDialog` as gnome-session
//! does, and its confirmation is carried out here (`Confirmed*` ends the
//! session through logind or this compositor's exit), never in the shell.
//!
//! Semantics follow gnome-session 51 `gsm-manager.c`
//! (`gsm_manager_inhibit`, `_uninhibit`, `_is_inhibited`,
//! `_get_inhibitors`, `update_inhibited_actions`, `_shutdown`, `_reboot`,
//! `_logout`, `_suspend`, `end_session_or_show_shell_dialog`,
//! `handle_end_session_dialog_confirmation`), `gsm-shell.c` (the
//! dialog's `Open(type, 0, 60, inhibitors)` and its answers),
//! `gsm-inhibitor.c` (object paths
//! `/org/gnome/SessionManager/Inhibitor<serial>`, removal when the
//! caller's bus name vanishes) and `gsm-systemd.c` (the logind session's
//! `Active` and `LockedHint`; `PowerOff(true)`/`Reboot(true)`;
//! `SuspendWithFlags(SD_LOGIND_SKIP_INHIBITORS)`). gnome-session asks its
//! registered clients before the dialog (QueryEndSession): `RegisterClient`
//! exports `/org/gnome/SessionManager/Client<N>` (`Client` and
//! `ClientPrivate`), the manager sends the registering caller
//! `QueryEndSession(flags)` and waits up to one second for its
//! `EndSessionResponse(is_ok, reason)`; a refusal joins the dialog's
//! inhibitor list (`Inhibitor.GetClientId` names the client), and a
//! cancelled request sends `CancelEndSession`. A confirmed end that
//! really ends this session runs gnome-session's END_SESSION and EXIT
//! phases (`start_phase`, `do_phase_end_session`, `do_phase_exit`):
//! `SessionOver`, then `EndSession(flags)` to every client (forceful
//! after the dialog, as `handle_end_session_dialog_confirmation` sets
//! `logout_mode = FORCE`) and a wait of up to ten seconds for all their
//! `EndSessionResponse`s, then `Stop`; only then is the compositor's exit
//! asked. Only a logout runs these phases: a power off or restart keeps
//! the `QueryEndSession` round and leaves the rest to logind (see
//! `really_ends`). While the session ends `IsSessionRunning` is
//! false and `RegisterClient` fails `NotInRunning`. `Initialized`
//! (gnome-session-ctl `--signal-init`, from
//! `gnome-session-initialized.target`) moves the session from
//! initialization to running and sends `SessionRunning`; a second call
//! fails `NotInInitialization`. Unlike gnome-session, nothing waits for
//! it: Tuna's session starts with the compositor, so the power menu works
//! in sessions (the nested preview, proofs) that never signal it.
//! `UnregisterClient` always succeeds, as gnome-session 51 ignores it.
//! Unlike gnome-session, a caller cannot size the manager's state (#1472):
//! `RegisterClient` refuses long ids and more than
//! [`MAX_CLIENTS_PER_SENDER`] clients per caller, a refusal's reason is cut
//! to [`MAX_TEXT_BYTES`], and an answer goes with its client.
//! App relaunch ([`crate::app_restore`], #1634) is on by default, through
//! `org.tuna.desktop.session app-restore`: `RestoreSupported` is true, so
//! GNOME Settings shows "Reopen Windows After Login", and gnome-session
//! 51's private `RegisterRestore`, `UnregisterRestore` and
//! `DeletedInstanceIds` are served. While it is off `RestoreSupported` is
//! false, as gnome-session 51 sets it ("For GNOME 50, we've disabled the
//! save/restore feature", `_gsm_manager_set_active_session`), those methods
//! answer `UnknownMethod`, and window restoration is only what clients opt
//! into through `xdg_session_manager_v1` ([`crate::xdg_session`]). The `org.gnome.SessionManager.Client`
//! interface gnome-session 51 no longer exports stays for older callers.
//! `CanShutdown` answers as gnome-session 51 does: false under
//! `disable-log-out`, otherwise whether logind can stop the machine.
//! The logout and suspend flags also hold gnome-session's weak logind
//! inhibitor ([`crate::session_system_inhibitor`]). `SessionIsLocked` is
//! logind's `LockedHint`, which the compositor's own lock sets
//! ([`crate::logind_session`]); gsd-usb-protection admits a keyboard
//! plugged in while it is true. Not provided:
//! presence, `Setenv`/`GetLocale`/
//! `InitializationError` (only gnome-session's own leader and
//! initialization helpers call them), `*RebootToFirmwareSetup` (the
//! shell asks logind directly), the `SessionName`/`Renderer`/`SessionClass`
//! properties.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_lite::StreamExt;

use zbus::object_server::SignalEmitter;
use zbus::{interface, ObjectServer};

mod save_restore_portal;
use save_restore_portal::SaveRestorePortal;

pub const NAME: &str = "org.gnome.SessionManager";
pub const PATH: &str = "/org/gnome/SessionManager";
const INHIBITOR_PREFIX: &str = "/org/gnome/SessionManager/Inhibitor";
const CLIENT_PREFIX: &str = "/org/gnome/SessionManager/Client";
const CLIENT_PRIVATE_IFACE: &str = "org.gnome.SessionManager.ClientPrivate";
/// How long a registered client has to answer `QueryEndSession`; one
/// that stays silent does not object.
const QUERY_TIMEOUT: Duration = Duration::from_secs(1);
/// `GsmClientEndSessionFlag`: the forceful bit.
const END_FLAG_FORCEFUL: u32 = 1;
/// How long the clients have to answer `EndSession` before the session
/// ends anyway (`do_phase_end_session`'s ten-second phase timeout).
const END_SESSION_TIMEOUT: Duration = Duration::from_secs(10);

/// The clients one bus connection may hold; an app or gsd plugin
/// registers one.
const MAX_CLIENTS_PER_SENDER: usize = 32;
/// The longest app id, startup id and `EndSessionResponse` reason kept.
const MAX_TEXT_BYTES: usize = 1024;

/// `GsmManagerPhase`, as far as Tuna has one: gnome-session's
/// APPLICATION phase (starting autostart apps) is the compositor's own
/// session start, so it folds into RUNNING, and the QUERY_END_SESSION
/// round is the end-session request itself.
pub const PHASE_INITIALIZATION: u8 = 0;
pub const PHASE_RUNNING: u8 = 1;
pub const PHASE_END_SESSION: u8 = 2;
pub const PHASE_EXIT: u8 = 3;

/// `GsmInhibitorFlag` (gnome-session 51 `gsm-inhibitor-flag.h`).
pub const FLAG_LOGOUT: u32 = 1 << 0;
pub const FLAG_SWITCH_USER: u32 = 1 << 1;
pub const FLAG_SUSPEND: u32 = 1 << 2;
pub const FLAG_IDLE: u32 = 1 << 3;
pub const FLAG_AUTOMOUNT: u32 = 1 << 4;

/// One held inhibitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inhibitor {
    pub path: String,
    pub cookie: u32,
    pub app_id: String,
    pub reason: String,
    pub flags: u32,
    /// Unique name of the caller; the inhibitor goes when it does.
    pub bus_name: String,
}

/// A client registered through `RegisterClient` (`gsm-dbus-client.c`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Client {
    pub path: String,
    pub app_id: String,
    pub startup_id: String,
    /// Unique name of the registering caller; QueryEndSession goes to it
    /// and the client goes when it leaves the bus.
    pub bus_name: String,
}

/// The inhibitor store, without D-Bus.
#[derive(Debug)]
pub struct Registry {
    inhibitors: Vec<Inhibitor>,
    clients: Vec<Client>,
    /// `EndSessionResponse(is_ok, reason)` of the registered clients, by
    /// client path; an answer goes with its client.
    answers: HashMap<String, (bool, String)>,
    next_client: u32,
    /// `inhibitor_serial` in `gsm-inhibitor.c`: starts at 1, back to 1
    /// when it would turn negative as a signed 32-bit integer.
    next_serial: u32,
    seed: u64,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            inhibitors: Vec::new(),
            clients: Vec::new(),
            answers: HashMap::new(),
            next_client: 1,
            next_serial: 1,
            seed: std::collections::hash_map::RandomState::new()
                .build_hasher()
                .finish(),
        }
    }
}

impl Registry {
    /// `gsm_manager_inhibit`: an empty reason or zero flags is refused
    /// with gnome-session's messages; the app id may be empty.
    pub fn inhibit(
        &mut self,
        app_id: &str,
        reason: &str,
        flags: u32,
        bus_name: &str,
    ) -> Result<Inhibitor, &'static str> {
        if reason.is_empty() {
            return Err("Reason not specified");
        }
        if flags == 0 {
            return Err("Invalid inhibit flags");
        }
        let inhibitor = Inhibitor {
            path: self.next_inhibitor_path(),
            cookie: self.unique_cookie(),
            app_id: app_id.to_owned(),
            reason: reason.to_owned(),
            flags,
            bus_name: bus_name.to_owned(),
        };
        self.inhibitors.push(inhibitor.clone());
        Ok(inhibitor)
    }

    fn next_inhibitor_path(&mut self) -> String {
        let serial = self.next_serial;
        self.next_serial = if serial >= i32::MAX as u32 {
            1
        } else {
            serial + 1
        };
        format!("{INHIBITOR_PREFIX}{serial}")
    }

    /// A registered client's refusal of the end of the session, shown in
    /// the dialog like an inhibitor (gnome-session turns the objection
    /// of `EndSessionResponse(false, reason)` into one). It is not held:
    /// it lasts for the one request.
    pub fn objection(&mut self, client: &Client, reason: &str) -> Inhibitor {
        Inhibitor {
            path: self.next_inhibitor_path(),
            cookie: 0,
            app_id: client.app_id.clone(),
            reason: reason.to_owned(),
            flags: FLAG_LOGOUT,
            bus_name: client.bus_name.clone(),
        }
    }

    /// `gsm_manager_register_client`: a client path `Client<N>`; an
    /// empty startup id is generated. Ids longer than [`MAX_TEXT_BYTES`]
    /// and more than [`MAX_CLIENTS_PER_SENDER`] clients are refused.
    pub fn register_client(
        &mut self,
        app_id: &str,
        startup_id: &str,
        bus_name: &str,
    ) -> Result<Client, &'static str> {
        if app_id.len() > MAX_TEXT_BYTES || startup_id.len() > MAX_TEXT_BYTES {
            return Err("Unable to register client: id too long");
        }
        let held = self.clients.iter().filter(|c| c.bus_name == bus_name);
        if held.count() >= MAX_CLIENTS_PER_SENDER {
            return Err("Unable to register client: too many clients");
        }
        let serial = self.next_client;
        self.next_client = if serial >= i32::MAX as u32 {
            1
        } else {
            serial + 1
        };
        let client = Client {
            path: format!("{CLIENT_PREFIX}{serial}"),
            app_id: app_id.to_owned(),
            startup_id: if startup_id.is_empty() {
                format!("tuna-{serial}")
            } else {
                startup_id.to_owned()
            },
            bus_name: bus_name.to_owned(),
        };
        self.clients.push(client.clone());
        Ok(client)
    }

    /// `gsm_manager_unregister_client`: only the registering caller.
    pub fn unregister_client(&mut self, path: &str, bus_name: &str) -> Option<Client> {
        let at = self
            .clients
            .iter()
            .position(|c| c.path == path && c.bus_name == bus_name)?;
        self.answers.remove(path);
        Some(self.clients.remove(at))
    }

    /// Keep `client`'s `EndSessionResponse`, its reason cut to
    /// [`MAX_TEXT_BYTES`]; nothing is kept for a client already gone.
    fn answer(&mut self, client: &Client, is_ok: bool, reason: &str) {
        if self.clients.contains(client) {
            let reason = &reason[..reason.floor_char_boundary(MAX_TEXT_BYTES)];
            self.answers
                .insert(client.path.clone(), (is_ok, reason.to_owned()));
        }
    }

    /// Those of `asked` still registered that have not answered.
    fn unanswered(&self, asked: &[Client]) -> Vec<Client> {
        asked
            .iter()
            .filter(|c| !self.answers.contains_key(&c.path) && self.clients.contains(c))
            .cloned()
            .collect()
    }

    /// Forget earlier answers and return the clients to ask.
    fn ask_clients(&mut self) -> Vec<Client> {
        self.answers.clear();
        self.clients.clone()
    }

    pub fn clients(&self) -> Vec<Client> {
        self.clients.clone()
    }

    fn vanished_clients(&mut self, bus_name: &str) -> Vec<Client> {
        let (gone, kept) = std::mem::take(&mut self.clients)
            .into_iter()
            .partition(|c| c.bus_name == bus_name);
        self.clients = kept;
        for client in &gone {
            self.answers.remove(&client.path);
        }
        gone
    }

    /// `_generate_unique_cookie`: random in `[1, G_MAXINT32)`, never one
    /// already held.
    fn unique_cookie(&mut self) -> u32 {
        loop {
            self.seed = self
                .seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let cookie = 1 + ((self.seed >> 33) as u32) % (i32::MAX as u32 - 1);
            if !self.inhibitors.iter().any(|i| i.cookie == cookie) {
                return cookie;
            }
        }
    }

    /// `gsm_manager_uninhibit`: any caller may release any cookie.
    pub fn uninhibit(&mut self, cookie: u32) -> Option<Inhibitor> {
        let at = self.inhibitors.iter().position(|i| i.cookie == cookie)?;
        Some(self.inhibitors.remove(at))
    }

    /// A caller left the bus: drop everything it held.
    pub fn vanished(&mut self, bus_name: &str) -> Vec<Inhibitor> {
        let (gone, kept) = std::mem::take(&mut self.inhibitors)
            .into_iter()
            .partition(|i| i.bus_name == bus_name);
        self.inhibitors = kept;
        gone
    }

    /// `gsm_manager_is_inhibited`: any held inhibitor sharing a flag.
    pub fn is_inhibited(&self, flags: u32) -> bool {
        self.inhibitors.iter().any(|i| i.flags & flags != 0)
    }

    /// `InhibitedActions`: the union of every held inhibitor's flags.
    pub fn inhibited_actions(&self) -> u32 {
        self.inhibitors.iter().fold(0, |all, i| all | i.flags)
    }

    pub fn paths(&self) -> Vec<String> {
        self.inhibitors.iter().map(|i| i.path.clone()).collect()
    }

    fn holds(&self, bus_name: &str) -> bool {
        self.inhibitors.iter().any(|i| i.bus_name == bus_name)
            || self.clients.iter().any(|c| c.bus_name == bus_name)
    }
}

/// What the compositor loop reads: the published `InhibitedActions`.
#[derive(Debug, Clone, Default)]
pub struct Share {
    inhibited: Arc<AtomicU32>,
    /// Pinged when the published actions change (#503): the loop does not
    /// poll them, and an idle inhibitor taken or dropped changes what is
    /// drawn (a blanked screen lights again).
    wake: crate::wake::Wake,
    /// gnome-session's weak logind inhibitor follows every change
    /// ([`crate::session_system_inhibitor`]).
    system: Arc<std::sync::OnceLock<std::sync::mpsc::Sender<u32>>>,
}

impl Share {
    /// An idle inhibitor is held (Tuna's idle lock and fade wait).
    pub fn idle_inhibited(&self) -> bool {
        self.inhibited.load(Ordering::Acquire) & FLAG_IDLE != 0
    }

    pub(crate) fn set_wake(&self, wake: &crate::wake::Wake) {
        self.wake.connect(wake);
    }

    /// Publish `actions`; whether they changed. A change wakes the loop
    /// after it is published.
    fn publish(&self, actions: u32) -> bool {
        let changed = self.inhibited.swap(actions, Ordering::AcqRel) != actions;
        if changed {
            self.wake.signal();
            if let Some(system) = self.system.get() {
                let _ = system.send(actions);
            }
        }
        changed
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.gnome.SessionManager")]
enum ManagerError {
    /// `GSM_MANAGER_ERROR_GENERAL`.
    GeneralError(String),
    /// `GSM_MANAGER_ERROR_NOT_IN_INITIALIZATION`.
    NotInInitialization(String),
    /// `GSM_MANAGER_ERROR_NOT_IN_RUNNING`.
    NotInRunning(String),
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.gnome.SessionManager.Inhibitor")]
enum InhibitorError {
    /// `GSM_INHIBITOR_ERROR_NOT_SET`: D-Bus callers have no client id.
    NotSet(String),
}

/// App relaunch (#1634): the switch, the relaunch store and what it
/// reads (tests pin the desktop-file lookup and `save-restore`).
#[derive(Clone)]
struct Restore {
    state: Arc<Mutex<RestoreState>>,
    has_desktop_file: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    save_restore: Arc<dyn Fn() -> bool + Send + Sync>,
    /// The end of the session was asked for, and not cancelled.
    ending: Arc<AtomicBool>,
}

struct RestoreState {
    enabled: bool,
    store: crate::app_restore::AppStore,
    /// Where the store is written; none until the manager owns its name.
    path: Option<std::path::PathBuf>,
}

impl Restore {
    /// Off: `RestoreSupported` false, the methods unknown.
    #[cfg(test)]
    fn disabled() -> Self {
        Self::new(false)
    }

    fn new(enabled: bool) -> Self {
        Self {
            state: Arc::new(Mutex::new(RestoreState {
                enabled,
                store: Default::default(),
                path: None,
            })),
            has_desktop_file: Arc::new(|app_id| crate::app_restore::desktop_file(app_id).is_some()),
            save_restore: Arc::new(|| {
                read_setting(
                    crate::app_restore::DESKTOP_SESSION_SCHEMA,
                    crate::app_restore::KEY_SAVE_RESTORE,
                )
                .unwrap_or(true)
            }),
            ending: Arc::default(),
        }
    }

    fn enabled(&self) -> bool {
        self.state.lock().map(|s| s.enabled).unwrap_or(false)
    }

    /// Read the store at `path` and log in (relaunch or recover what the
    /// last session left); returns the instances to relaunch.
    fn attach(&self, path: std::path::PathBuf) -> Vec<(String, String)> {
        let Ok(mut state) = self.state.lock() else {
            return Vec::new();
        };
        let mut store = crate::app_restore::AppStore::load(&path);
        let relaunch = store.login(state.enabled);
        if let Err(e) = store.save(&path) {
            eprintln!("tuna-compositor: app sessions: {}: {e}", path.display());
        }
        state.store = store;
        state.path = Some(path);
        relaunch
    }

    /// Apply `change` to the store when the switch is on; write it when
    /// the change says it changed something.
    fn change<T>(
        &self,
        change: impl FnOnce(&mut crate::app_restore::AppStore) -> (T, bool),
    ) -> Option<T> {
        let mut state = self.state.lock().ok()?;
        if !state.enabled {
            return None;
        }
        let (value, changed) = change(&mut state.store);
        if changed {
            if let Some(path) = &state.path {
                if let Err(e) = state.store.save(path) {
                    eprintln!("tuna-compositor: app sessions: {}: {e}", path.display());
                }
            }
        }
        Some(value)
    }

    /// The end of the session was asked for. Returns whether it already was.
    fn seal(&self) -> bool {
        let ending = self.ending.swap(true, Ordering::AcqRel);
        crate::window_memory::set_ending(true);
        self.change(|store| {
            store.seal();
            ((), true)
        });
        ending
    }

    /// It was cancelled.
    fn unseal(&self) {
        self.ending.store(false, Ordering::Release);
        crate::window_memory::set_ending(false);
        self.change(|store| {
            store.unseal();
            ((), true)
        });
    }

    /// It was confirmed: with `save-restore` false nothing comes back.
    /// Returns whether the saved apps do.
    async fn confirm(&self) -> bool {
        if !self.enabled() {
            return false;
        }
        let save_restore = self.save_restore.clone();
        if off_executor(move || save_restore()).await.unwrap_or(true) {
            return true;
        }
        eprintln!("tuna-compositor: session manager: save-restore is off: saved apps discarded");
        self.change(|store| {
            store.discard();
            ((), true)
        });
        false
    }
}

/// What the `RegisterRestore` family answers when it does not succeed.
#[derive(Debug)]
enum RestoreError {
    /// The switch is off: the methods do not exist, as before #1634, and
    /// GTK carries on without a session manager.
    Unsupported(&'static str),
    /// `GSM_MANAGER_ERROR_GENERAL`.
    General(String),
}

impl zbus::DBusError for RestoreError {
    fn create_reply(&self, call: &zbus::message::Header<'_>) -> zbus::Result<zbus::Message> {
        zbus::Message::error(call, self.name()).build(&(self.description().unwrap_or(""),))
    }

    fn name(&self) -> zbus::names::ErrorName<'_> {
        zbus::names::ErrorName::from_static_str_unchecked(match self {
            RestoreError::Unsupported(_) => "org.freedesktop.DBus.Error.UnknownMethod",
            RestoreError::General(_) => "org.gnome.SessionManager.GeneralError",
        })
    }

    fn description(&self) -> Option<&str> {
        Some(match self {
            RestoreError::Unsupported(method) => method,
            RestoreError::General(message) => message,
        })
    }
}

impl std::fmt::Display for RestoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use zbus::DBusError;
        write!(f, "{}: {}", self.name(), self.description().unwrap_or(""))
    }
}

impl std::error::Error for RestoreError {}

struct Manager {
    registry: Arc<Mutex<Registry>>,
    /// App relaunch (#1634).
    restore: Restore,
    share: Share,
    /// Atomic so the logind follower never waits for the interface's
    /// write lock behind an end-session request awaiting its dialog.
    active: AtomicBool,
    /// logind's `LockedHint`, atomic as `active` is.
    locked: AtomicBool,
    /// `(disable-log-out, logout-prompt)`, read per request.
    policy: Policy,
    /// Carries out a confirmed or unconfirmed end of the session and
    /// `Suspend` (tests record instead).
    perform: Performer,
    /// Serial of the latest dialog opened: the shell shows one dialog,
    /// so a newer `Open` supersedes an older request still waiting.
    dialogs: Arc<AtomicU64>,
    /// One of the `PHASE_*` values.
    phase: Arc<AtomicU8>,
    /// How long `EndSession` waits for the clients' answers.
    end_timeout: Duration,
    /// Whether carrying out an end really ends this session.
    ends: Ends,
}

/// Whether carrying out `EndSession` ends this session here and now, and
/// so runs the clients through gnome-session's END_SESSION and EXIT
/// phases (`EndSession`, then `Stop`) first.
type Ends = Arc<dyn Fn(EndSession) -> bool + Send + Sync>;

/// Only a logout: the compositor, the session leader, ends itself right
/// after the phases. gnome-session runs them before a power off or
/// restart as well, but then quits whatever logind answers
/// (`gsm_manager_quit`). Tuna's manager is the compositor, which stays up
/// until logind takes the session down, so after a refused power off
/// (or a proof's stub logind) the session would carry on with the
/// clients' answers already acted on: at-spi2-registryd quits on
/// `EndSession` and at-spi-bus-launcher on `Stop`, taking the
/// accessibility stack with them. A power off or restart keeps the
/// `QueryEndSession` round before the dialog; logind stops the rest.
fn really_ends(kind: EndSession) -> bool {
    kind == EndSession::Logout
}

/// Reads the end-session policy: `(locked_down, logout_prompt)`.
type Policy = Arc<dyn Fn() -> (bool, bool) + Send + Sync>;

/// What the manager carries out once nothing (or the dialog) stands in
/// the way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    End(EndSession),
    Suspend,
}

/// Carries out an [`Act`]; blocking, so it runs off the bus runtime.
type Performer = Arc<dyn Fn(Act) + Send + Sync>;

/// The live policy: org.gnome.desktop.lockdown `disable-log-out` and
/// org.gnome.SessionManager `logout-prompt`, GNOME's defaults when unread.
fn read_policy() -> (bool, bool) {
    (
        read_setting(
            crate::lockdown::SCHEMA,
            crate::lockdown::KEY_DISABLE_LOG_OUT,
        )
        .unwrap_or(false),
        read_setting(SESSION_SCHEMA, KEY_LOGOUT_PROMPT).unwrap_or(true),
    )
}

impl Manager {
    async fn set_active(&self, emitter: &SignalEmitter<'_>, active: bool) {
        if self.active.swap(active, Ordering::AcqRel) != active {
            let _ = self.session_is_active_changed(emitter).await;
        }
    }

    async fn set_locked(&self, emitter: &SignalEmitter<'_>, locked: bool) {
        if self.locked.swap(locked, Ordering::AcqRel) != locked {
            let _ = self.session_is_locked_changed(emitter).await;
        }
    }

    fn publish(&self, registry: &Registry) -> bool {
        self.share.publish(registry.inhibited_actions())
    }

    /// Drop everything a caller that left the bus held.
    async fn forget_sender(&self, server: &ObjectServer, emitter: &SignalEmitter<'_>, name: &str) {
        let (gone, gone_clients, changed) = {
            let Ok(mut registry) = self.registry.lock() else {
                return;
            };
            if !registry.holds(name) {
                return;
            }
            let gone = registry.vanished(name);
            let gone_clients = registry.vanished_clients(name);
            (gone, gone_clients, self.publish(&registry))
        };
        retire(server, emitter, &gone).await;
        retire_clients(server, emitter, &gone_clients).await;
        if changed {
            let _ = self.inhibited_actions_changed(emitter).await;
        }
    }

    fn clients_handle(&self, conn: zbus::Connection) -> ClientsHandle {
        ClientsHandle {
            conn,
            registry: self.registry.clone(),
            phase: self.phase.clone(),
            end_timeout: self.end_timeout,
            ends: self.ends.clone(),
            perform: self.perform.clone(),
            restore: self.restore.clone(),
        }
    }

    async fn finish_query(
        &self,
        conn: &zbus::Connection,
        objections: &[Inhibitor],
        confirmed: bool,
        flags: u32,
    ) {
        self.clients_handle(conn.clone())
            .finish(objections, confirmed, flags)
            .await;
    }

    /// gnome-session's QueryEndSession round: every registered client is
    /// sent `QueryEndSession(flags)`; the ones that answer
    /// `EndSessionResponse(false, reason)` within [`QUERY_TIMEOUT`] object.
    /// Each objection is exported as an inhibitor for the dialog.
    async fn query_end_session(&self, conn: &zbus::Connection, flags: u32) -> Vec<Inhibitor> {
        let clients = self
            .registry
            .lock()
            .map(|mut r| r.ask_clients())
            .unwrap_or_default();
        if clients.is_empty() {
            return Vec::new();
        }
        for client in &clients {
            let _ = conn
                .emit_signal(
                    Some(client.bus_name.as_str()),
                    client.path.as_str(),
                    CLIENT_PRIVATE_IFACE,
                    "QueryEndSession",
                    &(flags,),
                )
                .await;
        }
        let deadline = Instant::now() + QUERY_TIMEOUT;
        loop {
            // A client that leaves is no longer waited for.
            let done = self
                .registry
                .lock()
                .map(|r| r.unanswered(&clients).is_empty())
                .unwrap_or(true);
            if done || Instant::now() >= deadline {
                break;
            }
            async_io::Timer::after(Duration::from_millis(10)).await;
        }
        let answers = self
            .registry
            .lock()
            .map(|r| r.answers.clone())
            .unwrap_or_default();
        let mut objections = Vec::new();
        for client in &clients {
            let Some((false, reason)) = answers.get(&client.path) else {
                continue;
            };
            let objection = {
                let Ok(mut registry) = self.registry.lock() else {
                    continue;
                };
                registry.objection(client, reason)
            };
            let _ = conn
                .object_server()
                .at(
                    objection.path.as_str(),
                    InhibitorNode(objection.clone(), Some(client.path.clone())),
                )
                .await;
            objections.push(objection);
        }
        objections
    }

    /// `Shutdown`, `Reboot` and `Logout`: gnome-session 51
    /// `gsm_manager_shutdown`, `_reboot`, `_logout` then
    /// `end_session_or_show_shell_dialog`; the shell's confirmation is
    /// `handle_end_session_dialog_confirmation`, which ends the session
    /// the shell confirmed (a shutdown it promoted to a reboot reboots).
    async fn end_session(
        &self,
        conn: &zbus::Connection,
        kind: EndSession,
        mode: u32,
    ) -> Result<(), EndSessionError> {
        let (logout_inhibited, mut inhibitors) = self
            .registry
            .lock()
            .map(|r| (r.is_inhibited(FLAG_LOGOUT), r.paths()))
            .unwrap_or_default();
        let policy = self.policy.clone();
        let (locked_down, prompt) = off_executor(move || policy())
            .await
            .unwrap_or((false, true));
        let mut route = route(mode, locked_down, prompt, logout_inhibited)?;
        // gnome-session seals its relaunch store as the end of the session
        // is asked for: apps quitting from here on are saved as running.
        self.restore.seal();
        save_restore_portal::request_saves(conn).await;
        // A forced logout never asks; otherwise each registered client is
        // asked first, and an objection shows the dialog.
        let flags = if mode == LOGOUT_MODE_FORCE {
            END_FLAG_FORCEFUL
        } else {
            0
        };
        let objections = if mode == LOGOUT_MODE_FORCE {
            Vec::new()
        } else {
            self.query_end_session(conn, flags).await
        };
        if !objections.is_empty() {
            route = Route::Dialog;
            inhibitors.extend(objections.iter().map(|o| o.path.clone()));
        }
        eprintln!("tuna-compositor: session manager: {kind:?} (mode {mode}) -> {route:?}");
        // The nested preview's logind session is the host's: there the
        // session only ends through the dialog.
        if route == Route::Now && logind_session_is_ours() {
            // A forced logout does not wait for the saves it asked for.
            if self.restore.confirm().await && mode != LOGOUT_MODE_FORCE {
                save_restore_portal::saves_done(conn, save_restore_portal::SAVE_TIMEOUT).await;
            }
            self.clients_handle(conn.clone())
                .end_and_perform(kind, flags)
                .await;
            return Ok(());
        }
        let serial = self.dialogs.fetch_add(1, Ordering::AcqRel) + 1;
        let pending = match open_dialog(conn, kind, inhibitors).await {
            Ok(pending) => pending,
            Err(e) => {
                self.finish_query(conn, &objections, false, flags).await;
                return Err(e);
            }
        };
        let latest = self.dialogs.clone();
        let this = self.clients_handle(conn.clone());
        let answered = async move {
            let confirmed = pending.answer().await;
            let confirmed = if latest.load(Ordering::Acquire) != serial {
                eprintln!(
                    "tuna-compositor: session manager: {kind:?} superseded by a newer dialog"
                );
                None
            } else {
                confirmed
            };
            this.finish(&objections, confirmed.is_some(), flags).await;
            let Some(confirmed) = confirmed else {
                eprintln!("tuna-compositor: session manager: {kind:?} cancelled");
                return Err(EndSessionError::Cancelled);
            };
            eprintln!("tuna-compositor: session manager: {confirmed:?} confirmed");
            if this.restore.confirm().await {
                // The apps stayed in use behind the dialog.
                save_restore_portal::request_saves(&this.conn).await;
                save_restore_portal::saves_done(&this.conn, save_restore_portal::SAVE_TIMEOUT)
                    .await;
            }
            // handle_end_session_dialog_confirmation: the confirmed end is
            // forced (`logout_mode = FORCE`).
            this.end_and_perform(confirmed, END_FLAG_FORCEFUL).await;
            Ok(())
        };
        // gsm_manager_logout replies at once; Shutdown and Reboot answer
        // when the end of the session is confirmed or cancelled.
        if kind == EndSession::Logout {
            zruntime::spawn(async move {
                let _ = answered.await;
            })
            .detach();
            return Ok(());
        }
        answered.await
    }
}

#[interface(name = "org.gnome.SessionManager")]
impl Manager {
    /// The four wire arguments plus zbus's injected header, connection, server and emitter.
    #[allow(clippy::too_many_arguments)]
    async fn inhibit(
        &self,
        app_id: &str,
        _toplevel_xid: u32,
        reason: &str,
        flags: u32,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<u32, ManagerError> {
        let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
        let (inhibitor, changed) = {
            let mut registry = self
                .registry
                .lock()
                .map_err(|_| ManagerError::GeneralError("inhibitor store unavailable".into()))?;
            let inhibitor = registry
                .inhibit(app_id, reason, flags, &sender)
                .map_err(|e| ManagerError::GeneralError(e.into()))?;
            (inhibitor, self.publish(&registry))
        };
        let path = inhibitor.path.clone();
        let cookie = inhibitor.cookie;
        let _ = server
            .at(path.as_str(), InhibitorNode(inhibitor, None))
            .await;
        if let Ok(path) = zbus::ObjectPath::try_from(path.as_str()) {
            let _ = Manager::inhibitor_added(&emitter, path).await;
        }
        if changed {
            let _ = self.inhibited_actions_changed(&emitter).await;
        }
        if has_left(conn, &sender).await {
            self.forget_sender(server, &emitter, &sender).await;
            let _ = server.remove::<InhibitorNode, _>(path.as_str()).await;
        }
        Ok(cookie)
    }

    async fn uninhibit(
        &self,
        cookie: u32,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), ManagerError> {
        let (gone, changed) = {
            let mut registry = self
                .registry
                .lock()
                .map_err(|_| ManagerError::GeneralError("inhibitor store unavailable".into()))?;
            let gone = registry.uninhibit(cookie).ok_or_else(|| {
                ManagerError::GeneralError("Unable to uninhibit: Invalid cookie".into())
            })?;
            (gone, self.publish(&registry))
        };
        retire(server, &emitter, &[gone]).await;
        if changed {
            let _ = self.inhibited_actions_changed(&emitter).await;
        }
        Ok(())
    }

    /// `gsm_manager_register_client`: the caller gets a client object
    /// and is asked `QueryEndSession` before the end of the session.
    async fn register_client(
        &self,
        app_id: &str,
        startup_id: &str,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<zbus::OwnedObjectPath, ManagerError> {
        // gnome-session refuses new clients once the session is ending.
        if self.phase.load(Ordering::Acquire) >= PHASE_END_SESSION {
            return Err(ManagerError::NotInRunning(
                "Unable to register client".into(),
            ));
        }
        let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
        let client = self
            .registry
            .lock()
            .map_err(|_| ManagerError::GeneralError("client store unavailable".into()))?
            .register_client(app_id, startup_id, &sender)
            .map_err(|e| ManagerError::GeneralError(e.into()))?;
        let path = client.path.clone();
        let _ = server.at(path.as_str(), ClientNode(client.clone())).await;
        let _ = server
            .at(
                path.as_str(),
                ClientPrivateNode {
                    client,
                    registry: self.registry.clone(),
                },
            )
            .await;
        if let Ok(added) = zbus::ObjectPath::try_from(path.as_str()) {
            let _ = Manager::client_added(&emitter, added).await;
        }
        if has_left(conn, &sender).await {
            self.forget_sender(server, &emitter, &sender).await;
            let _ = server.remove::<ClientNode, _>(path.as_str()).await;
            let _ = server.remove::<ClientPrivateNode, _>(path.as_str()).await;
        }
        zbus::OwnedObjectPath::try_from(path)
            .map_err(|_| ManagerError::GeneralError("bad client path".into()))
    }

    /// gnome-session 51 answers every `UnregisterClient` ("ignoring"):
    /// a daemon unregistering on its way out never sees an error. The
    /// caller's own client is dropped here; it would go with its bus
    /// name anyway.
    async fn unregister_client(
        &self,
        client_id: zbus::ObjectPath<'_>,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) {
        let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
        let gone = self
            .registry
            .lock()
            .ok()
            .and_then(|mut r| r.unregister_client(client_id.as_str(), &sender));
        if let Some(gone) = gone {
            retire_clients(server, &emitter, &[gone]).await;
        }
    }

    /// `gsm_manager_initialized`: gnome-session-ctl `signal-init`
    /// (`gnome-session-initialized.target`) says the session's services
    /// are up; the session starts running and `SessionRunning` goes out.
    /// A second call, or one after the session ended, is refused.
    async fn initialized(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), ManagerError> {
        match self.phase.compare_exchange(
            PHASE_INITIALIZATION,
            PHASE_RUNNING,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => {
                let _ = Manager::session_running(&emitter).await;
                Ok(())
            }
            Err(PHASE_RUNNING) => Err(ManagerError::NotInInitialization(
                "Systemd initialization was already signaled".into(),
            )),
            Err(_) => Err(ManagerError::NotInInitialization(
                "Initialized interface is only available during startup".into(),
            )),
        }
    }

    /// `gsm_manager_is_session_running`: from `Initialized` until the
    /// end of the session begins.
    fn is_session_running(&self) -> bool {
        self.phase.load(Ordering::Acquire) == PHASE_RUNNING
    }

    fn get_clients(&self) -> Vec<zbus::OwnedObjectPath> {
        self.registry
            .lock()
            .map(|r| r.clients())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|c| zbus::OwnedObjectPath::try_from(c.path).ok())
            .collect()
    }

    fn is_inhibited(&self, flags: u32) -> bool {
        self.registry
            .lock()
            .map(|r| r.is_inhibited(flags))
            .unwrap_or(false)
    }

    fn get_inhibitors(&self) -> Vec<zbus::OwnedObjectPath> {
        self.registry
            .lock()
            .map(|r| r.paths())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|p| zbus::OwnedObjectPath::try_from(p).ok())
            .collect()
    }

    /// gnome-session 51 `Shutdown`: the end-session dialog, or a direct
    /// power off when `logout-prompt` is off and nothing inhibits logout.
    async fn shutdown(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> Result<(), EndSessionError> {
        self.end_session(conn, EndSession::Shutdown, LOGOUT_MODE_NORMAL)
            .await
    }

    /// gnome-session 51 `Reboot`.
    async fn reboot(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> Result<(), EndSessionError> {
        self.end_session(conn, EndSession::Reboot, LOGOUT_MODE_NORMAL)
            .await
    }

    /// gnome-session 51 `Logout(mode)`: 0 normal, 1 no confirmation,
    /// 2 forced.
    async fn logout(
        &self,
        mode: u32,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> Result<(), EndSessionError> {
        self.end_session(conn, EndSession::Logout, mode).await
    }

    /// gnome-session 51 `Suspend` (`gsm_manager_suspend`): logind's
    /// `SuspendWithFlags(SD_LOGIND_SKIP_INHIBITORS)`, then the reply,
    /// whatever logind answered. GNOME Shell 51's power menu suspends
    /// through this, and its `PrepareForSleep` lock follows.
    async fn suspend(&self) {
        let perform = self.perform.clone();
        off_executor(move || perform(Act::Suspend)).await;
    }

    /// gnome-session 51 `CanShutdown` (`gsm_manager_can_shutdown`): false
    /// while `disable-log-out` is set, otherwise whether logind can power
    /// off, reboot, suspend or hibernate. GNOME Shell's power menu and
    /// administrators' scripts read it to learn that the policy refuses.
    async fn can_shutdown(&self) -> bool {
        let policy = self.policy.clone();
        let locked_down = off_executor(move || policy().0).await.unwrap_or(false);
        if locked_down {
            return false;
        }
        let answers = off_executor(logind_can_answers).await.unwrap_or_default();
        can_shutdown(false, &answers)
    }

    #[zbus(property)]
    fn session_is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    #[zbus(property)]
    fn session_is_locked(&self) -> bool {
        self.locked.load(Ordering::Acquire)
    }

    #[zbus(property)]
    fn inhibited_actions(&self) -> u32 {
        self.share.inhibited.load(Ordering::Acquire)
    }

    /// gnome-session 51 reports no app save and restore (false); GNOME
    /// Settings reads this before showing "Reopen Windows After Login".
    /// True only with Tuna's `app-restore` switch on (#1634).
    #[zbus(property)]
    fn restore_supported(&self) -> bool {
        self.restore.enabled()
    }

    /// gnome-session 51 `gsm_manager_register_restore`: an app that saves
    /// its state asks which instance it is and why it starts (reason,
    /// instance id, ids whose state it should delete). GTK passes an empty
    /// bus name: the caller's own is watched then.
    async fn register_restore(
        &self,
        app_id: &str,
        dbus_name: &str,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> Result<(u32, String, Vec<String>), RestoreError> {
        let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
        let name = if dbus_name.is_empty() {
            sender
        } else {
            dbus_name.to_owned()
        };
        let has_desktop_file = (self.restore.has_desktop_file)(app_id);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_micros() as i64)
            .unwrap_or(0);
        let answer = self
            .restore
            .change(|store| {
                let answer = store.register(
                    app_id,
                    &name,
                    has_desktop_file,
                    now,
                    &mut crate::app_restore::fresh_instance_id,
                );
                let changed = answer.is_ok();
                (answer, changed)
            })
            .ok_or(RestoreError::Unsupported(
                "No such method “RegisterRestore”",
            ))?;
        match answer {
            Ok((reason, id, cleanup)) => {
                eprintln!(
                    "tuna-compositor: session manager: {app_id} registered for restore as {id} (reason {reason})"
                );
                Ok((reason, id, cleanup))
            }
            Err(crate::app_restore::Refusal::NoDesktopFile) => Err(RestoreError::General(format!(
                "No desktop file for {app_id}: it could not be relaunched"
            ))),
            Err(crate::app_restore::Refusal::BadAppId) => Err(RestoreError::General(format!(
                "Invalid application id {app_id:?}"
            ))),
        }
    }

    /// gnome-session 51 `UnregisterRestore`: the app quit cleanly; its
    /// id is its next launch's. Ignored while the session ends.
    async fn unregister_restore(
        &self,
        app_id: &str,
        instance_id: &str,
    ) -> Result<(), RestoreError> {
        self.restore
            .change(|store| ((), store.unregister(app_id, instance_id)))
            .ok_or(RestoreError::Unsupported(
                "No such method “UnregisterRestore”",
            ))
    }

    /// gnome-session 51 `DeletedInstanceIds`: the app deleted the state of
    /// the ids it was asked to clean up.
    async fn deleted_instance_ids(
        &self,
        app_id: &str,
        ids: Vec<String>,
    ) -> Result<(), RestoreError> {
        self.restore
            .change(|store| ((), store.deleted(app_id, &ids)))
            .ok_or(RestoreError::Unsupported(
                "No such method “DeletedInstanceIds”",
            ))
    }

    /// Sent when `Initialized` starts the session.
    #[zbus(signal)]
    async fn session_running(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// Sent as the end of the session begins (the END_SESSION phase).
    #[zbus(signal)]
    async fn session_over(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn client_added(
        emitter: &SignalEmitter<'_>,
        id: zbus::ObjectPath<'_>,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn client_removed(
        emitter: &SignalEmitter<'_>,
        id: zbus::ObjectPath<'_>,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn inhibitor_added(
        emitter: &SignalEmitter<'_>,
        id: zbus::ObjectPath<'_>,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn inhibitor_removed(
        emitter: &SignalEmitter<'_>,
        id: zbus::ObjectPath<'_>,
    ) -> zbus::Result<()>;
}

/// Unexport departed clients and announce their removal.
async fn retire_clients(server: &ObjectServer, emitter: &SignalEmitter<'_>, gone: &[Client]) {
    for client in gone {
        let _ = server.remove::<ClientNode, _>(client.path.as_str()).await;
        let _ = server
            .remove::<ClientPrivateNode, _>(client.path.as_str())
            .await;
        if let Ok(path) = zbus::ObjectPath::try_from(client.path.as_str()) {
            let _ = Manager::client_removed(emitter, path).await;
        }
    }
}

/// Whether a caller has already left the bus. Calls and departures are
/// handled on different tasks, so a caller that does not wait for its reply
/// can be gone, its departure already handled, before what it asked for is
/// stored. Asked after storing it: a later departure is still to come.
async fn has_left(conn: &zbus::Connection, sender: &str) -> bool {
    let reply = conn
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "NameHasOwner",
            &(sender,),
        )
        .await;
    reply.is_ok_and(|r| r.body().deserialize::<bool>().is_ok_and(|owned| !owned))
}

/// Unexport released inhibitors and announce their removal.
async fn retire(server: &ObjectServer, emitter: &SignalEmitter<'_>, gone: &[Inhibitor]) {
    for inhibitor in gone {
        let _ = server
            .remove::<InhibitorNode, _>(inhibitor.path.as_str())
            .await;
        if let Ok(path) = zbus::ObjectPath::try_from(inhibitor.path.as_str()) {
            let _ = Manager::inhibitor_removed(emitter, path).await;
        }
    }
}

/// gnome-session's settings schema and its confirmation key.
const SESSION_SCHEMA: &str = "org.gnome.SessionManager";
const KEY_LOGOUT_PROMPT: &str = "logout-prompt";
/// GNOME Shell's bus name and its end-session dialog (`gsm-shell.c`).
const SHELL_NAME: &str = "org.gnome.Shell";
pub const END_SESSION_DIALOG_PATH: &str = "/org/gnome/SessionManager/EndSessionDialog";
const END_SESSION_DIALOG_IFACE: &str = "org.gnome.SessionManager.EndSessionDialog";
/// `AUTOMATIC_ACTION_TIMEOUT` in `gsm-shell.c`: the dialog's countdown.
pub const AUTOMATIC_ACTION_TIMEOUT: u32 = 60;

/// `GsmManagerLogoutMode`.
pub const LOGOUT_MODE_NORMAL: u32 = 0;
pub const LOGOUT_MODE_NO_CONFIRMATION: u32 = 1;
pub const LOGOUT_MODE_FORCE: u32 = 2;

/// What a caller asked to end (`GsmManagerLogoutType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndSession {
    Logout,
    Shutdown,
    Reboot,
}

impl EndSession {
    /// `GsmShellEndSessionDialogType` for `Open`.
    pub fn dialog_type(self) -> u32 {
        match self {
            EndSession::Logout => 0,
            EndSession::Shutdown => 1,
            EndSession::Reboot => 2,
        }
    }
}

/// `gsm_manager_can_shutdown`: refused under `disable-log-out`, else
/// true when any of logind's `CanPowerOff`, `CanReboot`, `CanSuspend` or
/// `CanHibernate` answered "yes" or "challenge" (`gsm-systemd.c`
/// `gsm_systemd_can_*`).
pub fn can_shutdown(locked_down: bool, logind_answers: &[String]) -> bool {
    !locked_down
        && logind_answers
            .iter()
            .any(|a| a == "yes" || a == "challenge")
}

/// logind's answers to the four `Can*` questions gnome-session asks;
/// an unreachable logind or a refused question answers nothing.
fn logind_can_answers() -> Vec<String> {
    zbus::block_on(async {
        let Ok(system) = zbus::Connection::system().await else {
            return Vec::new();
        };
        let Ok(logind) = zbus::Proxy::new(
            &system,
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )
        .await
        else {
            return Vec::new();
        };
        let mut answers = Vec::new();
        for method in ["CanPowerOff", "CanReboot", "CanSuspend", "CanHibernate"] {
            if let Ok(answer) = logind.call::<_, _, String>(method, &()).await {
                answers.push(answer);
            }
        }
        answers
    })
}

/// How a request ends the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// The shell's end-session dialog asks first.
    Dialog,
    /// No confirmation: the session ends at once.
    Now,
}

/// `gsm_manager_logout`'s checks, then `end_session_or_show_shell_dialog`:
/// `disable-log-out` refuses every request (Shutdown and Reboot too), an
/// unknown mode is refused, and the dialog shows when a normal request
/// meets `logout-prompt` or a logout inhibitor, or a no-confirmation one
/// meets an inhibitor; a forced logout never asks.
pub fn route(
    mode: u32,
    locked_down: bool,
    logout_prompt: bool,
    logout_inhibited: bool,
) -> Result<Route, EndSessionError> {
    if locked_down {
        return Err(EndSessionError::LockedDown);
    }
    let ask = match mode {
        LOGOUT_MODE_NORMAL => logout_inhibited || logout_prompt,
        LOGOUT_MODE_NO_CONFIRMATION => logout_inhibited,
        LOGOUT_MODE_FORCE => false,
        _ => return Err(EndSessionError::InvalidOption),
    };
    Ok(if ask { Route::Dialog } else { Route::Now })
}

/// gnome-session's answers to an end-of-session request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndSessionError {
    /// `GSM_MANAGER_ERROR_LOCKED_DOWN`.
    LockedDown,
    /// `GSM_MANAGER_ERROR_INVALID_OPTION`.
    InvalidOption,
    /// The dialog was cancelled: gnome-session fails the pending task
    /// with `G_IO_ERROR_CANCELLED`, which GDBus sends unmapped.
    Cancelled,
}

impl zbus::DBusError for EndSessionError {
    fn create_reply(&self, call: &zbus::message::Header<'_>) -> zbus::Result<zbus::Message> {
        zbus::Message::error(call, self.name()).build(&(self.description().unwrap_or(""),))
    }

    fn name(&self) -> zbus::names::ErrorName<'_> {
        zbus::names::ErrorName::from_static_str_unchecked(match self {
            EndSessionError::LockedDown => "org.gnome.SessionManager.LockedDown",
            EndSessionError::InvalidOption => "org.gnome.SessionManager.InvalidOption",
            EndSessionError::Cancelled => {
                "org.gtk.GDBus.UnmappedGError.Quark._g_2dio_2derror_2dquark.Code19"
            }
        })
    }

    fn description(&self) -> Option<&str> {
        Some(match self {
            EndSessionError::LockedDown => "Logout has been locked down",
            EndSessionError::InvalidOption => "Unknown logout mode flag",
            EndSessionError::Cancelled => "Operation was cancelled",
        })
    }
}

impl std::fmt::Display for EndSessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use zbus::DBusError;
        write!(f, "{}: {}", self.name(), self.description().unwrap_or(""))
    }
}

impl std::error::Error for EndSessionError {}

/// Run blocking work (a `gsettings` read, a logind call) on its own
/// thread so the connection's runtime keeps serving inhibitors.
async fn off_executor<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("tuna-session-end".into())
        .spawn(move || {
            let _ = tx.send(work());
        })
        .ok()?;
    loop {
        match rx.try_recv() {
            Ok(value) => return Some(value),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                async_io::Timer::after(std::time::Duration::from_millis(5)).await;
            }
        }
    }
}

fn read_setting(schema: &str, key: &str) -> Option<bool> {
    crate::lockdown::read_bool_via_command(
        "gsettings",
        &["get", schema, key],
        crate::lockdown::LOCKDOWN_READ_TIMEOUT,
    )
}

/// Whether logind's session is this compositor's to end: the hardware
/// session, or an explicit `TUNA_SESSION_KIND=hardware` (proofs against a
/// stub logind on a private system bus), as the shell's power menu reads
/// it. The nested preview's logind session is the host's.
pub fn logind_session_is_ours() -> bool {
    crate::session_services::hardware_session()
        || std::env::var(crate::runtime::SESSION_KIND_ENV).is_ok_and(|kind| kind == "hardware")
}

/// Whether to follow logind from the start. [`logind_session_is_ours`]
/// answers no until the hardware session is published, which is after this
/// manager is up: asked only once here, it left every `systemctl reboot`
/// looking like a crash.
fn follows_logind(hardware: bool) -> bool {
    hardware || logind_session_is_ours()
}

/// `SD_LOGIND_SKIP_INHIBITORS`, gnome-session's suspend flag.
const SD_LOGIND_SKIP_INHIBITORS: u64 = 1 << 4;

/// The system-bus connection `perform`'s logind calls share, kept open as
/// gnome-session keeps its own, so the caller logind saw stays on the bus
/// as this process after the call.
static LOGIND_BUS: Mutex<Option<zbus::Connection>> = Mutex::new(None);

/// The connection kept in `slot`, or a new one from `connect` when there
/// is none or the bus closed it.
fn kept_connection(
    slot: &Mutex<Option<zbus::Connection>>,
    connect: impl FnOnce() -> zbus::Result<zbus::Connection>,
) -> zbus::Result<zbus::Connection> {
    let mut kept = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(connection) = kept.as_ref().filter(|c| !c.is_closed()) {
        return Ok(connection.clone());
    }
    let connection = connect()?;
    *kept = Some(connection.clone());
    Ok(connection)
}

/// Carry `act` out: `gsm-systemd.c` powers off and reboots through
/// logind interactively and suspends with `SuspendWithFlags`. A logout
/// ends this compositor, the session leader, as gnome-session's exit
/// ends a GNOME session: the SIGTERM path retires Orca, saves window
/// sessions, stops the session targets and releases the seat, which
/// hands the VT back, and the exit ends the display manager's session.
/// logind's `Session.Terminate` instead signals GDM's session worker
/// together with the compositor; the worker then switches to the login
/// VT while logind restores the session VT, and when logind's restore
/// cancelled that switch GDM never started its greeter (V-LOGOUT). The
/// nested preview ends only itself: a logout still ends this compositor,
/// but the host's logind is never asked to power off, reboot or suspend.
fn perform(act: Act) {
    let (method, flags) = match act {
        Act::End(EndSession::Logout) => {
            eprintln!("tuna-compositor: session manager: ending the session");
            if let Err(e) = signal_hook::low_level::raise(signal_hook::consts::SIGTERM) {
                eprintln!("tuna-compositor: session manager: {act:?} failed: {e}");
            }
            return;
        }
        _ if !logind_session_is_ours() => {
            eprintln!("tuna-compositor: session manager: {act:?} not sent to the host's logind (nested preview)");
            return;
        }
        Act::End(EndSession::Shutdown) => ("PowerOff", None),
        Act::End(EndSession::Reboot) => ("Reboot", None),
        Act::Suspend => ("SuspendWithFlags", Some(SD_LOGIND_SKIP_INHIBITORS)),
    };
    let system = kept_connection(&LOGIND_BUS, || zbus::block_on(zbus::Connection::system()));
    let result = zbus::block_on(async {
        let system = system?;
        let logind = zbus::Proxy::new(
            &system,
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )
        .await?;
        match flags {
            // gsm_systemd_suspend: interactive authorization, no reply value.
            Some(flags) => logind
                .call_with_flags::<_, _, ()>(
                    method,
                    zbus::proxy::MethodFlags::ALLOW_INTERACTIVE_AUTH,
                    &(flags,),
                )
                .await
                .map(|_| ()),
            None => logind.call::<_, _, ()>(method, &(true,)).await,
        }
    });
    match result {
        Ok(()) => eprintln!("tuna-compositor: session manager: logind {method} sent"),
        Err(e) => eprintln!("tuna-compositor: session manager: {act:?} failed: {e}"),
    }
}

/// The dialog's answer: `Some(Some(kind))` confirms ending `kind` (the
/// shell may promote a shutdown to a reboot, which gnome-session
/// follows), `Some(None)` cancels, `None` is no answer.
fn dialog_answer(member: &str) -> Option<Option<EndSession>> {
    match member {
        "ConfirmedLogout" => Some(Some(EndSession::Logout)),
        "ConfirmedShutdown" => Some(Some(EndSession::Shutdown)),
        "ConfirmedReboot" => Some(Some(EndSession::Reboot)),
        // Tuna's dialog emits Closed alone only for `Close`; no end of
        // the session follows, so the request is answered as cancelled.
        "Canceled" | "Closed" => Some(None),
        _ => None,
    }
}

/// An open end-session dialog awaiting the shell's answer.
struct PendingDialog {
    answers: zbus::MessageStream,
    owners: zbus::fdo::NameOwnerChangedStream,
    owner: String,
}

impl PendingDialog {
    /// The confirmed end of the session, or `None` when the dialog was
    /// cancelled or closed or the shell left the bus.
    async fn answer(self) -> Option<EndSession> {
        let Self {
            mut answers,
            mut owners,
            owner,
        } = self;
        let answered = async {
            while let Some(Ok(message)) = answers.next().await {
                let header = message.header();
                if header.sender().map(|s| s.as_str()) != Some(owner.as_str()) {
                    continue;
                }
                if let Some(answer) = header.member().and_then(|m| dialog_answer(m.as_str())) {
                    return answer;
                }
            }
            None
        };
        let shell_left = async {
            while let Some(change) = owners.next().await {
                if change
                    .args()
                    .map(|a| a.new_owner().as_ref().map(|n| n.as_str()) != Some(owner.as_str()))
                    .unwrap_or(false)
                {
                    return None;
                }
            }
            None
        };
        futures_lite::future::or(answered, shell_left).await
    }
}

/// `gsm_shell_open_end_session_dialog`: a failed `Open` or no shell
/// fails the request as cancelled.
async fn open_dialog(
    conn: &zbus::Connection,
    kind: EndSession,
    inhibitors: Vec<String>,
) -> Result<PendingDialog, EndSessionError> {
    let dbus = zbus::fdo::DBusProxy::new(conn)
        .await
        .map_err(|_| EndSessionError::Cancelled)?;
    let shell = zbus::names::BusName::WellKnown(
        zbus::names::WellKnownName::from_static_str_unchecked(SHELL_NAME),
    );
    let Ok(owner) = dbus.get_name_owner(shell.clone()).await else {
        eprintln!("tuna-compositor: session manager: no shell for the end-session dialog");
        return Err(EndSessionError::Cancelled);
    };
    let owner = owner.to_string();
    // Subscribe before Open so no answer can slip past.
    let answers = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(END_SESSION_DIALOG_IFACE)
        .path(END_SESSION_DIALOG_PATH)
        .build()
        .map_err(|_| EndSessionError::Cancelled)?;
    let answers = zbus::MessageStream::for_match_rule(answers, conn, NonZeroUsize::new(16))
        .await
        .map_err(|_| EndSessionError::Cancelled)?;
    let owners = dbus
        .receive_name_owner_changed_with_args(&[(0, SHELL_NAME)])
        .await
        .map_err(|_| EndSessionError::Cancelled)?;
    let paths: Vec<zbus::ObjectPath<'_>> = inhibitors
        .iter()
        .filter_map(|p| zbus::ObjectPath::try_from(p.as_str()).ok())
        .collect();
    if let Err(e) = conn
        .call_method(
            Some(shell),
            END_SESSION_DIALOG_PATH,
            Some(END_SESSION_DIALOG_IFACE),
            "Open",
            &(kind.dialog_type(), 0u32, AUTOMATIC_ACTION_TIMEOUT, paths),
        )
        .await
    {
        eprintln!("tuna-compositor: session manager: end-session dialog did not open: {e}");
        return Err(EndSessionError::Cancelled);
    }
    Ok(PendingDialog {
        answers,
        owners,
        owner,
    })
}

/// What the end of a request tells the registered clients, outside the
/// manager's lock.
struct ClientsHandle {
    conn: zbus::Connection,
    registry: Arc<Mutex<Registry>>,
    phase: Arc<AtomicU8>,
    end_timeout: Duration,
    ends: Ends,
    perform: Performer,
    restore: Restore,
}

impl ClientsHandle {
    async fn notify(&self, signal: &'static str, flags: u32) {
        let clients = self
            .registry
            .lock()
            .map(|r| r.clients())
            .unwrap_or_default();
        for client in clients {
            let _ = match signal {
                "CancelEndSession" | "Stop" => {
                    self.conn
                        .emit_signal(
                            Some(client.bus_name.as_str()),
                            client.path.as_str(),
                            CLIENT_PRIVATE_IFACE,
                            signal,
                            &(),
                        )
                        .await
                }
                _ => {
                    self.conn
                        .emit_signal(
                            Some(client.bus_name.as_str()),
                            client.path.as_str(),
                            CLIENT_PRIVATE_IFACE,
                            signal,
                            &(flags,),
                        )
                        .await
                }
            };
        }
    }

    /// The request is over: unexport the objections and, when it was
    /// cancelled, tell the clients `CancelEndSession` (a confirmed one
    /// goes on to [`Self::end_phases`]).
    async fn finish(&self, objections: &[Inhibitor], confirmed: bool, flags: u32) {
        for objection in objections {
            let _ = self
                .conn
                .object_server()
                .remove::<InhibitorNode, _>(objection.path.as_str())
                .await;
        }
        if !confirmed {
            self.restore.unseal();
            self.notify("CancelEndSession", flags).await;
        }
    }

    /// gnome-session 51's END_SESSION and EXIT phases (`start_phase`,
    /// `do_phase_end_session`, `on_client_end_session_response`,
    /// `do_phase_exit`): `SessionOver`, then `EndSession(flags)` to every
    /// registered client and a wait for all their `EndSessionResponse`s
    /// (at most [`END_SESSION_TIMEOUT`]), then `Stop` to every client.
    /// The caller ends the session afterwards (`gsm_manager_quit`).
    /// Returns the phase it left, or `None` when the session is already
    /// ending (`handle_end_session_dialog_confirmation` then does nothing).
    async fn end_phases(&self, flags: u32) -> Option<u8> {
        let prior = [PHASE_INITIALIZATION, PHASE_RUNNING]
            .into_iter()
            .find(|&from| {
                self.phase
                    .compare_exchange(from, PHASE_END_SESSION, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            })?;
        let _ = self
            .conn
            .emit_signal(None::<&str>, PATH, NAME, "SessionOver", &())
            .await;
        let clients = self
            .registry
            .lock()
            .map(|mut r| r.ask_clients())
            .unwrap_or_default();
        if !clients.is_empty() {
            self.notify("EndSession", flags).await;
            let deadline = Instant::now() + self.end_timeout;
            loop {
                // A client that leaves the bus is no longer waited for
                // (`_disconnect_client` in the END_SESSION phase).
                let pending = self
                    .registry
                    .lock()
                    .map(|r| r.unanswered(&clients))
                    .unwrap_or_default();
                if pending.is_empty() {
                    break;
                }
                if Instant::now() >= deadline {
                    for Client { app_id, .. } in pending {
                        eprintln!(
                            "tuna-compositor: session manager: client {app_id} failed to reply before timeout"
                        );
                    }
                    break;
                }
                async_io::Timer::after(Duration::from_millis(10)).await;
            }
        }
        self.phase.store(PHASE_EXIT, Ordering::Release);
        self.notify("Stop", flags).await;
        Some(prior)
    }

    /// End the session as `kind`: the clients' END_SESSION and EXIT
    /// phases first when the end is real, then the performer. A session
    /// still here once the performer returns (logind refused, or the
    /// logout's SIGTERM is under way) goes back to the phase it left.
    async fn end_and_perform(&self, kind: EndSession, flags: u32) {
        let perform = self.perform.clone();
        if !(self.ends)(kind) {
            off_executor(move || perform(Act::End(kind))).await;
            return;
        }
        let Some(prior) = self.end_phases(flags).await else {
            return;
        };
        off_executor(move || perform(Act::End(kind))).await;
        self.phase.store(prior, Ordering::Release);
    }
}

/// `org.gnome.SessionManager.Client` of one registered client.
struct ClientNode(Client);

#[interface(name = "org.gnome.SessionManager.Client")]
impl ClientNode {
    fn get_app_id(&self) -> String {
        self.0.app_id.clone()
    }

    fn get_startup_id(&self) -> String {
        self.0.startup_id.clone()
    }

    /// `GSM_CLIENT_RESTART_NEVER`: Tuna restarts nothing.
    fn get_restart_style_hint(&self) -> u32 {
        0
    }

    fn get_status(&self) -> u32 {
        0
    }
}

/// `org.gnome.SessionManager.ClientPrivate`: the registering caller's
/// answer to `QueryEndSession`.
struct ClientPrivateNode {
    client: Client,
    registry: Arc<Mutex<Registry>>,
}

// The signals are sent by name, to the registering caller only; the
// declarations publish them in the introspection data.
#[interface(name = "org.gnome.SessionManager.ClientPrivate")]
impl ClientPrivateNode {
    /// `EndSessionResponse(is_ok, reason)`; only the registering caller
    /// may answer for its client.
    fn end_session_response(
        &self,
        is_ok: bool,
        reason: &str,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> Result<(), ManagerError> {
        if header.sender().map(|s| s.as_str()) != Some(self.client.bus_name.as_str()) {
            return Err(ManagerError::GeneralError(
                "Only the registering caller may answer for its client".into(),
            ));
        }
        if let Ok(mut registry) = self.registry.lock() {
            registry.answer(&self.client, is_ok, reason);
        }
        Ok(())
    }

    #[zbus(signal)]
    async fn query_end_session(emitter: &SignalEmitter<'_>, flags: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn end_session(emitter: &SignalEmitter<'_>, flags: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn cancel_end_session(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// The client should stop and leave the session (`gsm_client_stop`,
    /// sent in the EXIT phase).
    #[zbus(signal)]
    async fn stop(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

struct InhibitorNode(Inhibitor, Option<String>);

#[interface(name = "org.gnome.SessionManager.Inhibitor")]
impl InhibitorNode {
    fn get_app_id(&self) -> String {
        self.0.app_id.clone()
    }

    fn get_client_id(&self) -> Result<zbus::OwnedObjectPath, InhibitorError> {
        self.1
            .as_deref()
            .and_then(|p| zbus::OwnedObjectPath::try_from(p).ok())
            .ok_or_else(|| InhibitorError::NotSet("Value is not set".into()))
    }

    fn get_reason(&self) -> String {
        self.0.reason.clone()
    }

    fn get_flags(&self) -> u32 {
        self.0.flags
    }
}

/// Serve the manager on `conn` and drop each caller's inhibitors when
/// its unique name leaves the bus. Returns the thread watching for that.
fn serve_on(
    conn: &zbus::Connection,
    registry: Arc<Mutex<Registry>>,
    share: Share,
    active: bool,
    restore: Restore,
) -> zbus::Result<std::thread::JoinHandle<()>> {
    serve_timed(
        conn,
        registry,
        share,
        active,
        Hooks {
            policy: Arc::new(read_policy),
            perform: Arc::new(perform),
            ends: Arc::new(really_ends),
            end_timeout: END_SESSION_TIMEOUT,
            restore,
        },
    )
}

/// What ending the session reads and does: the end-session policy, the
/// performer, whether an end is real and how long `EndSession` waits
/// (tests pin, record and shorten them).
struct Hooks {
    policy: Policy,
    perform: Performer,
    ends: Ends,
    end_timeout: Duration,
    restore: Restore,
}

/// [`serve_on`] with the end-session policy reader and the performer
/// (tests pin the one and record the other); every end is real.
#[cfg(test)]
fn serve_with(
    conn: &zbus::Connection,
    registry: Arc<Mutex<Registry>>,
    share: Share,
    active: bool,
    policy: Policy,
    perform: Performer,
) -> zbus::Result<std::thread::JoinHandle<()>> {
    serve_timed(
        conn,
        registry,
        share,
        active,
        Hooks {
            policy,
            perform,
            ends: Arc::new(really_ends),
            end_timeout: END_SESSION_TIMEOUT,
            restore: Restore::disabled(),
        },
    )
}

/// Serve the manager with its [`Hooks`].
fn serve_timed(
    conn: &zbus::Connection,
    registry: Arc<Mutex<Registry>>,
    share: Share,
    active: bool,
    hooks: Hooks,
) -> zbus::Result<std::thread::JoinHandle<()>> {
    let Hooks {
        policy,
        perform,
        ends,
        end_timeout,
        restore,
    } = hooks;
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.freedesktop.DBus")
        .interface("org.freedesktop.DBus")
        .member("NameOwnerChanged")
        .path("/org/freedesktop/DBus")
        .build()?;
    let mut departures = zbus::block_on(async {
        let departures =
            zbus::MessageStream::for_match_rule(rule, conn, NonZeroUsize::new(64)).await?;
        conn.object_server()
            .at(
                save_restore_portal::PATH,
                SaveRestorePortal::new(restore.clone()),
            )
            .await?;
        conn.object_server()
            .at(
                PATH,
                Manager {
                    registry: registry.clone(),
                    restore: restore.clone(),
                    share: share.clone(),
                    active: AtomicBool::new(active),
                    locked: AtomicBool::new(false),
                    policy,
                    perform,
                    dialogs: Arc::default(),
                    phase: Arc::new(AtomicU8::new(PHASE_INITIALIZATION)),
                    end_timeout,
                    ends,
                },
            )
            .await?;
        zbus::Result::Ok(departures)
    })?;
    let conn = conn.clone();
    std::thread::Builder::new()
        .name("tuna-session-inhibitors".into())
        .spawn(move || {
            zbus::block_on(async {
                while let Some(message) = departures.next().await {
                    let Ok(message) = message else {
                        continue;
                    };
                    let Ok((name, _old, new)) =
                        message.body().deserialize::<(String, String, String)>()
                    else {
                        continue;
                    };
                    if !new.is_empty() || !name.starts_with(':') {
                        continue;
                    }
                    // An app registered for restore that leaves without
                    // UnregisterRestore crashed (gnome-session watches its
                    // bus name the same way).
                    restore.change(|store| ((), store.vanished(&name)));
                    let Ok(manager) = conn.object_server().interface::<_, Manager>(PATH).await
                    else {
                        return;
                    };
                    let emitter = manager.signal_emitter();
                    let node = manager.get().await;
                    node.forget_sender(conn.object_server(), emitter, &name)
                        .await;
                }
            });
        })
        .map_err(|e| zbus::Error::Failure(e.to_string()))
}

/// Make the served manager follow the logind session at `path` on
/// `system` (`gsm-systemd.c` `on_session_property_changed`). Its current
/// state is applied before this returns, and read only once the changes
/// are subscribed to, so none is lost in between. Each property stands
/// alone: one that cannot be read keeps the value it was served with.
fn follow_logind_session(
    session: &zbus::Connection,
    system: &zbus::Connection,
    path: zbus::OwnedObjectPath,
) -> zbus::Result<()> {
    let (manager, mut active_changes, mut locked_changes) = zbus::block_on(async {
        let manager = session
            .object_server()
            .interface::<_, Manager>(PATH)
            .await?;
        let logind = zbus::Proxy::new(
            system,
            "org.freedesktop.login1",
            path,
            "org.freedesktop.login1.Session",
        )
        .await?;
        let active_changes = logind.receive_property_changed::<bool>("Active").await;
        let locked_changes = logind.receive_property_changed::<bool>("LockedHint").await;
        let node = manager.get().await;
        if let Ok(active) = logind.get_property::<bool>("Active").await {
            node.set_active(manager.signal_emitter(), active).await;
        }
        if let Ok(locked) = logind.get_property::<bool>("LockedHint").await {
            node.set_locked(manager.signal_emitter(), locked).await;
        }
        drop(node);
        zbus::Result::Ok((manager, active_changes, locked_changes))
    })?;
    std::thread::Builder::new()
        .name("tuna-session-logind".into())
        .spawn(move || {
            let active = async {
                while let Some(change) = active_changes.next().await {
                    if let Ok(active) = change.get().await {
                        let node = manager.get().await;
                        node.set_active(manager.signal_emitter(), active).await;
                    }
                }
            };
            let locked = async {
                while let Some(change) = locked_changes.next().await {
                    if let Ok(locked) = change.get().await {
                        let node = manager.get().await;
                        node.set_locked(manager.signal_emitter(), locked).await;
                    }
                }
            };
            zbus::block_on(futures_lite::future::zip(active, locked));
        })
        .map_err(|e| zbus::Error::Failure(e.to_string()))?;
    Ok(())
}

/// [`follow_logind_session`] for this process's own session. Without
/// logind the session stays active and unlocked, as gnome-session's null
/// system has it.
fn follow_own_logind_session(session: &zbus::Connection) {
    let _ = zbus::block_on(async {
        let system = zbus::Connection::system().await?;
        let path = crate::logind_session::current_session_path(&system).await?;
        zbus::Result::Ok((system, path))
    })
    .and_then(|(system, path)| follow_logind_session(session, &system, path));
}

/// Have apps saved before logind sleeps, or powers off or restarts without
/// this manager being asked (`systemctl reboot`, the power key, a remote
/// shell). The latter seals the store as [`Manager::end_session`] does, so
/// that the apps logind is about to stop count as open, not as crashed.
///
/// With app restore on, logind is held back until the apps have answered
/// (at most [`save_restore_portal::SAVE_TIMEOUT`]). The delay inhibitor is
/// this manager's own: the compositor locks the screen under its other one
/// ([`crate::sleep`]) without waiting for this.
async fn save_before_logind_acts(
    session: zbus::Connection,
    system: zbus::Connection,
    restore: Restore,
) -> zbus::Result<()> {
    let logind = zbus::Proxy::new(
        &system,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await?;
    let sleep = logind.receive_signal("PrepareForSleep").await?;
    let shutdown = logind.receive_signal("PrepareForShutdown").await?;
    let mut signals = sleep
        .map(|signal| (false, signal))
        .or(shutdown.map(|signal| (true, signal)));
    let mut inhibitor = None;
    let mut under_way = false;
    loop {
        if !under_way && inhibitor.is_none() && restore.enabled() {
            inhibitor = logind
                .call::<_, _, zbus::OwnedFd>(
                    "Inhibit",
                    &(
                        "sleep:shutdown",
                        "Tuna Desktop session",
                        "Apps are saving their state",
                        "delay",
                    ),
                )
                .await
                .inspect_err(|e| {
                    eprintln!(
                        "tuna-compositor: session manager: logind will not wait for apps to save: {e}"
                    )
                })
                .ok();
        }
        let Some((shutdown, signal)) = signals.next().await else {
            return Ok(());
        };
        let Ok((begins,)) = signal.body().deserialize::<(bool,)>() else {
            continue;
        };
        under_way = begins;
        if !begins {
            if shutdown {
                restore.unseal();
            }
            continue;
        }
        // What was asked for through this manager, it has seen to.
        let save = !shutdown || (!restore.seal() && restore.confirm().await);
        if save {
            save_restore_portal::request_saves(&session).await;
            save_restore_portal::saves_done(&session, save_restore_portal::SAVE_TIMEOUT).await;
        }
        // Closing it lets logind go ahead.
        inhibitor = None;
    }
}

/// How long after the manager takes its name the first saved app is
/// relaunched, and the pause between two (the shell and the XDG autostart
/// apps start meanwhile; a relaunch storm would compete with them).
const RELAUNCH_DELAY: Duration = Duration::from_secs(2);
const RELAUNCH_SPACING: Duration = Duration::from_millis(500);

/// Relaunch the instances the last session saved (#1634): each app once
/// per saved instance, through its desktop file with GLib's own launcher
/// (`gio launch`, `GDesktopAppInfo`, as gnome-session relaunches through
/// `g_desktop_app_info_launch_uris_as_manager`), on this compositor's
/// display. The app registers again and gets reason `restore`.
///
/// Each gets an `app-*.scope` of its own, as what the shell launches does.
/// The portals read the app id from it: an app that opens its display
/// before it has an id (every PyGObject one) is nameless to them without,
/// and then cannot register with the SaveRestore portal.
fn relaunch(instances: Vec<(String, String)>, wayland_display: String) {
    let _ = std::thread::Builder::new()
        .name("tuna-app-relaunch".into())
        .spawn(move || {
            let scoped = std::fs::read_to_string("/proc/self/cgroup")
                .is_ok_and(|cgroup| tuna_extension::scope::in_session_slice(&cgroup));
            std::thread::sleep(RELAUNCH_DELAY);
            for (index, (app_id, instance)) in instances.into_iter().enumerate() {
                let Some(desktop) = crate::app_restore::desktop_file(&app_id) else {
                    eprintln!(
                        "tuna-compositor: session manager: {app_id} ({instance}) has no desktop file any more; not relaunched"
                    );
                    continue;
                };
                eprintln!("tuna-compositor: session manager: relaunching {app_id} ({instance})");
                let launch = |scope: Option<String>| {
                    relaunch_command(scope.as_deref(), &desktop)
                        .env("WAYLAND_DISPLAY", &wayland_display)
                        .stdin(std::process::Stdio::null())
                        .status()
                };
                let mut status = launch(scoped.then(|| relaunch_scope(&app_id, index)));
                if scoped && !status.as_ref().is_ok_and(|s| s.success()) {
                    // No user manager to ask: as before, in this one's cgroup.
                    status = launch(None);
                }
                if !status.as_ref().is_ok_and(|s| s.success()) {
                    eprintln!("tuna-compositor: session manager: relaunching {app_id} failed: {status:?}");
                }
                std::thread::sleep(RELAUNCH_SPACING);
            }
        });
}

/// The scope of the `index`th app relaunched at this login, named as the
/// shell names its launches (`app_scope::scope_name` in `tuna-shell-host`).
fn relaunch_scope(app_id: &str, index: usize) -> String {
    format!(
        "app-gnome-{}-{}r{index}.scope",
        tuna_extension::scope::escape(app_id),
        std::process::id()
    )
}

/// `gio launch` of `desktop`, started inside `scope`: the app is in it from
/// its first instruction, so no portal sees it outside.
fn relaunch_command(scope: Option<&str>, desktop: &std::path::Path) -> std::process::Command {
    let mut command = match scope {
        Some(scope) => {
            let mut command = std::process::Command::new("systemd-run");
            command
                .args(["--user", "--scope", "--quiet", "--collect"])
                .args(["--slice=app.slice", "--unit", scope, "--", "gio"]);
            command
        }
        None => std::process::Command::new("gio"),
    };
    command.arg("launch").arg(desktop);
    command
}

/// Start the apps whose windows the last session remembered
/// ([`crate::window_memory`]), but those the relaunch store or autostart
/// starts itself.
pub(crate) fn reopen_windows(wayland_display: &str) {
    let store = crate::app_restore::default_store_path()
        .map(|path| crate::app_restore::AppStore::load(&path))
        .unwrap_or_default();
    let apps: Vec<_> = crate::window_memory::saved_apps()
        .into_iter()
        .filter(|app| {
            !store.relaunches(app)
                && crate::window_memory::openable(app)
                && !crate::window_memory::autostarted(app)
        })
        .map(|app| (app, "windows".to_owned()))
        .collect();
    if apps.is_empty() {
        return;
    }
    if crate::window_memory::may_open() {
        relaunch(apps, wayland_display.to_owned());
    } else {
        eprintln!(
            "tuna-compositor: windows: the last session ended as its apps were reopened; not reopening them"
        );
    }
}

/// Serve `org.gnome.SessionManager` from a thread. When a real session
/// manager already owns the name (a nested run inside GNOME) the service
/// stays off and nothing is ever inhibited here. Apps the last session
/// saved are relaunched on `wayland_display` when the `app-restore`
/// switch is on. `hardware` is whether this is the session on the hardware,
/// whose logind session is its own.
pub fn start(wayland_display: &str, hardware: bool) -> Share {
    let wayland_display = wayland_display.to_owned();
    let share = Share::default();
    let served = share.clone();
    let _ = std::thread::Builder::new()
        .name("tuna-session-manager".into())
        .spawn(move || {
            let conn = match zbus::block_on(zbus::Connection::session()) {
                Ok(conn) => conn,
                Err(e) => {
                    eprintln!("tuna-compositor: session manager: no session bus: {e}");
                    return;
                }
            };
            if let Some(system) = crate::session_system_inhibitor::start() {
                let _ = served.system.set(system);
            }
            let registry = Arc::new(Mutex::new(Registry::default()));
            let enabled = read_setting(
                crate::app_restore::SCHEMA,
                crate::app_restore::KEY_APP_RESTORE,
            )
            .unwrap_or(false);
            let restore = Restore::new(enabled);
            let watcher = match serve_on(&conn, registry, served, true, restore.clone()) {
                Ok(watcher) => watcher,
                Err(e) => {
                    eprintln!("tuna-compositor: session manager: not served: {e}");
                    return;
                }
            };
            // Before the name is taken, so its first reader sees the session
            // as logind does.
            follow_own_logind_session(&conn);
            let flags = zbus::fdo::RequestNameFlags::DO_NOT_QUEUE;
            match zbus::block_on(conn.request_name_with_flags(NAME, flags)) {
                Ok(zbus::fdo::RequestNameReply::PrimaryOwner) => {
                    eprintln!("tuna-compositor: serving {NAME} (inhibitors, session activity)");
                    if let Err(e) = zbus::block_on(
                        conn.request_name_with_flags(save_restore_portal::BUS_NAME, flags),
                    ) {
                        eprintln!("tuna-compositor: save/restore portal: not served: {e}");
                    }
                    // The store is this session manager's only once it
                    // owns the name.
                    if let Some(path) = crate::app_restore::default_store_path() {
                        let instances = restore.attach(path);
                        if enabled {
                            eprintln!(
                                "tuna-compositor: session manager: app restore on; {} saved instance(s) to relaunch",
                                instances.len()
                            );
                        }
                        if !instances.is_empty() {
                            relaunch(instances, wayland_display);
                        }
                    }
                    if follows_logind(hardware) {
                        let session = conn.clone();
                        zruntime::spawn(async move {
                            let followed = async {
                                let system = zbus::Connection::system().await?;
                                save_before_logind_acts(session, system, restore).await
                            };
                            if let Err(e) = followed.await {
                                eprintln!("tuna-compositor: session manager: a restart logind is asked for directly will look like a crash: {e}");
                            }
                        })
                        .detach();
                    }
                    let _ = watcher.join();
                }
                _ => eprintln!("tuna-compositor: {NAME} is taken"),
            }
        });
    share
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    #[test]
    fn inhibit_validates_like_gnome_session_and_unions_flags() {
        let mut registry = Registry::default();
        assert_eq!(
            registry.inhibit("app", "", FLAG_IDLE, ":1.1"),
            Err("Reason not specified")
        );
        assert_eq!(
            registry.inhibit("app", "playing", 0, ":1.1"),
            Err("Invalid inhibit flags")
        );
        // gnome-session accepts an empty app id.
        let video = registry.inhibit("", "playing", FLAG_IDLE, ":1.1").unwrap();
        let copy = registry
            .inhibit(
                "org.gnome.Nautilus",
                "copying",
                FLAG_SUSPEND | FLAG_LOGOUT,
                ":1.2",
            )
            .unwrap();
        assert_eq!(video.path, "/org/gnome/SessionManager/Inhibitor1");
        assert_eq!(copy.path, "/org/gnome/SessionManager/Inhibitor2");
        assert_ne!(video.cookie, copy.cookie);
        assert!(video.cookie >= 1 && video.cookie < i32::MAX as u32);
        assert_eq!(
            registry.inhibited_actions(),
            FLAG_IDLE | FLAG_SUSPEND | FLAG_LOGOUT
        );
        assert!(registry.is_inhibited(FLAG_IDLE));
        assert!(registry.is_inhibited(FLAG_IDLE | FLAG_AUTOMOUNT));
        assert!(!registry.is_inhibited(FLAG_SWITCH_USER | FLAG_AUTOMOUNT));
        assert_eq!(registry.uninhibit(video.cookie), Some(video.clone()));
        assert_eq!(registry.uninhibit(video.cookie), None);
        assert_eq!(registry.inhibited_actions(), FLAG_SUSPEND | FLAG_LOGOUT);
        assert_eq!(registry.paths(), vec![copy.path.clone()]);
    }

    /// #1840: the session manager introspection XML must strict-parse.
    /// zbus renders each method's doc comment as an XML comment, and
    /// XML 1.0 forbids `--` inside a comment, so a literal flag such as
    /// `--signal-init` in a doc comment made the whole reply unparseable
    /// for strict parsers.
    #[test]
    fn session_manager_introspection_is_strict_xml() {
        let manager = Manager {
            registry: Arc::new(Mutex::new(Registry::default())),
            restore: Restore::disabled(),
            share: Share::default(),
            active: AtomicBool::new(true),
            locked: AtomicBool::new(false),
            policy: Arc::new(|| (false, true)),
            perform: Arc::new(|_| {}),
            dialogs: Arc::default(),
            phase: Arc::new(AtomicU8::new(PHASE_INITIALIZATION)),
            end_timeout: END_SESSION_TIMEOUT,
            ends: Arc::new(|_| false),
        };
        let mut xml = String::new();
        zbus::object_server::Interface::introspect_to_writer(&manager, &mut xml, 0);
        roxmltree::Document::parse(&xml).expect("introspection XML must strict-parse");
        assert!(
            xml.contains("method name=\"Initialized\""),
            "introspection still documents Initialized:\n{xml}"
        );
        // As `org.gnome.SessionManager.xml` declares it.
        assert!(
            xml.contains("<property name=\"SessionIsLocked\" type=\"b\" access=\"read\"/>"),
            "gsd-usb-protection reads SessionIsLocked:\n{xml}"
        );
    }

    #[test]
    fn a_departed_caller_releases_only_its_own_inhibitors() {
        let mut registry = Registry::default();
        let a = registry.inhibit("a", "r", FLAG_IDLE, ":1.7").unwrap();
        let b = registry.inhibit("b", "r", FLAG_SUSPEND, ":1.8").unwrap();
        let c = registry.inhibit("c", "r", FLAG_LOGOUT, ":1.7").unwrap();
        assert_eq!(registry.vanished(":1.7"), vec![a, c]);
        assert_eq!(registry.inhibited_actions(), FLAG_SUSPEND);
        assert_eq!(registry.paths(), vec![b.path]);
        assert!(registry.vanished(":1.7").is_empty());
    }

    /// #503: the loop reads the inhibitors without polling them, so a
    /// change has to wake it; a blanked screen would otherwise stay dark
    /// under a new inhibitor until something unrelated drew a frame.
    #[test]
    fn a_published_inhibitor_change_wakes_the_loop_once_per_change() {
        let (wake, source) = crate::wake::Wake::new().unwrap();
        let mut loop_ = calloop::EventLoop::<usize>::try_new().unwrap();
        loop_
            .handle()
            .insert_source(source, |_, _, wakes| *wakes += 1)
            .unwrap();
        let share = Share::default();
        // The service thread holds a clone made before the loop exists.
        let served = share.clone();
        share.set_wake(&wake);
        let mut wakes = 0;
        let mut woken = |loop_: &mut calloop::EventLoop<usize>| {
            let before = wakes;
            loop_.dispatch(Some(Duration::ZERO), &mut wakes).unwrap();
            wakes - before
        };

        assert!(served.publish(FLAG_IDLE));
        assert!(share.idle_inhibited());
        assert_eq!(woken(&mut loop_), 1, "a new idle inhibitor wakes the loop");
        assert!(!served.publish(FLAG_IDLE));
        assert_eq!(woken(&mut loop_), 0, "an unchanged set does not");
        assert!(served.publish(0));
        assert!(!share.idle_inhibited());
        assert_eq!(woken(&mut loop_), 1, "its release does");
    }

    #[test]
    fn clients_register_unregister_and_leave_with_their_bus_name() {
        let mut registry = Registry::default();
        let a = registry
            .register_client("org.example.A", "", ":1.1")
            .unwrap();
        let b = registry
            .register_client("org.example.B", "startup", ":1.2")
            .unwrap();
        assert_eq!(a.path, format!("{CLIENT_PREFIX}1"));
        assert_eq!(b.path, format!("{CLIENT_PREFIX}2"));
        assert!(!a.startup_id.is_empty());
        assert_eq!(b.startup_id, "startup");
        assert!(registry.holds(":1.1"));
        // Only the registering caller unregisters.
        assert!(registry.unregister_client(&a.path, ":1.2").is_none());
        assert_eq!(registry.unregister_client(&a.path, ":1.1"), Some(a));
        assert_eq!(registry.vanished_clients(":1.2"), vec![b]);
        assert!(registry.clients().is_empty());
        assert!(!registry.holds(":1.2"));
    }

    #[test]
    fn clients_are_bounded_per_sender_and_by_id_length() {
        let mut registry = Registry::default();
        let longest = "x".repeat(MAX_TEXT_BYTES);
        let long = "x".repeat(MAX_TEXT_BYTES + 1);
        assert!(registry.register_client(&long, "", ":1.1").is_err());
        assert!(registry.register_client("a", &long, ":1.1").is_err());
        assert!(registry.clients().is_empty());
        let first = registry
            .register_client(&longest, &longest, ":1.1")
            .unwrap();
        for _ in 1..MAX_CLIENTS_PER_SENDER {
            registry.register_client("a", "", ":1.1").unwrap();
        }
        assert!(registry.register_client("a", "", ":1.1").is_err());
        registry
            .register_client("b", "", ":1.2")
            .expect("another caller has its own bound");
        registry.unregister_client(&first.path, ":1.1").unwrap();
        registry
            .register_client("a", "", ":1.1")
            .expect("unregistering makes room");
    }

    #[test]
    fn a_clients_answer_is_cut_and_goes_with_its_client() {
        let mut registry = Registry::default();
        let a = registry.register_client("a", "", ":1.1").unwrap();
        let b = registry.register_client("b", "", ":1.2").unwrap();
        // The cut never splits a character.
        registry.answer(&a, false, &"é".repeat(MAX_TEXT_BYTES).replacen('é', "x", 1));
        let (ok, reason) = &registry.answers[&a.path];
        assert!(!ok);
        assert_eq!(reason.len(), MAX_TEXT_BYTES - 1);
        assert_eq!(
            registry.unanswered(&[a.clone(), b.clone()]),
            vec![b.clone()]
        );
        registry.answer(&b, true, "");

        registry.unregister_client(&a.path, ":1.1").unwrap();
        assert!(!registry.answers.contains_key(&a.path));
        registry.vanished_clients(":1.2");
        assert!(registry.answers.is_empty());
        // An answer still on its way when the client left is not kept, and
        // a client that left is not waited for.
        registry.answer(&a, false, "late");
        assert!(registry.answers.is_empty());
        assert!(registry.unanswered(&[a, b]).is_empty());
    }

    #[test]
    fn serials_wrap_back_to_one_before_turning_negative() {
        let mut registry = Registry {
            next_serial: i32::MAX as u32,
            ..Registry::default()
        };
        let last = registry.inhibit("a", "r", FLAG_IDLE, ":1.1").unwrap();
        let next = registry.inhibit("a", "r", FLAG_IDLE, ":1.1").unwrap();
        assert_eq!(last.path, format!("{INHIBITOR_PREFIX}{}", i32::MAX));
        assert_eq!(next.path, format!("{INHIBITOR_PREFIX}1"));
    }

    /// A private dbus-daemon for one test, killed on drop.
    struct TestBus {
        child: Child,
        address: String,
    }

    impl TestBus {
        fn spawn() -> Self {
            let mut child = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("private test bus starts");
            let mut address = String::new();
            BufReader::new(child.stdout.take().expect("bus prints its address"))
                .read_line(&mut address)
                .expect("bus address line readable");
            Self {
                child,
                address: address.trim().to_owned(),
            }
        }

        fn connect(&self) -> zbus::Connection {
            zbus::block_on(
                zbus::connection::Builder::address(self.address.as_str())
                    .method_timeout(Duration::from_secs(5))
                    .build(),
            )
            .expect("test peer connects")
        }
    }

    impl Drop for TestBus {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Uncached, so every property read asks the service.
    fn proxy<'a>(conn: &zbus::Connection, path: &'a str, interface: &'a str) -> zbus::Proxy<'a> {
        zbus::block_on(
            zbus::proxy::Builder::<zbus::Proxy<'a>>::new(conn)
                .destination(NAME)
                .path(path)
                .interface(interface)
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build(),
        )
        .unwrap()
    }

    #[test]
    fn bus_callers_inhibit_and_their_departure_releases_the_idle_lock() {
        let bus = TestBus::spawn();
        let service = bus.connect();
        let share = Share::default();
        let registry = Arc::new(Mutex::new(Registry::default()));
        let _watcher =
            serve_on(&service, registry, share.clone(), true, Restore::disabled()).unwrap();
        zbus::block_on(service.request_name(NAME)).unwrap();

        let observer = bus.connect();
        let manager = proxy(&observer, PATH, "org.gnome.SessionManager");
        assert!(zbus::block_on(manager.get_property::<bool>("SessionIsActive")).unwrap());
        // Until logind says otherwise.
        assert!(!zbus::block_on(manager.get_property::<bool>("SessionIsLocked")).unwrap());
        assert_eq!(
            zbus::block_on(manager.get_property::<u32>("InhibitedActions")).unwrap(),
            0
        );
        // GNOME Settings hides "Reopen Windows After Login" on this.
        assert!(!zbus::block_on(manager.get_property::<bool>("RestoreSupported")).unwrap());
        let mut added = zbus::block_on(manager.receive_signal("InhibitorAdded")).unwrap();

        // gsd-screensaver-proxy's call for a video player's
        // org.freedesktop.ScreenSaver.Inhibit.
        let player = bus.connect();
        let as_player = proxy(&player, PATH, "org.gnome.SessionManager");
        let cookie: u32 = zbus::block_on(as_player.call(
            "Inhibit",
            &("org.example.Player", 0u32, "Playing video", FLAG_IDLE),
        ))
        .unwrap();
        assert_ne!(cookie, 0);
        let refused = zbus::block_on(
            as_player.call::<_, _, u32>("Inhibit", &("org.example.Player", 0u32, "", FLAG_IDLE)),
        )
        .unwrap_err();
        match refused {
            zbus::Error::MethodError(name, Some(message), _) => {
                assert_eq!(name.as_str(), "org.gnome.SessionManager.GeneralError");
                assert_eq!(message, "Reason not specified");
            }
            other => panic!("unexpected refusal {other:?}"),
        }
        assert!(share.idle_inhibited());
        let inhibited: bool = zbus::block_on(manager.call("IsInhibited", &(FLAG_IDLE,))).unwrap();
        assert!(inhibited);
        let inhibited: bool =
            zbus::block_on(manager.call("IsInhibited", &(FLAG_SUSPEND,))).unwrap();
        assert!(!inhibited);
        let paths: Vec<zbus::OwnedObjectPath> =
            zbus::block_on(manager.call("GetInhibitors", &())).unwrap();
        assert_eq!(paths.len(), 1);
        let announced = zbus::block_on(added.next()).unwrap();
        let (announced,): (zbus::OwnedObjectPath,) = announced.body().deserialize().unwrap();
        assert_eq!(announced, paths[0]);
        let node = proxy(
            &observer,
            paths[0].as_str(),
            "org.gnome.SessionManager.Inhibitor",
        );
        let reason: String = zbus::block_on(node.call("GetReason", &())).unwrap();
        let flags: u32 = zbus::block_on(node.call("GetFlags", &())).unwrap();
        let app: String = zbus::block_on(node.call("GetAppId", &())).unwrap();
        assert_eq!(
            (reason.as_str(), flags, app.as_str()),
            ("Playing video", FLAG_IDLE, "org.example.Player")
        );
        // Another caller's suspend inhibitor survives the player leaving.
        let other: u32 = zbus::block_on(manager.call(
            "Inhibit",
            &("org.example.Copy", 0u32, "Copying", FLAG_SUSPEND),
        ))
        .unwrap();
        assert_eq!(
            zbus::block_on(manager.get_property::<u32>("InhibitedActions")).unwrap(),
            FLAG_IDLE | FLAG_SUSPEND
        );

        drop(as_player);
        drop(player);
        // The departure handler publishes the flag under the registry
        // lock, then unexports the node in the same pass: wait for both.
        wait_until("the player's inhibitor to go", || {
            !share.idle_inhibited()
                && zbus::block_on(node.call::<_, _, String>("GetReason", &())).is_err()
        });
        let paths: Vec<zbus::OwnedObjectPath> =
            zbus::block_on(manager.call("GetInhibitors", &())).unwrap();
        assert_eq!(paths.len(), 1);
        assert!(zbus::block_on(node.call::<_, _, String>("GetReason", &())).is_err());

        zbus::block_on(manager.call::<_, _, ()>("Uninhibit", &(other,))).unwrap();
        assert_eq!(
            zbus::block_on(manager.get_property::<u32>("InhibitedActions")).unwrap(),
            0
        );
        let invalid = zbus::block_on(manager.call::<_, _, ()>("Uninhibit", &(other,))).unwrap_err();
        assert!(
            matches!(&invalid, zbus::Error::MethodError(name, Some(message), _)
                if name.as_str() == "org.gnome.SessionManager.GeneralError"
                    && message == "Unable to uninhibit: Invalid cookie"),
            "{invalid:?}"
        );
    }

    const LOGIND_SESSION: &str = "/org/freedesktop/login1/session/_31";

    /// logind's session object; `active` is `None` when it cannot be read.
    struct FakeLogindSession {
        active: Option<bool>,
        locked_hint: bool,
    }

    #[interface(name = "org.freedesktop.login1.Session")]
    impl FakeLogindSession {
        #[zbus(property)]
        fn active(&self) -> zbus::fdo::Result<bool> {
            self.active
                .ok_or_else(|| zbus::fdo::Error::Failed("unreadable".into()))
        }

        #[zbus(property)]
        fn locked_hint(&self) -> bool {
            self.locked_hint
        }
    }

    /// The manager served on a private bus and following a fake logind
    /// session there. Every `PropertiesChanged` it sends arrives on `heard`.
    struct Followed {
        logind: zbus::Connection,
        observer: zbus::Connection,
        heard: std::sync::mpsc::Receiver<Vec<(String, bool)>>,
        _service: zbus::Connection,
        _bus: TestBus,
    }

    impl Followed {
        fn new(session: FakeLogindSession) -> Self {
            let bus = TestBus::spawn();
            let logind = bus.connect();
            zbus::block_on(logind.object_server().at(LOGIND_SESSION, session)).unwrap();
            zbus::block_on(logind.request_name("org.freedesktop.login1")).unwrap();
            let service = bus.connect();
            let _watcher = serve_on(
                &service,
                Arc::new(Mutex::new(Registry::default())),
                Share::default(),
                true,
                Restore::disabled(),
            )
            .unwrap();
            zbus::block_on(service.request_name(NAME)).unwrap();

            let observer = bus.connect();
            let properties = proxy(&observer, PATH, "org.freedesktop.DBus.Properties");
            let mut signals =
                zbus::block_on(properties.receive_signal("PropertiesChanged")).unwrap();
            let (tell, heard) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                while let Some(signal) = zbus::block_on(signals.next()) {
                    let (_, changed, _): (
                        String,
                        HashMap<String, zbus::OwnedVariant>,
                        Vec<String>,
                    ) = signal.body().deserialize().unwrap();
                    let changed = changed
                        .into_iter()
                        .map(|(name, value)| (name, bool::try_from(value).unwrap()))
                        .collect();
                    if tell.send(changed).is_err() {
                        return;
                    }
                }
            });

            let path = zbus::OwnedObjectPath::try_from(LOGIND_SESSION).unwrap();
            follow_logind_session(&service, &bus.connect(), path).unwrap();
            Self {
                logind,
                observer,
                heard,
                _service: service,
                _bus: bus,
            }
        }

        fn read(&self, name: &str) -> bool {
            let manager = proxy(&self.observer, PATH, NAME);
            zbus::block_on(manager.get_property::<bool>(name)).unwrap()
        }

        /// logind changes one property of the session and says so.
        fn logind_sets(&self, name: &str, value: bool) {
            zbus::block_on(async {
                let session = self
                    .logind
                    .object_server()
                    .interface::<_, FakeLogindSession>(LOGIND_SESSION)
                    .await
                    .unwrap();
                let mut state = session.get_mut().await;
                let emitter = session.signal_emitter();
                match name {
                    "Active" => {
                        state.active = Some(value);
                        state.active_changed(emitter).await.unwrap();
                    }
                    "LockedHint" => {
                        state.locked_hint = value;
                        state.locked_hint_changed(emitter).await.unwrap();
                    }
                    other => panic!("no {other}"),
                }
            });
        }

        fn next_change(&self) -> Vec<(String, bool)> {
            self.heard
                .recv_timeout(Duration::from_secs(5))
                .expect("PropertiesChanged arrives")
        }
    }

    /// gsd-usb-protection caches `SessionIsLocked` on its change signal, so
    /// each way needs one, and only its own.
    #[test]
    fn session_is_locked_follows_loginds_locked_hint() {
        let followed = Followed::new(FakeLogindSession {
            active: Some(true),
            locked_hint: false,
        });
        assert!(!followed.read("SessionIsLocked"));
        for locked in [true, false] {
            followed.logind_sets("LockedHint", locked);
            assert_eq!(
                followed.next_change(),
                [("SessionIsLocked".to_owned(), locked)]
            );
            assert_eq!(followed.read("SessionIsLocked"), locked);
            assert!(followed.read("SessionIsActive"));
        }
        followed.logind_sets("LockedHint", true);
        followed.next_change();
        for active in [false, true] {
            followed.logind_sets("Active", active);
            assert_eq!(
                followed.next_change(),
                [("SessionIsActive".to_owned(), active)]
            );
            assert_eq!(followed.read("SessionIsActive"), active);
            assert!(followed.read("SessionIsLocked"));
        }
        // The same value again is no change: the next signal is the unlock's.
        followed.logind_sets("LockedHint", true);
        followed.logind_sets("LockedHint", false);
        assert_eq!(
            followed.next_change(),
            [("SessionIsLocked".to_owned(), false)]
        );
    }

    /// The lock logind already holds counts at once, and an unreadable
    /// `Active` neither hides it nor stops later changes.
    #[test]
    fn a_lock_from_before_the_follower_counts_even_when_active_is_unreadable() {
        let followed = Followed::new(FakeLogindSession {
            active: None,
            locked_hint: true,
        });
        assert!(followed.read("SessionIsLocked"));
        assert!(followed.read("SessionIsActive"));
        assert_eq!(
            followed.next_change(),
            [("SessionIsLocked".to_owned(), true)]
        );
        followed.logind_sets("LockedHint", false);
        assert_eq!(
            followed.next_change(),
            [("SessionIsLocked".to_owned(), false)]
        );
    }

    #[test]
    fn can_shutdown_answers_like_gnome_session_51() {
        let yes = |a: &str| vec!["no".to_owned(), a.to_owned()];
        // disable-log-out answers false whatever logind can do.
        assert!(!can_shutdown(true, &yes("yes")));
        assert!(can_shutdown(false, &yes("yes")));
        assert!(can_shutdown(false, &yes("challenge")));
        assert!(!can_shutdown(false, &yes("na")));
        // No logind answer: nothing can stop the machine.
        assert!(!can_shutdown(false, &[]));
    }

    #[test]
    fn end_of_session_routes_like_gnome_session_51() {
        use Route::{Dialog, Now};
        // disable-log-out refuses every request before the mode is read.
        assert_eq!(
            route(7, true, true, false),
            Err(EndSessionError::LockedDown)
        );
        assert_eq!(
            route(LOGOUT_MODE_FORCE, true, false, false),
            Err(EndSessionError::LockedDown)
        );
        assert_eq!(
            route(3, false, true, false),
            Err(EndSessionError::InvalidOption)
        );
        // Normal: the dialog unless logout-prompt is off and nothing inhibits.
        assert_eq!(route(LOGOUT_MODE_NORMAL, false, true, false), Ok(Dialog));
        assert_eq!(route(LOGOUT_MODE_NORMAL, false, false, true), Ok(Dialog));
        assert_eq!(route(LOGOUT_MODE_NORMAL, false, false, false), Ok(Now));
        // No confirmation: only an inhibitor asks.
        assert_eq!(
            route(LOGOUT_MODE_NO_CONFIRMATION, false, true, false),
            Ok(Now)
        );
        assert_eq!(
            route(LOGOUT_MODE_NO_CONFIRMATION, false, true, true),
            Ok(Dialog)
        );
        // Forced: never.
        assert_eq!(route(LOGOUT_MODE_FORCE, false, true, true), Ok(Now));
        // GsmShellEndSessionDialogType.
        assert_eq!(EndSession::Logout.dialog_type(), 0);
        assert_eq!(EndSession::Shutdown.dialog_type(), 1);
        assert_eq!(EndSession::Reboot.dialog_type(), 2);
        // The shell's answers (a shutdown promoted to a reboot counts).
        assert_eq!(
            dialog_answer("ConfirmedShutdown"),
            Some(Some(EndSession::Shutdown))
        );
        assert_eq!(
            dialog_answer("ConfirmedReboot"),
            Some(Some(EndSession::Reboot))
        );
        assert_eq!(
            dialog_answer("ConfirmedLogout"),
            Some(Some(EndSession::Logout))
        );
        assert_eq!(dialog_answer("Canceled"), Some(None));
        assert_eq!(dialog_answer("Closed"), Some(None));
        assert_eq!(dialog_answer("Open"), None);
    }

    #[test]
    fn end_session_errors_carry_gnome_session_names() {
        use zbus::DBusError;
        assert_eq!(
            EndSessionError::LockedDown.name().as_str(),
            "org.gnome.SessionManager.LockedDown"
        );
        assert_eq!(
            EndSessionError::LockedDown.description(),
            Some("Logout has been locked down")
        );
        assert_eq!(
            EndSessionError::InvalidOption.name().as_str(),
            "org.gnome.SessionManager.InvalidOption"
        );
        assert_eq!(
            EndSessionError::Cancelled.name().as_str(),
            "org.gtk.GDBus.UnmappedGError.Quark._g_2dio_2derror_2dquark.Code19"
        );
    }

    type Opened = Arc<Mutex<Vec<(u32, u32, u32, Vec<String>)>>>;

    /// GNOME Shell's end-session dialog, recording each `Open`.
    struct FakeDialog(Opened);

    #[interface(name = "org.gnome.SessionManager.EndSessionDialog")]
    impl FakeDialog {
        fn open(
            &self,
            kind: u32,
            timestamp: u32,
            seconds: u32,
            inhibitors: Vec<zbus::OwnedObjectPath>,
        ) {
            self.0.lock().unwrap().push((
                kind,
                timestamp,
                seconds,
                inhibitors.iter().map(|p| p.to_string()).collect(),
            ));
        }
    }

    fn answer(shell: &zbus::Connection, signal: &str) {
        zbus::block_on(shell.emit_signal(
            None::<&str>,
            END_SESSION_DIALOG_PATH,
            END_SESSION_DIALOG_IFACE,
            signal,
            &(),
        ))
        .unwrap();
    }

    fn call_in_thread(
        bus: &TestBus,
        method: &'static str,
        mode: Option<u32>,
    ) -> std::thread::JoinHandle<zbus::Result<()>> {
        let caller = bus.connect();
        std::thread::spawn(move || {
            let manager = proxy(&caller, PATH, "org.gnome.SessionManager");
            zbus::block_on(async {
                match mode {
                    Some(mode) => manager.call::<_, _, ()>(method, &(mode,)).await,
                    None => manager.call::<_, _, ()>(method, &()).await,
                }
            })
        })
    }

    fn error_name(result: zbus::Result<()>) -> String {
        match result {
            Err(zbus::Error::MethodError(name, _, _)) => name.to_string(),
            other => panic!("expected a D-Bus error, got {other:?}"),
        }
    }

    type Performed = Arc<Mutex<Vec<Act>>>;

    /// A performer recording what the manager would carry out.
    fn recorder() -> (Performer, Performed) {
        let performed: Performed = Arc::default();
        let log = performed.clone();
        (
            Arc::new(move |act| log.lock().unwrap().push(act)),
            performed,
        )
    }

    /// GNOME Shell on `bus`: its end-session dialog, recording `Open`.
    fn fake_shell(bus: &TestBus) -> (zbus::Connection, Opened) {
        let shell = bus.connect();
        let opened: Opened = Arc::default();
        zbus::block_on(
            shell
                .object_server()
                .at(END_SESSION_DIALOG_PATH, FakeDialog(opened.clone())),
        )
        .unwrap();
        zbus::block_on(shell.request_name(SHELL_NAME)).unwrap();
        (shell, opened)
    }

    const CANCELLED: &str = "org.gtk.GDBus.UnmappedGError.Quark._g_2dio_2derror_2dquark.Code19";

    #[test]
    fn power_menu_requests_end_the_session_only_as_the_dialog_confirms() {
        let bus = TestBus::spawn();
        let service = bus.connect();
        let (perform, performed) = recorder();
        let policy: Policy = Arc::new(|| (false, true));
        let registry = Arc::new(Mutex::new(Registry::default()));
        let _watcher =
            serve_with(&service, registry, Share::default(), true, policy, perform).unwrap();
        zbus::block_on(service.request_name(NAME)).unwrap();
        let (shell, opened) = fake_shell(&bus);

        // systemActions.js activateSuspend: SuspendAsync, no dialog.
        call_in_thread(&bus, "Suspend", None)
            .join()
            .unwrap()
            .unwrap();
        assert_eq!(*performed.lock().unwrap(), [Act::Suspend]);
        assert!(opened.lock().unwrap().is_empty());

        // Restart…: Reboot opens the restart dialog; Cancel leaves the
        // session and fails the call as cancelled.
        let reboot = call_in_thread(&bus, "Reboot", None);
        wait_until("Reboot's dialog", || opened.lock().unwrap().len() == 1);
        assert_eq!(
            opened.lock().unwrap()[0],
            (2, 0, AUTOMATIC_ACTION_TIMEOUT, vec![])
        );
        answer(&shell, "Canceled");
        answer(&shell, "Closed");
        assert_eq!(error_name(reboot.join().unwrap()), CANCELLED);
        assert_eq!(*performed.lock().unwrap(), [Act::Suspend]);

        // A newer request supersedes a Log Out still waiting for its
        // answer: the shell shows one dialog, and its confirmation ends
        // the session once, as the newer request asked.
        call_in_thread(&bus, "Logout", Some(LOGOUT_MODE_NORMAL))
            .join()
            .unwrap()
            .unwrap();
        let reboot = call_in_thread(&bus, "Reboot", None);
        wait_until("the second Reboot dialog", || {
            opened.lock().unwrap().len() == 3
        });
        assert_eq!(opened.lock().unwrap()[1].0, 0);
        assert_eq!(opened.lock().unwrap()[2].0, 2);
        answer(&shell, "ConfirmedReboot");
        reboot.join().unwrap().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(
            *performed.lock().unwrap(),
            [Act::Suspend, Act::End(EndSession::Reboot)]
        );

        // Power Off… the shell promotes to a restart (an offline update):
        // the manager reboots, as handle_end_session_dialog_confirmation.
        let shutdown = call_in_thread(&bus, "Shutdown", None);
        wait_until("Shutdown's dialog", || opened.lock().unwrap().len() == 4);
        assert_eq!(opened.lock().unwrap()[3].0, 1);
        answer(&shell, "ConfirmedReboot");
        shutdown.join().unwrap().unwrap();
        assert_eq!(
            performed.lock().unwrap()[2..],
            [Act::End(EndSession::Reboot)]
        );

        // Log Out…: answered at once; the confirmation ends the session.
        call_in_thread(&bus, "Logout", Some(LOGOUT_MODE_NORMAL))
            .join()
            .unwrap()
            .unwrap();
        wait_until("Logout's dialog", || opened.lock().unwrap().len() == 5);
        assert_eq!(performed.lock().unwrap().len(), 3);
        answer(&shell, "ConfirmedLogout");
        wait_until("the logout", || performed.lock().unwrap().len() == 4);
        assert_eq!(performed.lock().unwrap()[3], Act::End(EndSession::Logout));
    }

    /// V-SUSPEND-MENU names logind's caller by its bus connection after
    /// the wake, so the connection must outlive the call.
    #[test]
    fn logind_calls_share_one_connection_until_it_closes() {
        let slot = Mutex::new(None);
        let mut peers = Vec::new();
        let mut connect = || {
            let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
            let guid = zbus::Guid::generate();
            zbus::block_on(async {
                let (ours, theirs) = futures_lite::future::try_zip(
                    zbus::connection::Builder::unix_stream(ours).p2p().build(),
                    zbus::connection::Builder::unix_stream(theirs)
                        .server(guid)
                        .p2p()
                        .build(),
                )
                .await?;
                peers.push(theirs);
                zbus::Result::Ok(ours)
            })
        };
        let first = kept_connection(&slot, &mut connect).unwrap();
        drop(first);
        let kept = kept_connection(&slot, &mut connect).unwrap();
        assert!(!kept.is_closed());
        zbus::block_on(kept.close()).unwrap();
        // A lost bus is not kept: the next request connects again.
        let again = kept_connection(&slot, &mut connect).unwrap();
        assert!(!again.is_closed());
        assert_eq!(peers.len(), 2, "one connection, and one after it closed");
    }

    #[test]
    fn registered_clients_are_asked_before_the_dialog_and_may_object() {
        let bus = TestBus::spawn();
        let service = bus.connect();
        let (perform, performed) = recorder();
        let policy: Policy = Arc::new(|| (false, true));
        let registry = Arc::new(Mutex::new(Registry::default()));
        let _watcher =
            serve_with(&service, registry, Share::default(), true, policy, perform).unwrap();
        zbus::block_on(service.request_name(NAME)).unwrap();
        let (shell, opened) = fake_shell(&bus);

        // An editor registers and answers QueryEndSession from its own
        // connection, objecting while `objects` is set.
        let client = bus.connect();
        let manager = proxy(&client, PATH, "org.gnome.SessionManager");
        let id: zbus::OwnedObjectPath =
            zbus::block_on(manager.call("RegisterClient", &("org.example.Editor", ""))).unwrap();
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let objects = Arc::new(AtomicBool::new(true));
        {
            let (client, seen, objects, id) = (
                client.clone(),
                seen.clone(),
                objects.clone(),
                id.to_string(),
            );
            std::thread::spawn(move || {
                zbus::block_on(async {
                    let mut stream = zbus::MessageStream::from(&client);
                    while let Some(Ok(message)) = stream.next().await {
                        let header = message.header();
                        if header.interface().map(|i| i.as_str()) != Some(CLIENT_PRIVATE_IFACE) {
                            continue;
                        }
                        let Some(member) = header.member().map(|m| m.to_string()) else {
                            continue;
                        };
                        seen.lock().unwrap().push(member.clone());
                        if member == "EndSession" {
                            // gsd's answer: ready to go.
                            let private = proxy(&client, &id, CLIENT_PRIVATE_IFACE);
                            let _ = private
                                .call::<_, _, ()>("EndSessionResponse", &(true, ""))
                                .await;
                        }
                        if member == "QueryEndSession" {
                            let ok = !objects.load(Ordering::Acquire);
                            let private = proxy(&client, &id, CLIENT_PRIVATE_IFACE);
                            let _ = private
                                .call::<_, _, ()>(
                                    "EndSessionResponse",
                                    &(ok, if ok { "" } else { "Unsaved document" }),
                                )
                                .await;
                        }
                    }
                });
            });
        }

        // Restart…: the objection reaches the dialog as an inhibitor
        // naming the client; Cancel tells the client.
        let reboot = call_in_thread(&bus, "Reboot", None);
        wait_until("Reboot's dialog", || opened.lock().unwrap().len() == 1);
        let listed = opened.lock().unwrap()[0].3.clone();
        assert_eq!(listed.len(), 1);
        let objection = proxy(&shell, &listed[0], "org.gnome.SessionManager.Inhibitor");
        let reason: String = zbus::block_on(objection.call("GetReason", &())).unwrap();
        let app: String = zbus::block_on(objection.call("GetAppId", &())).unwrap();
        let from: zbus::OwnedObjectPath =
            zbus::block_on(objection.call("GetClientId", &())).unwrap();
        assert_eq!(
            (reason.as_str(), app.as_str(), from.as_str()),
            ("Unsaved document", "org.example.Editor", id.as_str())
        );
        answer(&shell, "Canceled");
        assert_eq!(error_name(reboot.join().unwrap()), CANCELLED);
        wait_until("CancelEndSession", || {
            seen.lock().unwrap().iter().any(|m| m == "CancelEndSession")
        });
        assert!(zbus::block_on(objection.call::<_, _, String>("GetReason", &())).is_err());
        assert!(performed.lock().unwrap().is_empty());

        // A client that agrees adds nothing to the dialog, and the
        // confirmed end reaches it as EndSession.
        objects.store(false, Ordering::Release);
        let reboot = call_in_thread(&bus, "Reboot", None);
        wait_until("the second dialog", || opened.lock().unwrap().len() == 2);
        assert!(opened.lock().unwrap()[1].3.is_empty());
        answer(&shell, "ConfirmedReboot");
        reboot.join().unwrap().unwrap();
        assert_eq!(*performed.lock().unwrap(), [Act::End(EndSession::Reboot)]);
        // The confirmed restart asked the client before the dialog and
        // leaves the rest to logind: no EndSession (at-spi2-registryd
        // quits on it) and no Stop.
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(
            *seen.lock().unwrap(),
            ["QueryEndSession", "CancelEndSession", "QueryEndSession"]
        );

        // Unregistering stops the questions.
        zbus::block_on(manager.call::<_, _, ()>(
            "UnregisterClient",
            &(zbus::ObjectPath::try_from(id.as_str()).unwrap(),),
        ))
        .unwrap();
        let clients: Vec<zbus::OwnedObjectPath> =
            zbus::block_on(manager.call("GetClients", &())).unwrap();
        assert!(clients.is_empty());
    }

    /// #1472: a caller cannot size the manager's state: long ids and more
    /// than 32 clients are refused, and an objection's reason is cut.
    #[test]
    fn a_bus_caller_cannot_register_or_answer_without_bound() {
        let bus = TestBus::spawn();
        let service = bus.connect();
        let (perform, _performed) = recorder();
        let policy: Policy = Arc::new(|| (false, true));
        let registry = Arc::new(Mutex::new(Registry::default()));
        let _watcher =
            serve_with(&service, registry, Share::default(), true, policy, perform).unwrap();
        zbus::block_on(service.request_name(NAME)).unwrap();
        let (shell, opened) = fake_shell(&bus);

        let client = bus.connect();
        let manager = proxy(&client, PATH, "org.gnome.SessionManager");
        let register = |app_id: &str, startup_id: &str| {
            zbus::block_on(
                manager
                    .call::<_, _, zbus::OwnedObjectPath>("RegisterClient", &(app_id, startup_id)),
            )
        };
        let long = "x".repeat(1 << 20);
        for (app_id, startup_id) in [(long.as_str(), ""), ("org.example.A", long.as_str())] {
            assert_eq!(
                error_name(register(app_id, startup_id).map(|_| ())),
                "org.gnome.SessionManager.GeneralError"
            );
        }
        let ids: Vec<_> = (0..32)
            .map(|_| register("org.example.A", "").unwrap())
            .collect();
        assert_eq!(
            error_name(register("org.example.A", "").map(|_| ())),
            "org.gnome.SessionManager.GeneralError"
        );

        // Unregistering makes room again; one client is left to object.
        for id in &ids {
            zbus::block_on(manager.call::<_, _, ()>("UnregisterClient", &(id,))).unwrap();
        }
        let id = register("org.example.A", "").unwrap();
        let responder = client.clone();
        std::thread::spawn(move || {
            zbus::block_on(async {
                let mut stream = zbus::MessageStream::from(&responder);
                while let Some(Ok(message)) = stream.next().await {
                    if message.header().member().map(|m| m.as_str()) == Some("QueryEndSession") {
                        let _ = proxy(&responder, id.as_str(), CLIENT_PRIVATE_IFACE)
                            .call::<_, _, ()>("EndSessionResponse", &(false, long.as_str()))
                            .await;
                    }
                }
            });
        });
        let reboot = call_in_thread(&bus, "Reboot", None);
        wait_until("Reboot's dialog", || opened.lock().unwrap().len() == 1);
        let listed = opened.lock().unwrap()[0].3.clone();
        assert_eq!(listed.len(), 1, "a long reason still objects");
        let objection = proxy(&shell, &listed[0], "org.gnome.SessionManager.Inhibitor");
        let reason: String = zbus::block_on(objection.call("GetReason", &())).unwrap();
        assert_eq!(reason, "x".repeat(1024));
        answer(&shell, "Canceled");
        assert_eq!(error_name(reboot.join().unwrap()), CANCELLED);
    }

    type Heard = Arc<Mutex<Vec<(String, Option<u32>, Instant)>>>;

    /// Callers that send a request and leave at once, without waiting for
    /// the reply: the departure may be handled before the request, and what
    /// the request then stored must go all the same.
    #[test]
    fn a_caller_gone_before_its_request_is_handled_leaves_nothing() {
        let bus = TestBus::spawn();
        let service = bus.connect();
        let (perform, _performed) = recorder();
        let policy: Policy = Arc::new(|| (false, true));
        let registry = Arc::new(Mutex::new(Registry::default()));
        let _watcher = serve_with(
            &service,
            registry.clone(),
            Share::default(),
            true,
            policy,
            perform,
        )
        .unwrap();
        zbus::block_on(service.request_name(NAME)).unwrap();

        let witness = bus.connect();
        let manager = proxy(&witness, PATH, "org.gnome.SessionManager");
        let mut left = Vec::new();
        for _ in 0..100 {
            let caller = bus.connect();
            let requests = proxy(&caller, PATH, "org.gnome.SessionManager");
            zbus::block_on(async {
                for _ in 0..4 {
                    requests
                        .call_noreply("RegisterClient", &("org.example.Gone", ""))
                        .await
                        .unwrap();
                    requests
                        .call_noreply("Inhibit", &("org.example.Gone", 0u32, "busy", FLAG_IDLE))
                        .await
                        .unwrap();
                }
            });
            left.push(caller.unique_name().unwrap().to_string());
            drop(requests);
            let _ = zbus::block_on(caller.close());
        }
        // Answered after everything sent before it was at least received.
        let _: bool = zbus::block_on(manager.call("IsInhibited", &(FLAG_IDLE,))).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        wait_until("nothing kept for callers that left", || {
            let registry = registry.lock().unwrap();
            !left.iter().any(|name| registry.holds(name))
        });
        let clients: Vec<zbus::OwnedObjectPath> =
            zbus::block_on(manager.call("GetClients", &())).unwrap();
        assert!(clients.is_empty());
        assert!(!zbus::block_on(manager.call::<_, _, bool>("IsInhibited", &(FLAG_IDLE,))).unwrap());

        // Nor are their objects still exported.
        let node: String = zbus::block_on(
            proxy(&witness, PATH, "org.freedesktop.DBus.Introspectable").call("Introspect", &()),
        )
        .unwrap();
        assert!(!node.contains("node name=\"Client"), "{node}");
        assert!(!node.contains("node name=\"Inhibitor"), "{node}");
    }

    /// Each end carried out: when, and whether a newcomer then saw the
    /// session running and how its `RegisterClient` failed.
    type Ended = Arc<Mutex<Vec<(Act, Instant, bool, String)>>>;

    /// A gnome-settings-daemon plugin on its own connection: it registers
    /// (`gnome_settings_session` / `register_with_gnome_session`), agrees
    /// to `QueryEndSession` at once and to `EndSession` after `end_delay`
    /// (`None`: never), and records each ClientPrivate signal.
    fn gsd_client(
        bus: &TestBus,
        app_id: &str,
        end_delay: Option<Duration>,
    ) -> (zbus::OwnedObjectPath, Heard) {
        let client = bus.connect();
        let manager = proxy(&client, PATH, "org.gnome.SessionManager");
        let id: zbus::OwnedObjectPath =
            zbus::block_on(manager.call("RegisterClient", &(app_id, ""))).unwrap();
        let heard: Heard = Arc::default();
        let (log, path) = (heard.clone(), id.to_string());
        std::thread::spawn(move || {
            zbus::block_on(async {
                let mut stream = zbus::MessageStream::from(&client);
                while let Some(Ok(message)) = stream.next().await {
                    let header = message.header();
                    if header.interface().map(|i| i.as_str()) != Some(CLIENT_PRIVATE_IFACE)
                        || header.message_type() != zbus::message::Type::Signal
                    {
                        continue;
                    }
                    let Some(member) = header.member().map(|m| m.to_string()) else {
                        continue;
                    };
                    let flags = message.body().deserialize::<(u32,)>().ok().map(|f| f.0);
                    log.lock()
                        .unwrap()
                        .push((member.clone(), flags, Instant::now()));
                    let delay = match member.as_str() {
                        "QueryEndSession" => Some(Duration::ZERO),
                        "EndSession" => end_delay,
                        _ => None,
                    };
                    if let Some(delay) = delay {
                        async_io::Timer::after(delay).await;
                        let private = proxy(&client, &path, CLIENT_PRIVATE_IFACE);
                        let _ = private
                            .call::<_, _, ()>("EndSessionResponse", &(true, ""))
                            .await;
                    }
                }
            });
        });
        (id, heard)
    }

    fn members(heard: &Heard) -> Vec<String> {
        heard.lock().unwrap().iter().map(|h| h.0.clone()).collect()
    }

    #[test]
    fn gnome_session_ctl_initializes_and_only_a_confirmed_logout_stops_clients() {
        let bus = TestBus::spawn();
        let service = bus.connect();
        // The performer notes, while it runs, what a newcomer sees.
        let performed: Ended = Arc::default();
        let perform: Performer = {
            let (performed, address) = (performed.clone(), bus.address.clone());
            Arc::new(move |act| {
                let late =
                    zbus::block_on(zbus::connection::Builder::address(address.as_str()).build())
                        .unwrap();
                let manager = proxy(&late, PATH, "org.gnome.SessionManager");
                let running: bool = zbus::block_on(manager.call("IsSessionRunning", &())).unwrap();
                // A power off leaves the session running; a logout does not.
                let refused = match zbus::block_on(manager.call::<_, _, zbus::OwnedObjectPath>(
                    "RegisterClient",
                    &("org.example.Late", ""),
                )) {
                    Ok(_) => String::from("registered"),
                    Err(e) => error_name(Err(e)),
                };
                performed
                    .lock()
                    .unwrap()
                    .push((act, Instant::now(), running, refused));
            })
        };
        let registry = Arc::new(Mutex::new(Registry::default()));
        const SKEW: Duration = Duration::from_millis(50);
        let timeout = Duration::from_millis(1200);
        let _watcher = serve_timed(
            &service,
            registry,
            Share::default(),
            true,
            Hooks {
                policy: Arc::new(|| (false, true)),
                perform,
                ends: Arc::new(really_ends),
                end_timeout: timeout,
                restore: Restore::disabled(),
            },
        )
        .unwrap();
        zbus::block_on(service.request_name(NAME)).unwrap();
        let (shell, opened) = fake_shell(&bus);

        // The manager's own signals, as gnome-session-ctl's peers see them.
        let observer = bus.connect();
        let announced: Arc<Mutex<Vec<String>>> = Arc::default();
        {
            let (observer, announced) = (observer.clone(), announced.clone());
            let rule = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .interface(NAME)
                .path(PATH)
                .build()
                .unwrap();
            let mut stream = zbus::block_on(zbus::MessageStream::for_match_rule(
                rule,
                &observer,
                NonZeroUsize::new(64),
            ))
            .unwrap();
            std::thread::spawn(move || {
                zbus::block_on(async {
                    while let Some(Ok(message)) = stream.next().await {
                        if let Some(member) = message.header().member() {
                            announced.lock().unwrap().push(member.to_string());
                        }
                    }
                });
            });
        }
        let manager = proxy(&observer, PATH, "org.gnome.SessionManager");
        let running = || -> bool { zbus::block_on(manager.call("IsSessionRunning", &())).unwrap() };

        // gnome-session-ctl --signal-init: the session starts running,
        // once.
        assert!(!running());
        zbus::block_on(manager.call::<_, _, ()>("Initialized", &())).unwrap();
        assert!(running());
        wait_until("SessionRunning", || {
            announced
                .lock()
                .unwrap()
                .iter()
                .any(|m| m == "SessionRunning")
        });
        assert_eq!(
            error_name(zbus::block_on(manager.call::<_, _, ()>("Initialized", &()))),
            "org.gnome.SessionManager.NotInInitialization"
        );

        // gsd-power answers EndSession after a moment; gsd-silent never.
        let (_, power) = gsd_client(
            &bus,
            "org.gnome.SettingsDaemon.Power",
            Some(Duration::from_millis(200)),
        );
        let (_, silent) = gsd_client(&bus, "org.gnome.SettingsDaemon.Silent", None);

        // Log Out…, cancelled: the daemons are asked and told it is off;
        // nobody is stopped and the session keeps running.
        call_in_thread(&bus, "Logout", Some(LOGOUT_MODE_NORMAL))
            .join()
            .unwrap()
            .unwrap();
        wait_until("Logout's dialog", || opened.lock().unwrap().len() == 1);
        answer(&shell, "Canceled");
        wait_until("CancelEndSession", || {
            [&power, &silent]
                .iter()
                .all(|h| members(h).iter().any(|m| m == "CancelEndSession"))
        });
        std::thread::sleep(Duration::from_millis(200));
        for heard in [&power, &silent] {
            assert_eq!(members(heard), ["QueryEndSession", "CancelEndSession"]);
        }
        assert!(running());
        assert!(!announced.lock().unwrap().iter().any(|m| m == "SessionOver"));
        assert!(performed.lock().unwrap().is_empty());

        // Power Off… confirmed: the daemons were asked before the dialog;
        // no EndSession or Stop, since the compositor stays up until
        // logind takes the session down, and the session would otherwise
        // carry on without them when logind does not go through (here it
        // never does).
        let shutdown = call_in_thread(&bus, "Shutdown", None);
        wait_until("Shutdown's dialog", || opened.lock().unwrap().len() == 2);
        answer(&shell, "ConfirmedShutdown");
        wait_until("the power off", || performed.lock().unwrap().len() == 1);
        shutdown.join().unwrap().unwrap();
        {
            let (act, _, was_running, late) = performed.lock().unwrap()[0].clone();
            assert_eq!(act, Act::End(EndSession::Shutdown));
            // logind is asked from a running session that still takes clients.
            assert!(was_running);
            assert_eq!(late, "registered");
        }
        wait_until("the session running again", running);
        std::thread::sleep(Duration::from_millis(200));
        for heard in [&power, &silent] {
            assert_eq!(
                members(heard),
                ["QueryEndSession", "CancelEndSession", "QueryEndSession"],
                "a power off ends no daemon's session"
            );
        }

        // Log Out… confirmed: SessionOver, EndSession(forceful) to each
        // daemon, the wait for every answer (the silent one only until
        // the timeout), Stop to each, then the end itself.
        call_in_thread(&bus, "Logout", Some(LOGOUT_MODE_NORMAL))
            .join()
            .unwrap()
            .unwrap();
        wait_until("the third dialog", || opened.lock().unwrap().len() == 3);
        answer(&shell, "ConfirmedLogout");
        wait_until("the logout", || performed.lock().unwrap().len() == 2);
        wait_until("Stop", || {
            [&power, &silent]
                .iter()
                .all(|h| members(h).iter().any(|m| m == "Stop"))
        });
        for heard in [&power, &silent] {
            let heard = heard.lock().unwrap();
            let order: Vec<_> = heard.iter().map(|h| (h.0.as_str(), h.1)).collect();
            assert_eq!(
                order,
                [
                    ("QueryEndSession", Some(0)),
                    ("CancelEndSession", None),
                    ("QueryEndSession", Some(0)),
                    ("QueryEndSession", Some(0)),
                    ("EndSession", Some(END_FLAG_FORCEFUL)),
                    ("Stop", None),
                ]
            );
            // Stop waited for the answers: the silent daemon's timeout.
            let waited = heard[5].2.duration_since(heard[4].2);
            // The server's deadline starts when it emits EndSession; the
            // daemon stamps it on receipt, which can trail by well under a
            // millisecond, so allow that skew.
            assert!(waited + SKEW >= timeout, "Stop after {waited:?}");
            assert!(
                waited < timeout + Duration::from_secs(2),
                "Stop after {waited:?}"
            );
        }
        assert!(announced.lock().unwrap().iter().any(|m| m == "SessionOver"));
        let (act, at, was_running, refused) = performed.lock().unwrap()[1].clone();
        assert_eq!(act, Act::End(EndSession::Logout));
        assert!(at + SKEW >= power.lock().unwrap()[4].2 + timeout);
        // While the session ends, it is not running and takes no clients.
        assert!(!was_running);
        assert_eq!(refused, "org.gnome.SessionManager.NotInRunning");
    }

    #[test]
    fn gsd_power_key_shutdown_opens_the_shells_dialog_and_follows_its_answer() {
        let bus = TestBus::spawn();
        let service = bus.connect();
        let locked_down = Arc::new(AtomicBool::new(false));
        let prompt = Arc::new(AtomicBool::new(true));
        let policy: Policy = {
            let (locked_down, prompt) = (locked_down.clone(), prompt.clone());
            Arc::new(move || {
                (
                    locked_down.load(Ordering::Acquire),
                    prompt.load(Ordering::Acquire),
                )
            })
        };
        let registry = Arc::new(Mutex::new(Registry::default()));
        let (perform, performed) = recorder();
        let _watcher =
            serve_with(&service, registry, Share::default(), true, policy, perform).unwrap();
        zbus::block_on(service.request_name(NAME)).unwrap();

        let (shell, opened) = fake_shell(&bus);

        // An application holds a logout inhibitor: its path reaches Open.
        let app = bus.connect();
        let as_app = proxy(&app, PATH, "org.gnome.SessionManager");
        let _cookie: u32 = zbus::block_on(as_app.call(
            "Inhibit",
            &("org.example.Editor", 0u32, "Unsaved", FLAG_LOGOUT),
        ))
        .unwrap();

        // gsd-media-keys' Shutdown (power-button-action interactive): the
        // dialog opens with gsm-shell.c's arguments and the call waits.
        let shutdown = call_in_thread(&bus, "Shutdown", None);
        wait_until("Shutdown's dialog", || opened.lock().unwrap().len() == 1);
        assert_eq!(
            opened.lock().unwrap()[0],
            (
                1,
                0,
                AUTOMATIC_ACTION_TIMEOUT,
                vec![format!("{INHIBITOR_PREFIX}1")]
            )
        );
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !shutdown.is_finished(),
            "Shutdown answered before the dialog"
        );
        answer(&shell, "ConfirmedShutdown");
        shutdown.join().unwrap().unwrap();
        // gnome-session powers off once the shell confirms.
        assert_eq!(*performed.lock().unwrap(), [Act::End(EndSession::Shutdown)]);

        // Reboot, cancelled: gnome-session fails the task as cancelled.
        let reboot = call_in_thread(&bus, "Reboot", None);
        wait_until("Reboot's dialog", || opened.lock().unwrap().len() == 2);
        assert_eq!(opened.lock().unwrap()[1].0, 2);
        answer(&shell, "Canceled");
        answer(&shell, "Closed");
        assert_eq!(error_name(reboot.join().unwrap()), CANCELLED);

        // Logout(0) answers once the dialog is open, as gsm_manager_logout.
        call_in_thread(&bus, "Logout", Some(LOGOUT_MODE_NORMAL))
            .join()
            .unwrap()
            .unwrap();
        assert_eq!(opened.lock().unwrap()[2].0, 0);
        assert_eq!(
            error_name(call_in_thread(&bus, "Logout", Some(9)).join().unwrap()),
            "org.gnome.SessionManager.InvalidOption"
        );

        // The nested preview (no hardware session) never ends a session
        // without the dialog, even with logout-prompt off.
        prompt.store(false, Ordering::Release);
        let forced = call_in_thread(&bus, "Logout", Some(LOGOUT_MODE_FORCE));
        forced.join().unwrap().unwrap();
        assert_eq!(opened.lock().unwrap()[3].0, 0);

        // A shell leaving the bus fails a waiting Shutdown.
        let pending = call_in_thread(&bus, "Shutdown", None);
        wait_until("the last dialog", || opened.lock().unwrap().len() == 5);
        zbus::block_on(shell.release_name(SHELL_NAME)).unwrap();
        assert_eq!(error_name(pending.join().unwrap()), CANCELLED);

        // disable-log-out refuses Shutdown before any dialog.
        locked_down.store(true, Ordering::Release);
        assert_eq!(
            error_name(call_in_thread(&bus, "Shutdown", None).join().unwrap()),
            "org.gnome.SessionManager.LockedDown"
        );
        assert_eq!(opened.lock().unwrap().len(), 5);
        // Nothing but the confirmed Shutdown was ever carried out.
        assert_eq!(*performed.lock().unwrap(), [Act::End(EndSession::Shutdown)]);
    }

    /// App relaunch on (#1634), its store at `path`: every app id but
    /// `org.example.Gone` has a desktop file, and `save-restore` reads
    /// `keep`.
    fn restore_on(path: &std::path::Path, keep: Arc<AtomicBool>) -> Restore {
        let restore = Restore {
            has_desktop_file: Arc::new(|app_id| app_id != "org.example.Gone"),
            save_restore: Arc::new(move || keep.load(Ordering::Acquire)),
            ..Restore::new(true)
        };
        assert!(restore.attach(path.to_path_buf()).is_empty());
        restore
    }

    fn stored(path: &std::path::Path) -> crate::app_restore::AppStore {
        crate::app_restore::AppStore::load(path)
    }

    #[test]
    fn the_portal_registers_into_the_same_store_and_close2_tells_quits_from_crashes() {
        use crate::app_restore::{InstanceState, REASON_LAUNCH, REASON_RECOVER};
        use zbus::{OwnedObjectPath, OwnedVariant, Variant};
        let bus = TestBus::spawn();
        let service = bus.connect();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tuna/app-sessions.json");
        let restore = restore_on(&path, Arc::new(AtomicBool::new(true)));
        let (perform, _performed) = recorder();
        let _watcher = serve_timed(
            &service,
            Arc::new(Mutex::new(Registry::default())),
            Share::default(),
            true,
            Hooks {
                policy: Arc::new(|| (false, true)),
                perform,
                ends: Arc::new(|_| false),
                end_timeout: END_SESSION_TIMEOUT,
                restore,
            },
        )
        .unwrap();
        zbus::block_on(service.request_name(save_restore_portal::BUS_NAME)).unwrap();

        let frontend = bus.connect();
        let portal = zbus::block_on(zbus::Proxy::new(
            &frontend,
            save_restore_portal::BUS_NAME,
            save_restore_portal::PATH,
            "org.freedesktop.impl.portal.SaveRestore",
        ))
        .unwrap();
        let register = |token: &str| -> (u32, String, OwnedObjectPath) {
            let handle = OwnedObjectPath::try_from(format!(
                "/org/freedesktop/portal/desktop/session/t/{token}"
            ))
            .unwrap();
            let options: HashMap<&str, Variant<'_>> = HashMap::new();
            let out: HashMap<String, OwnedVariant> =
                zbus::block_on(portal.call("Register", &(&handle, "org.example.Notes", options)))
                    .unwrap();
            (
                u32::try_from(&out["restore-reason"]).unwrap(),
                String::try_from(out["instance-id"].try_clone().unwrap()).unwrap(),
                handle,
            )
        };
        let close = |handle: &OwnedObjectPath, voluntary: bool| {
            let session = zbus::block_on(zbus::Proxy::new(
                &frontend,
                save_restore_portal::BUS_NAME,
                handle.as_str(),
                "org.freedesktop.impl.portal.Session",
            ))
            .unwrap();
            let options = HashMap::from([("voluntary", Variant::from(voluntary))]);
            let (): () = zbus::block_on(session.call("Close2", &(options,))).unwrap();
        };
        let states = || -> Vec<InstanceState> {
            stored(&path).apps["org.example.Notes"]
                .instances
                .iter()
                .map(|instance| instance.state)
                .collect()
        };

        // Gone without closing its session: the next launch recovers it.
        let (reason, first, handle) = register("a");
        assert_eq!(reason, REASON_LAUNCH);
        close(&handle, false);
        assert_eq!(states(), [InstanceState::Crashed]);
        let (reason, again, handle) = register("b");
        assert_eq!((reason, again.as_str()), (REASON_RECOVER, first.as_str()));
        // Closed by the app: a clean quit, nothing to bring back.
        close(&handle, true);
        assert_eq!(states(), []);
    }

    /// An app registered through the portal, as xdg-desktop-portal does it,
    /// that has been sent `hints` save hints.
    struct PortalApp {
        handle: zbus::OwnedObjectPath,
        frontend: zbus::Connection,
        hints: Arc<AtomicU32>,
    }

    impl PortalApp {
        fn register(bus: &TestBus, app_id: &str) -> Self {
            let frontend = bus.connect();
            let token = app_id.replace('.', "_");
            let handle = zbus::OwnedObjectPath::try_from(format!(
                "/org/freedesktop/portal/desktop/session/t/{token}"
            ))
            .unwrap();
            let hints = Arc::new(AtomicU32::new(0));
            let mut signals = zbus::block_on(async {
                Self::portal(&frontend)
                    .await
                    .receive_signal("SaveHint")
                    .await
            })
            .unwrap();
            let (mine, count) = (handle.clone(), hints.clone());
            std::thread::spawn(move || {
                while let Some(signal) = zbus::block_on(signals.next()) {
                    let (handle,): (zbus::OwnedObjectPath,) = signal.body().deserialize().unwrap();
                    if handle == mine {
                        count.fetch_add(1, Ordering::AcqRel);
                    }
                }
            });
            let options: HashMap<&str, zbus::Variant<'_>> = HashMap::new();
            let _: HashMap<String, zbus::OwnedVariant> = zbus::block_on(async {
                Self::portal(&frontend)
                    .await
                    .call("Register", &(&handle, app_id, options))
                    .await
            })
            .unwrap();
            Self {
                handle,
                frontend,
                hints,
            }
        }

        async fn portal(frontend: &zbus::Connection) -> zbus::Proxy<'static> {
            zbus::Proxy::new(
                frontend,
                save_restore_portal::BUS_NAME,
                save_restore_portal::PATH,
                "org.freedesktop.impl.portal.SaveRestore",
            )
            .await
            .unwrap()
        }

        fn hints(&self) -> u32 {
            self.hints.load(Ordering::Acquire)
        }

        fn saved(&self) {
            let (): () = zbus::block_on(async {
                Self::portal(&self.frontend)
                    .await
                    .call("SaveHintResponse", &(&self.handle,))
                    .await
            })
            .unwrap();
        }

        fn quit(&self) {
            let (): () = zbus::block_on(async {
                zbus::Proxy::new(
                    &self.frontend,
                    save_restore_portal::BUS_NAME,
                    self.handle.as_str(),
                    "org.freedesktop.impl.portal.Session",
                )
                .await
                .unwrap()
                .call("Close", &())
                .await
            })
            .unwrap();
        }
    }

    /// Serve the manager with app restore on.
    fn serve_restoring(bus: &TestBus, restore: Restore) -> (zbus::Connection, Performed) {
        let service = bus.connect();
        let (perform, performed) = recorder();
        let watcher = serve_timed(
            &service,
            Arc::new(Mutex::new(Registry::default())),
            Share::default(),
            true,
            Hooks {
                policy: Arc::new(|| (false, true)),
                perform,
                ends: Arc::new(|_| false),
                end_timeout: END_SESSION_TIMEOUT,
                restore,
            },
        )
        .unwrap();
        drop(watcher);
        zbus::block_on(service.request_name(save_restore_portal::BUS_NAME)).unwrap();
        zbus::block_on(service.request_name(NAME)).unwrap();
        (service, performed)
    }

    #[test]
    fn a_confirmed_logout_waits_for_apps_to_save_but_not_for_ones_that_left_or_never_answer() {
        let bus = TestBus::spawn();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tuna/app-sessions.json");
        let keep = Arc::new(AtomicBool::new(true));
        let (_service, performed) = serve_restoring(&bus, restore_on(&path, keep.clone()));
        let (shell, opened) = fake_shell(&bus);
        let ended = || performed.lock().unwrap().len();
        let mut dialogs = 0;
        let mut log_out = |button: &str| {
            dialogs += 1;
            call_in_thread(&bus, "Logout", Some(LOGOUT_MODE_NORMAL))
                .join()
                .unwrap()
                .unwrap();
            wait_until("the dialog", || opened.lock().unwrap().len() == dialogs);
            answer(&shell, button);
        };
        let notes = PortalApp::register(&bus, "org.example.Notes");
        let mail = PortalApp::register(&bus, "org.example.Mail");

        // Cancelled: the apps were asked to save, and nothing waits.
        log_out("Canceled");
        wait_until("the store to unseal", || !stored(&path).sealed);
        wait_until("one hint each", || notes.hints() == 1 && mail.hints() == 1);
        notes.saved();
        mail.saved();

        // Confirmed: asked again, for what changed behind the dialog. One
        // answer each is only the first save.
        log_out("ConfirmedLogout");
        wait_until("two more hints each", || {
            notes.hints() == 3 && mail.hints() == 3
        });
        notes.saved();
        mail.saved();
        notes.saved();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(ended(), 0, "ended before Mail's last save");
        mail.saved();
        wait_until("the logout", || ended() == 1);

        // An app that quits instead of answering is not waited for.
        log_out("ConfirmedLogout");
        wait_until("two more hints each", || {
            notes.hints() == 5 && mail.hints() == 5
        });
        notes.saved();
        notes.saved();
        let asked = Instant::now();
        mail.quit();
        wait_until("the second logout", || ended() == 2);
        assert!(asked.elapsed() < save_restore_portal::SAVE_TIMEOUT / 2);

        // One that never answers holds the logout up for the limit only.
        let asked = Instant::now();
        log_out("ConfirmedLogout");
        wait_until("the third logout", || ended() == 3);
        assert!(asked.elapsed() >= save_restore_portal::SAVE_TIMEOUT);

        // Nothing comes back with save-restore off: nothing to wait for.
        keep.store(false, Ordering::Release);
        let asked = Instant::now();
        log_out("ConfirmedLogout");
        wait_until("the fourth logout", || ended() == 4);
        assert!(asked.elapsed() < save_restore_portal::SAVE_TIMEOUT / 2);
    }

    #[test]
    fn the_hardware_session_follows_logind_before_it_is_published() {
        assert!(!crate::session_services::hardware_session());
        assert!(follows_logind(true));
    }

    #[test]
    fn a_relaunched_app_starts_in_a_scope_that_names_it() {
        let scope = relaunch_scope("org.example.My-App", 1);
        let pid = std::process::id();
        assert_eq!(
            scope,
            format!("app-gnome-org.example.My\\x2dApp-{pid}r1.scope")
        );
        let words = |command: std::process::Command| {
            std::iter::once(command.get_program())
                .chain(command.get_args())
                .map(|word| word.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let desktop = std::path::Path::new("/a/b.desktop");
        assert_eq!(
            words(relaunch_command(None, desktop)),
            "gio launch /a/b.desktop"
        );
        assert_eq!(
            words(relaunch_command(Some(&scope), desktop)),
            format!("systemd-run --user --scope --quiet --collect --slice=app.slice --unit {scope} -- gio launch /a/b.desktop")
        );
    }

    /// logind's `Inhibit`: held while the pipe's write end is open.
    struct Inhibitors(Arc<Mutex<Vec<std::io::PipeReader>>>);

    #[interface(name = "org.freedesktop.login1.Manager")]
    impl Inhibitors {
        fn inhibit(&self, what: &str, _who: &str, _why: &str, mode: &str) -> zbus::OwnedFd {
            assert_eq!((what, mode), ("sleep:shutdown", "delay"));
            let (reader, writer) = std::io::pipe().unwrap();
            self.0.lock().unwrap().push(reader);
            std::os::fd::OwnedFd::from(writer).into()
        }
    }

    #[test]
    fn sleep_and_an_outside_reboot_wait_for_apps_to_save() {
        use std::os::fd::AsRawFd;
        let bus = TestBus::spawn();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tuna/app-sessions.json");
        let restore = restore_on(&path, Arc::new(AtomicBool::new(true)));
        let (service, _) = serve_restoring(&bus, restore.clone());
        let notes = PortalApp::register(&bus, "org.example.Notes");

        let pipes = Arc::new(Mutex::new(Vec::new()));
        let logind = bus.connect();
        zbus::block_on(
            logind
                .object_server()
                .at("/org/freedesktop/login1", Inhibitors(pipes.clone())),
        )
        .unwrap();
        zbus::block_on(logind.request_name("org.freedesktop.login1")).unwrap();
        let prepare = |signal: &str, begins: bool| {
            zbus::block_on(logind.emit_signal(
                None::<()>,
                "/org/freedesktop/login1",
                "org.freedesktop.login1.Manager",
                signal,
                &(begins,),
            ))
            .unwrap();
        };
        let taken = || pipes.lock().unwrap().len();
        let held = |index: usize| {
            let pipes = pipes.lock().unwrap();
            let mut poll = libc::pollfd {
                fd: pipes[index].as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid pollfd for a descriptor `pipes` keeps open.
            assert!(unsafe { libc::poll(&mut poll, 1, 0) } >= 0);
            poll.revents & libc::POLLHUP == 0
        };
        let system = bus.connect();
        std::thread::spawn(move || {
            zbus::block_on(save_before_logind_acts(service, system, restore))
        });

        wait_until("the inhibitor", || taken() == 1);
        prepare("PrepareForSleep", true);
        wait_until("a hint", || notes.hints() == 1);
        assert!(held(0), "sleep went ahead of the save");
        notes.saved();
        wait_until("sleep to go ahead", || !held(0));
        assert_eq!(taken(), 1, "nothing is held back while asleep");
        prepare("PrepareForSleep", false);
        wait_until("the inhibitor again", || taken() == 2);
        assert!(held(1));
        assert_eq!(notes.hints(), 1, "waking asks for no save");
        assert!(!stored(&path).sealed);

        // `systemctl reboot`: what logind stops now was open, not crashed.
        prepare("PrepareForShutdown", true);
        wait_until("another hint", || notes.hints() == 2);
        assert!(stored(&path).sealed);
        assert!(held(1), "the reboot went ahead of the save");
        notes.saved();
        wait_until("the reboot to go ahead", || !held(1));
        // Called off: the session goes on as before.
        prepare("PrepareForShutdown", false);
        wait_until("the inhibitor once more", || taken() == 3);
        assert!(!stored(&path).sealed);
    }

    #[test]
    fn apps_register_for_restore_and_the_end_of_the_session_seals_them() {
        use crate::app_restore::{InstanceState, REASON_LAUNCH, REASON_RESTORE};
        let bus = TestBus::spawn();
        let service = bus.connect();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tuna/app-sessions.json");
        let keep = Arc::new(AtomicBool::new(true));
        let restore = restore_on(&path, keep.clone());
        let (perform, performed) = recorder();
        let _watcher = serve_timed(
            &service,
            Arc::new(Mutex::new(Registry::default())),
            Share::default(),
            true,
            Hooks {
                policy: Arc::new(|| (false, true)),
                perform,
                // Only the store is under test: no END_SESSION phase.
                ends: Arc::new(|_| false),
                end_timeout: END_SESSION_TIMEOUT,
                restore,
            },
        )
        .unwrap();
        zbus::block_on(service.request_name(NAME)).unwrap();
        let (shell, opened) = fake_shell(&bus);

        // GTK's request_restore: RegisterRestore(app_id, "").
        let app = bus.connect();
        let manager = proxy(&app, PATH, "org.gnome.SessionManager");
        assert!(zbus::block_on(manager.get_property::<bool>("RestoreSupported")).unwrap());
        let (reason, id, cleanup): (u32, String, Vec<String>) =
            zbus::block_on(manager.call("RegisterRestore", &("org.example.Notes", ""))).unwrap();
        assert_eq!(reason, REASON_LAUNCH);
        assert!(
            id.starts_with("tuna-") && cleanup.is_empty(),
            "{id} {cleanup:?}"
        );
        let refused = zbus::block_on(manager.call::<_, _, (u32, String, Vec<String>)>(
            "RegisterRestore",
            &("org.example.Gone", ""),
        ))
        .unwrap_err();
        assert!(
            matches!(&refused, zbus::Error::MethodError(name, _, _)
                if name.as_str() == "org.gnome.SessionManager.GeneralError"),
            "{refused:?}"
        );
        let saved = stored(&path);
        assert_eq!(saved.apps["org.example.Notes"].instances[0].id, id);
        assert!(!saved.sealed);

        // Log Out… then Cancel: sealed while the dialog shows, unsealed after.
        call_in_thread(&bus, "Logout", Some(LOGOUT_MODE_NORMAL))
            .join()
            .unwrap()
            .unwrap();
        wait_until("the logout dialog", || opened.lock().unwrap().len() == 1);
        assert!(stored(&path).sealed, "sealed as the end is asked for");
        answer(&shell, "Canceled");
        wait_until("the store to unseal", || !stored(&path).sealed);

        // Log Out… confirmed: the app quitting with the session stays saved.
        call_in_thread(&bus, "Logout", Some(LOGOUT_MODE_NORMAL))
            .join()
            .unwrap()
            .unwrap();
        wait_until("the second dialog", || opened.lock().unwrap().len() == 2);
        answer(&shell, "ConfirmedLogout");
        wait_until("the logout", || {
            performed
                .lock()
                .unwrap()
                .contains(&Act::End(EndSession::Logout))
        });
        drop(manager);
        drop(app);
        std::thread::sleep(Duration::from_millis(300));
        let mut saved = stored(&path);
        assert!(saved.sealed);
        assert_eq!(
            saved.apps["org.example.Notes"].instances[0].state,
            InstanceState::Running
        );
        // The next login relaunches it, and it registers with reason restore.
        assert_eq!(
            saved.login(true),
            vec![("org.example.Notes".to_owned(), id.clone())]
        );
        let (reason, again, _) = saved
            .register("org.example.Notes", ":1.99", true, 2, &mut || {
                "unused".into()
            })
            .unwrap();
        assert_eq!((reason, again), (REASON_RESTORE, id.clone()));

        // With save-restore false a confirmed logout discards it all.
        keep.store(false, Ordering::Release);
        let app = bus.connect();
        let manager = proxy(&app, PATH, "org.gnome.SessionManager");
        let (_, second, _): (u32, String, Vec<String>) =
            zbus::block_on(manager.call("RegisterRestore", &("org.example.Mail", ""))).unwrap();
        call_in_thread(&bus, "Logout", Some(LOGOUT_MODE_NORMAL))
            .join()
            .unwrap()
            .unwrap();
        wait_until("the third dialog", || opened.lock().unwrap().len() == 3);
        answer(&shell, "ConfirmedLogout");
        wait_until("the saved apps to be discarded", || {
            stored(&path)
                .apps
                .get("org.example.Mail")
                .is_some_and(|record| {
                    record.instances.is_empty() && record.discarded.contains(&second)
                })
        });
        let mut saved = stored(&path);
        assert!(saved.sealed);
        assert!(saved.login(true).is_empty(), "nothing is relaunched");
    }

    #[test]
    fn with_app_restore_off_the_restore_methods_do_not_exist() {
        let bus = TestBus::spawn();
        let service = bus.connect();
        let registry = Arc::new(Mutex::new(Registry::default()));
        let _watcher = serve_on(
            &service,
            registry,
            Share::default(),
            true,
            Restore::disabled(),
        )
        .unwrap();
        zbus::block_on(service.request_name(NAME)).unwrap();
        let app = bus.connect();
        let manager = proxy(&app, PATH, "org.gnome.SessionManager");
        assert!(!zbus::block_on(manager.get_property::<bool>("RestoreSupported")).unwrap());
        // GTK matches G_DBUS_ERROR_UNKNOWN_METHOD and carries on without a
        // session manager, as against gnome-session 51 in GNOME 51.
        for (method, result) in [
            (
                "RegisterRestore",
                zbus::block_on(manager.call::<_, _, (u32, String, Vec<String>)>(
                    "RegisterRestore",
                    &("org.example.Notes", ""),
                ))
                .map(drop),
            ),
            (
                "UnregisterRestore",
                zbus::block_on(
                    manager.call::<_, _, ()>("UnregisterRestore", &("org.example.Notes", "tuna-1")),
                ),
            ),
            (
                "DeletedInstanceIds",
                zbus::block_on(manager.call::<_, _, ()>(
                    "DeletedInstanceIds",
                    &("org.example.Notes", vec!["tuna-1"]),
                )),
            ),
        ] {
            assert!(
                matches!(result, Err(zbus::Error::FDO(ref e))
                    if matches!(**e, zbus::fdo::Error::UnknownMethod(_))),
                "{method}: {result:?}"
            );
        }
    }
}
