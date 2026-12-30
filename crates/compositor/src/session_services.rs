//! Publish the hardware session's display to D-Bus and systemd activation.
//! Nested sessions never change the host user's activation environment.

use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(5);
/// How often the wait for a bus name notices that the session ended. There is
/// no deadline: a late shell delays only `RegisterDisplay`, never the
/// graphical session or GDM's session-registration fallback.
const SESSION_END_POLL: Duration = Duration::from_secs(1);
/// When to say the shell is late (it is still waited for).
const SHELL_LATE: Duration = Duration::from_secs(15);
/// Wait between GDM registration retries during early session startup.
const GDM_RETRY_DELAY: Duration = Duration::from_secs(1);
/// Maximum attempts per GDM registration method across cold-boot bus stalls.
const GDM_REGISTER_ATTEMPTS: usize = 5;

/// A session utility runner: `(program, args) -> succeeded`.
type Runner<'a> = dyn FnMut(&str, &[String]) -> bool + 'a;

fn argv(list: &[&str]) -> Vec<String> {
    list.iter().map(|a| (*a).to_owned()).collect()
}

/// Run a session utility with a deadline; an absent service cannot stall login.
fn run(program: &str, args: &[String]) -> bool {
    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if start.elapsed() < TIMEOUT => {
                std::thread::sleep(Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// The display environment activated services need. An empty `DISPLAY`
/// clears a previous session's X display; the portal uses Wayland.
fn activation_vars<'a>(socket: &'a str, desktop: &'a str) -> [(&'static str, &'a str); 4] {
    [
        ("WAYLAND_DISPLAY", socket),
        ("XDG_CURRENT_DESKTOP", desktop),
        ("XDG_SESSION_TYPE", "wayland"),
        ("DISPLAY", ""),
    ]
}

/// The logind session identity gnome-session 51 uploads with the rest of
/// its environment (`gsm_util_export_user_environment`, `gsm-util.c`).
/// Units gate on it: `localsearch-3.service` and GNOME Initial Setup's
/// first-login units carry `ConditionEnvironment=XDG_SESSION_CLASS=user`,
/// so without it systemd skips LocalSearch and every activation of
/// `org.freedesktop.Tracker3.Miner.Files` waits out the bus timeout.
const SESSION_IDENTITY: [&str; 2] = ["XDG_SESSION_CLASS", "XDG_SESSION_DESKTOP"];

/// gnome-session 51's `variable_blacklist` (less `NOTIFY_SOCKET`, which is
/// never imported): values of one logind session that the user manager,
/// shared by all of the user's sessions, must not carry. gnome-session
/// unsets them there; so does Tuna.
const PER_SESSION: [&str; 3] = ["XDG_SEAT", "XDG_SESSION_ID", "XDG_VTNR"];

/// The session identity variables set in this session (by `pam_systemd`
/// and the display manager), as `get` reports them; empty values are
/// left out rather than imported.
fn session_identity(get: impl Fn(&str) -> Option<String>) -> Vec<(&'static str, String)> {
    SESSION_IDENTITY
        .iter()
        .filter_map(|&name| {
            get(name)
                .filter(|value| !value.is_empty())
                .map(|value| (name, value))
        })
        .collect()
}

/// `systemctl --user unset-environment` of [`PER_SESSION`].
fn systemd_unset_args() -> Vec<String> {
    let mut args = argv(&["--user", "unset-environment"]);
    args.extend(PER_SESSION.iter().map(|name| (*name).to_owned()));
    args
}

/// systemd's user manager starts the portals and every unit-backed D-Bus
/// service. `systemctl` ships with systemd; `dbus-update-activation-environment`
/// does not (Fedora and EL put it in dbus-tools, which images need not carry).
fn systemd_import_args(vars: &[(&str, &str)]) -> Vec<String> {
    let mut args = vec!["--user".to_owned(), "set-environment".to_owned()];
    args.extend(vars.iter().map(|(name, value)| format!("{name}={value}")));
    args
}

/// The bus's own activation environment, for services it starts without
/// systemd. `gdbus` ships with glib2, which the shell already needs.
fn bus_import_args(vars: &[(&str, &str)]) -> Vec<String> {
    let quote = |text: &str| format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"));
    let entries: Vec<String> = vars
        .iter()
        .map(|(name, value)| format!("{}: {}", quote(name), quote(value)))
        .collect();
    [
        "call",
        "--session",
        "--dest",
        "org.freedesktop.DBus",
        "--object-path",
        "/org/freedesktop/DBus",
        "--method",
        "org.freedesktop.DBus.UpdateActivationEnvironment",
    ]
    .into_iter()
    .map(str::to_owned)
    .chain(std::iter::once(format!("{{{}}}", entries.join(", "))))
    .collect()
}

/// Holds the systemd graphical session open for the DRM runtime's lifetime.
pub struct SessionServices {
    alive: Arc<AtomicBool>,
    leader: Option<Leader>,
    /// A user session queued tuna-session.target; the greeter queues none.
    user_session: bool,
    run: Utility,
    hardware: &'static AtomicBool,
}
impl Drop for SessionServices {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        self.hardware.store(false, Ordering::Release);
        if self.user_session {
            let _ = (self.run)("systemctl", &argv(STOP_TARGET));
        }
        if let Some(leader) = self.leader.take() {
            // gnome-session 51's leader on session end: start the shutdown
            // target, then hang up the FIFO the monitor watches (which
            // starts it again on a crash, when this never runs). Stopping
            // tuna-session.target alone leaves gnome-session.target and
            // with it graphical-session.target and the plugins running.
            let _ = (self.run)("systemctl", &argv(SHUTDOWN_GNOME_SESSION));
            drop(leader);
        }
    }
}

/// A session utility as [`run`] runs it; tests record instead.
type Utility = fn(&str, &[String]) -> bool;

const STOP_TARGET: &[&str] = &["--user", "--no-block", "stop", "tuna-session.target"];
/// Enqueue the start job without waiting for it; the worker waits.
const QUEUE_TARGET: &[&str] = &["--user", "--no-block", "start", "tuna-session.target"];
/// `leader_term_or_int_signal_cb` in gnome-session 51 `leader-systemd.c`.
const SHUTDOWN_GNOME_SESSION: &[&str] = &[
    "--user",
    "--no-block",
    "--job-mode=replace-irreversibly",
    "start",
    "gnome-session-shutdown.target",
];

/// gnome-session 51 names the leader FIFO in `leader-systemd.c` and
/// `gnome-session-ctl.c`.
const LEADER_FIFO: &str = "gnome-session-leader-fifo";

/// The session leader's end of GNOME's session monitor. tuna-session.target
/// pulls in gnome-session.target (for the settings daemon plugins, whose
/// units require gnome-session-initialized.target); that target binds to
/// gnome-session-monitor.service, which runs `gnome-session-ctl --monitor`
/// on the read end of the FIFO and starts gnome-session-shutdown.target
/// when the writer hangs up. gnome-session 51's leader holds the write end
/// for the session's life; the compositor is the Tuna session's leader, so
/// its exit, clean or not, stops those targets and the plugins with them.
struct Leader {
    slot: Arc<std::sync::Mutex<LeaderSlot>>,
}

#[derive(Default)]
struct LeaderSlot {
    fifo: Option<std::fs::File>,
    released: bool,
}

impl Leader {
    /// Create the FIFO like the GNOME leader (mode 0666, an existing one
    /// reused) and open its write end on a thread: the open waits for the
    /// monitor's read end.
    fn hold(path: std::path::PathBuf) -> Self {
        let slot: Arc<std::sync::Mutex<LeaderSlot>> = Default::default();
        let held = slot.clone();
        let _ = std::thread::Builder::new()
            .name("tuna-session-leader".into())
            .spawn(move || {
                use std::os::unix::ffi::OsStrExt;
                let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
                    return;
                };
                // SAFETY: `name` is a valid NUL-terminated path.
                if unsafe { libc::mkfifo(name.as_ptr(), 0o666) } != 0 {
                    let error = std::io::Error::last_os_error();
                    if error.raw_os_error() != Some(libc::EEXIST) {
                        eprintln!("tuna-compositor: session services: leader FIFO: {error}");
                        return;
                    }
                }
                let fifo = match std::fs::OpenOptions::new().write(true).open(&path) {
                    Ok(fifo) => fifo,
                    Err(error) => {
                        eprintln!("tuna-compositor: session services: leader FIFO: {error}");
                        return;
                    }
                };
                use std::os::unix::fs::FileTypeExt;
                if !fifo.metadata().is_ok_and(|m| m.file_type().is_fifo()) {
                    eprintln!("tuna-compositor: session services: leader FIFO is not a FIFO");
                    return;
                }
                if let Ok(mut slot) = held.lock() {
                    if !slot.released {
                        slot.fifo = Some(fifo);
                        eprintln!(
                            "tuna-compositor: session services: holding the session leader FIFO"
                        );
                    }
                }
            });
        Self { slot }
    }
}

impl Drop for Leader {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.slot.lock() {
            slot.released = true;
            slot.fifo = None;
        }
    }
}

/// Whether this process published a hardware session (X11 service
/// targets follow Xwayland only there).
static HARDWARE_SESSION: AtomicBool = AtomicBool::new(false);

/// Whether this compositor runs the hardware session (its logind
/// session is its own, so session-ending calls may act on it).
pub fn hardware_session() -> bool {
    HARDWARE_SESSION.load(Ordering::Acquire)
}

/// GNOME Shell 51 starts gnome-session-x11-services-ready.target once
/// Xwayland's display is set up, which brings gsd-xsettings up
/// (`windowManager.js` `_startX11Services`, mode "fail"). Mutter has
/// already published `DISPLAY`; Tuna publishes it when the display
/// becomes ready.
fn x11_ready_calls(display: u32) -> Vec<(&'static str, Vec<String>)> {
    let value = format!(":{display}");
    let vars = [("DISPLAY", value.as_str())];
    vec![
        ("systemctl", systemd_import_args(&vars)),
        ("gdbus", bus_import_args(&vars)),
        (
            "systemctl",
            argv(&[
                "--user",
                "--no-block",
                "--job-mode=fail",
                "start",
                "gnome-session-x11-services-ready.target",
            ]),
        ),
    ]
}

/// `_stopX11Services`: the display closed.
fn x11_closed_calls() -> Vec<(&'static str, Vec<String>)> {
    vec![(
        "systemctl",
        argv(&[
            "--user",
            "--no-block",
            "--job-mode=fail",
            "stop",
            "gnome-session-x11-services.target",
        ]),
    )]
}

fn run_detached(calls: Vec<(&'static str, Vec<String>)>) {
    if !HARDWARE_SESSION.load(Ordering::Acquire) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("tuna-x11-services".into())
        .spawn(move || {
            for (program, args) in calls {
                if !run(program, &args) {
                    eprintln!("tuna-compositor: session services: X11 services: {program} failed");
                }
            }
        });
}

/// Xwayland's window manager is up on `:display`.
pub fn x11_display_ready(display: u32) {
    run_detached(x11_ready_calls(display));
}

/// Xwayland went away.
pub fn x11_display_closed() {
    run_detached(x11_closed_calls());
}

/// systemd's `sd_notify(0, "READY=1")`: `tuna-greeter.service` is
/// `Type=notify`, as `org.gnome.Shell@gdm.service` is, so the login
/// session's settings daemon plugins start once the login screen is up.
/// Nothing happens outside a notify unit (`NOTIFY_SOCKET` unset).
pub fn notify_ready() {
    let Some(socket) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    if let Err(error) = send_notify(&socket, b"READY=1") {
        eprintln!("tuna-compositor: session services: READY=1: {error}");
    }
}

/// One datagram to `NOTIFY_SOCKET`: a path, or `@name` for the abstract
/// namespace (sd_notify(3)).
fn send_notify(socket: &std::ffi::OsStr, message: &[u8]) -> std::io::Result<()> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};
    let bytes = socket.as_bytes();
    let addr = match bytes.strip_prefix(b"@") {
        Some(name) => SocketAddr::from_abstract_name(name)?,
        None => SocketAddr::from_pathname(std::path::Path::new(socket))?,
    };
    UnixDatagram::unbound()?.send_to_addr(message, &addr)?;
    Ok(())
}

/// The session worker. The graphical session starts as soon as activated
/// services can see the display; it never waits on the shell. On
/// dbus-daemon a client that activates the GNOME portal before
/// graphical-session.target exists blocks for the whole D-Bus timeout
/// instead of failing fast as on dbus-broker, so gating the target on the
/// shell's bus name could skip it, and with it the portals, for good.
/// GDM is notified of the session as soon as the session target starts,
/// arming GDM's 10 s Plymouth-quit fallback (`REGISTER_DISPLAY_TIMEOUT`)
/// before waiting on the shell so a slow shell cannot block system
/// targets past D-Bus's 25 s activation timeout; `RegisterDisplay` runs
/// once the shell owns its name, then the Inhibit portal's backend is
/// started again over the shell's screen saver ([`refresh_inhibit_portal`]).
fn bring_up(
    alive: &AtomicBool,
    run: &mut Runner<'_>,
    sleep: &mut dyn FnMut(Duration),
    names: &mut dyn NameWatch,
) {
    if !start_graphical_session(alive, run) {
        return;
    }
    let session_registered = register_gdm_step(alive, run, sleep, GDM_REGISTER_SESSION, "session");
    if names.wait_for_owner(alive, SHELL_NAME) {
        if !session_registered {
            let _ = register_gdm_step(alive, run, sleep, GDM_REGISTER_SESSION, "session");
        }
        let _ = register_gdm_step(alive, run, sleep, GDM_REGISTER_DISPLAY, "display");
        if names.wait_for_owner(alive, SCREEN_SAVER_NAME) {
            refresh_inhibit_portal(run);
        }
    }
}

/// The shell's bus name, which GDM's registration waits for.
const SHELL_NAME: &str = "org.gnome.Shell";
/// GNOME's screen saver, which the shell serves.
const SCREEN_SAVER_NAME: &str = "org.gnome.ScreenSaver";

/// xdg-desktop-portal-gtk serves the Inhibit portal (GNOME 51's
/// gnome-portals.conf; xdg-desktop-portal-gnome has none). It picks how
/// once, when it starts (`inhibit_init`): through
/// `org.gnome.SessionManager`, which honours logout, user-switch, suspend
/// and idle, only if both that name and `org.gnome.ScreenSaver` have an
/// owner then; otherwise through `org.freedesktop.ScreenSaver`, which
/// refuses everything but idle ("Inhibiting other than idle not
/// supported") for the rest of the session. The portal refresh above
/// starts it before the shell has taken `org.gnome.ScreenSaver` (on GNOME
/// the shell is up before any portal), so once the shell has, a backend
/// that already runs is restarted to choose again; one not yet started
/// will choose right by itself (#1532).
fn refresh_inhibit_portal(run: &mut Runner<'_>) {
    if run(
        "systemctl",
        &argv(&[
            "--user",
            "--no-block",
            "try-restart",
            "xdg-desktop-portal-gtk.service",
        ]),
    ) {
        eprintln!(
            "tuna-compositor: session services: Inhibit portal backend refreshed over the shell's screen saver"
        );
    }
}

/// Start tuna-session.target. False when shutdown overtook it.
fn start_graphical_session(alive: &AtomicBool, run: &mut Runner<'_>) -> bool {
    if !alive.load(Ordering::Acquire) {
        return false;
    }
    // systemd refuses a manual start of graphical-session.target.
    // Our packaged target pulls it in through BindsTo instead.
    if !run(
        "systemctl",
        &argv(&["--user", "start", "tuna-session.target"]),
    ) {
        eprintln!("tuna-compositor: session services: graphical target failed");
    } else if !alive.load(Ordering::Acquire) {
        // Drop may race the start. Stop again if shutdown occurred
        // before systemd acknowledged the target.
        let _ = run("systemctl", &argv(STOP_TARGET));
        return false;
    } else {
        eprintln!("tuna-compositor: session services: graphical target active");
    }
    true
}

/// A portal backend activated before graphical-session.target (which
/// xdg-desktop-portal-gnome requires) failed or hit its start limit, and a
/// frontend from before the environment import has the wrong desktop. Clear
/// the failures and restart the frontend so it picks Tuna Desktop's backends.
/// This runs before the shell is spawned: a restart after the shell's own
/// portal request would stop the activation that request started. The
/// restart job waits behind the queued target.
fn refresh_portals(run: Utility) {
    let _ = run(
        "systemctl",
        &argv(&[
            "--user",
            "reset-failed",
            "xdg-desktop-portal-gtk.service",
            "xdg-desktop-portal-gnome.service",
        ]),
    );
    if run(
        "systemctl",
        &argv(&[
            "--user",
            "--no-block",
            "restart",
            "xdg-desktop-portal.service",
        ]),
    ) {
        eprintln!("tuna-compositor: session services: portals refreshed");
    }
}

/// Waits for session bus names.
trait NameWatch {
    /// Wait, for as long as the session lives, until `name` has an owner.
    /// False when the session ended first.
    fn wait_for_owner(&mut self, alive: &AtomicBool, name: &str) -> bool;
}

#[derive(Default)]
struct SystemBus {
    connection: Option<zbus::Connection>,
}

impl SystemBus {
    fn connect(&mut self, alive: &AtomicBool) -> Option<zbus::Connection> {
        while alive.load(Ordering::Acquire) {
            if let Some(connection) = &self.connection {
                return Some(connection.clone());
            }
            match zbus::block_on(zbus::Connection::session()) {
                Ok(connection) => self.connection = Some(connection),
                Err(_) => std::thread::sleep(SESSION_END_POLL),
            }
        }
        None
    }
}

impl NameWatch for SystemBus {
    fn wait_for_owner(&mut self, alive: &AtomicBool, name: &str) -> bool {
        let Some(connection) = self.connect(alive) else {
            return false;
        };
        let mut reported = false;
        let started = Instant::now();
        zbus::block_on(async {
            use futures_lite::{future, StreamExt as _};
            let Ok(proxy) = zbus::fdo::DBusProxy::new(&connection).await else {
                return false;
            };
            let Ok(mut changes) = proxy
                .receive_name_owner_changed_with_args(&[(0, name)])
                .await
            else {
                return false;
            };
            let Ok(bus_name) = zbus::names::BusName::try_from(name) else {
                return false;
            };
            if proxy.name_has_owner(bus_name).await.unwrap_or(false) {
                return true;
            }
            while alive.load(Ordering::Acquire) {
                let change = future::or(changes.next(), async {
                    async_io::Timer::after(SESSION_END_POLL).await;
                    None
                })
                .await;
                if change.is_some_and(|signal| signal.args().is_ok_and(|a| a.new_owner().is_some()))
                {
                    return true;
                }
                if !reported && started.elapsed() >= SHELL_LATE {
                    reported = true;
                    eprintln!(
                        "tuna-compositor: session services: shell's {name} not ready; still waiting"
                    );
                }
            }
            false
        })
    }
}

const GDM_REGISTER_SESSION: &str = "org.gnome.DisplayManager.Manager.RegisterSession";
const GDM_REGISTER_DISPLAY: &str = "org.gnome.DisplayManager.Manager.RegisterDisplay";

/// Call a GDM Manager registration method with bounded retries so a single
/// cold-boot timeout or transient D-Bus error cannot leave Plymouth active.
fn register_gdm_step(
    alive: &AtomicBool,
    run: &mut Runner<'_>,
    sleep: &mut dyn FnMut(Duration),
    method: &str,
    label: &str,
) -> bool {
    let args = argv(&[
        "call",
        "--system",
        "--dest",
        "org.gnome.DisplayManager",
        "--object-path",
        "/org/gnome/DisplayManager/Manager",
        "--method",
        method,
    ]);
    for attempt in 1..=GDM_REGISTER_ATTEMPTS {
        if !alive.load(Ordering::Acquire) {
            return false;
        }
        if run("gdbus", &args) {
            eprintln!("tuna-compositor: session services: GDM {label} registered");
            return true;
        }
        if attempt == 1 {
            eprintln!(
                "tuna-compositor: session services: GDM {label} registration failed; retrying"
            );
        }
        if attempt < GDM_REGISTER_ATTEMPTS {
            sleep(GDM_RETRY_DELAY);
        }
    }
    eprintln!(
        "tuna-compositor: session services: GDM {label} registration failed after {GDM_REGISTER_ATTEMPTS} attempts"
    );
    false
}

/// Called only for the actual DRM backend, before its shell is started.
///
/// In greeter mode (`greeter`) GDM's `gnome-session --session gnome-login`
/// leads the session: its `gnome-session@gnome-login.target` starts this
/// compositor in place of `org.gnome.Shell@gdm.service`, gnome-session
/// holds the leader FIFO, and the greeter registers with GDM itself as
/// GNOME Shell's login screen does. The compositor only publishes the
/// display so the settings daemon plugins of the login session find it.
///
/// `gdk_disable` is `tuna_shell_control::gl::app_gdk_disable`'s answer.
pub fn publish(socket: &str, greeter: bool, gdk_disable: Option<&'static str>) -> SessionServices {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "Tuna:GNOME".into());
    let identity = session_identity(|name| std::env::var(name).ok());
    publish_with(
        socket,
        greeter,
        SessionEnv {
            desktop: &desktop,
            identity: &identity,
            gdk_disable,
        },
        std::env::var_os("XDG_RUNTIME_DIR"),
        run,
        &HARDWARE_SESSION,
        |alive, mut run| {
            std::thread::spawn(move || {
                bring_up(
                    &alive,
                    &mut run,
                    &mut std::thread::sleep,
                    &mut SystemBus::default(),
                )
            });
        },
    )
}

/// What [`publish_with`] imports besides the display: the desktop name, the
/// [`session_identity`] and what applications' GDK does without.
#[derive(Clone, Copy)]
struct SessionEnv<'a> {
    desktop: &'a str,
    identity: &'a [(&'static str, String)],
    gdk_disable: Option<&'static str>,
}

/// [`publish`] with its environment, utilities, hardware-session flag and
/// session worker (`start_worker` runs [`bring_up`]) explicit. `identity`
/// is [`session_identity`]; only a user session imports it (gnome-session
/// has already uploaded the login screen's own).
fn publish_with(
    socket: &str,
    greeter: bool,
    env: SessionEnv<'_>,
    runtime_dir: Option<std::ffi::OsString>,
    run: Utility,
    hardware: &'static AtomicBool,
    start_worker: impl FnOnce(Arc<AtomicBool>, Utility),
) -> SessionServices {
    let alive = Arc::new(AtomicBool::new(true));
    let mut guard = SessionServices {
        alive: alive.clone(),
        leader: None,
        user_session: !greeter,
        run,
        hardware,
    };
    let mut vars = activation_vars(socket, env.desktop).to_vec();
    if !greeter {
        vars.extend(
            env.identity
                .iter()
                .map(|(name, value)| (*name, value.as_str())),
        );
        vars.extend(
            env.gdk_disable
                .map(|off| (tuna_shell_control::gl::GDK_DISABLE_ENV, off)),
        );
    }
    let systemd = run("systemctl", &systemd_import_args(&vars));
    let bus = run("gdbus", &bus_import_args(&vars));
    if systemd && !greeter && !run("systemctl", &systemd_unset_args()) {
        eprintln!("tuna-compositor: session services: per-session variables not cleared");
    }
    if !systemd && !bus {
        eprintln!("tuna-compositor: session services: display environment import failed");
        return guard;
    }
    eprintln!(
        "tuna-compositor: session services: display environment imported (systemd={systemd} bus={bus})"
    );
    if greeter {
        hardware.store(systemd, Ordering::Release);
        return guard;
    }
    // Queue the graphical session before returning: the shell is spawned on
    // the first loop tick, after this. A portal its toolkit activates then
    // waits behind graphical-session.target (xdg-desktop-portal-gnome is
    // After= and Requisite= it) instead of failing the requisite, which on
    // dbus-daemon leaves the caller hanging for the whole D-Bus timeout.
    if systemd && !run("systemctl", &argv(QUEUE_TARGET)) {
        eprintln!("tuna-compositor: session services: graphical target could not be queued");
    } else if systemd {
        refresh_portals(run);
    }
    if systemd {
        hardware.store(true, Ordering::Release);
        match runtime_dir.filter(|dir| !dir.is_empty()) {
            Some(dir) => {
                guard.leader = Some(Leader::hold(std::path::Path::new(&dir).join(LEADER_FIFO)))
            }
            None => eprintln!(
                "tuna-compositor: session services: no XDG_RUNTIME_DIR for the leader FIFO"
            ),
        }
    }
    start_worker(alive, run);
    guard
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_reaches_path_and_abstract_sockets() {
        use std::os::linux::net::SocketAddrExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notify");
        let listener = std::os::unix::net::UnixDatagram::bind(&path).unwrap();
        send_notify(path.as_os_str(), b"READY=1").unwrap();
        let mut buf = [0u8; 16];
        let n = listener.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"READY=1");
        let name = format!("tuna-notify-test-{}", std::process::id());
        let addr = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
        let listener = std::os::unix::net::UnixDatagram::bind_addr(&addr).unwrap();
        send_notify(std::ffi::OsStr::new(&format!("@{name}")), b"READY=1").unwrap();
        let n = listener.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"READY=1");
    }

    #[test]
    fn activation_import_names_only_the_hardware_display() {
        let vars = activation_vars("wayland-tuna", "Tuna:GNOME");
        let args = systemd_import_args(&vars);
        assert_eq!(
            args,
            [
                "--user",
                "set-environment",
                "WAYLAND_DISPLAY=wayland-tuna",
                "XDG_CURRENT_DESKTOP=Tuna:GNOME",
                "XDG_SESSION_TYPE=wayland",
                "DISPLAY="
            ]
        );
        assert!(!args.iter().any(|a| a == "import-environment"));
        let bus = bus_import_args(&vars);
        assert_eq!(
            bus.last().map(String::as_str),
            Some(
                "{'WAYLAND_DISPLAY': 'wayland-tuna', 'XDG_CURRENT_DESKTOP': 'Tuna:GNOME', \
                 'XDG_SESSION_TYPE': 'wayland', 'DISPLAY': ''}"
            )
        );
        assert!(bus
            .iter()
            .any(|a| a == "org.freedesktop.DBus.UpdateActivationEnvironment"));
    }

    #[test]
    fn the_session_identity_is_what_gnome_session_uploads_and_set() {
        let env = |name: &str| match name {
            "XDG_SESSION_CLASS" => Some("user".to_owned()),
            "XDG_SESSION_DESKTOP" => Some(String::new()),
            "XDG_SESSION_ID" => Some("2".to_owned()),
            "XDG_SEAT" => Some("seat0".to_owned()),
            _ => None,
        };
        assert_eq!(
            session_identity(env),
            [("XDG_SESSION_CLASS", "user".to_owned())],
            "set, non-empty identity only; never the per-session ID or seat"
        );
        assert!(session_identity(|_| None).is_empty());
        for name in PER_SESSION {
            assert!(!SESSION_IDENTITY.contains(&name));
        }
        assert_eq!(
            systemd_unset_args(),
            [
                "--user",
                "unset-environment",
                "XDG_SEAT",
                "XDG_SESSION_ID",
                "XDG_VTNR"
            ]
        );
    }

    #[test]
    fn the_bus_import_quotes_values_as_gvariant_strings() {
        let bus = bus_import_args(&[("XDG_CURRENT_DESKTOP", r"it's\here")]);
        assert_eq!(
            bus.last().map(String::as_str),
            Some(r"{'XDG_CURRENT_DESKTOP': 'it\'s\\here'}")
        );
    }

    #[test]
    fn session_utility_failures_are_reported() {
        assert!(!run("/definitely/missing/tuna-session-tool", &[]));
        assert!(!run("/bin/false", &[]));
        assert!(run("/bin/true", &[]));
    }

    /// A recorded session-utility call, as `program arg…`.
    fn line(program: &str, args: &[String]) -> String {
        std::iter::once(program.to_owned())
            .chain(args.iter().cloned())
            .collect::<Vec<_>>()
            .join(" ")
    }

    const START: &str = "systemctl --user start tuna-session.target";

    fn position(calls: &[String], needle: &str) -> usize {
        calls
            .iter()
            .position(|c| c.contains(needle))
            .unwrap_or_else(|| panic!("{needle} never ran: {calls:#?}"))
    }

    struct OwnedAtOnce;

    impl NameWatch for OwnedAtOnce {
        fn wait_for_owner(&mut self, _: &AtomicBool, _: &str) -> bool {
            true
        }
    }

    struct FakeBus<'a> {
        calls: &'a std::cell::RefCell<Vec<String>>,
        shell_owned: bool,
        screen_saver_owned: bool,
    }

    impl NameWatch for FakeBus<'_> {
        fn wait_for_owner(&mut self, alive: &AtomicBool, name: &str) -> bool {
            self.calls.borrow_mut().push(format!("wait {name}"));
            let owned = match name {
                "org.gnome.Shell" => self.shell_owned,
                _ => self.screen_saver_owned,
            };
            if !owned {
                alive.store(false, Ordering::Release);
            }
            owned
        }
    }

    const INHIBIT_PORTAL: &str =
        "systemctl --user --no-block try-restart xdg-desktop-portal-gtk.service";

    fn session_names(shell_owned: bool, screen_saver_owned: bool) -> Vec<String> {
        let alive = AtomicBool::new(true);
        let calls = std::cell::RefCell::new(Vec::new());
        let mut names = FakeBus {
            calls: &calls,
            shell_owned,
            screen_saver_owned,
        };
        let mut run = |program: &str, args: &[String]| {
            calls.borrow_mut().push(line(program, args));
            true
        };
        bring_up(&alive, &mut run, &mut |_| {}, &mut names);
        calls.into_inner()
    }

    fn session(shell_owned: bool) -> Vec<String> {
        session_names(shell_owned, shell_owned)
    }

    #[test]
    fn the_graphical_session_starts_before_the_shell_owns_its_name() {
        let calls = session(true);
        let start = position(&calls, START);
        let register_session = position(&calls, "RegisterSession");
        let wait = position(&calls, "wait org.gnome.Shell");
        let register_display = position(&calls, "RegisterDisplay");
        assert!(
            start < register_session && register_session < wait && wait < register_display,
            "{calls:#?}"
        );
        assert_eq!(calls.iter().filter(|c| c.contains(START)).count(), 1);
    }

    /// #1532: the portal refresh starts xdg-desktop-portal-gtk before the
    /// shell owns `org.gnome.ScreenSaver`, so it settled for the
    /// idle-only `org.freedesktop.ScreenSaver` inhibitor. Once the shell
    /// owns it, a running backend is restarted, once, to choose
    /// `org.gnome.SessionManager`.
    #[test]
    fn the_inhibit_portal_backend_starts_again_once_the_shells_screen_saver_is_up() {
        let calls = session(true);
        let register_display = position(&calls, "RegisterDisplay");
        let wait = position(&calls, "wait org.gnome.ScreenSaver");
        let restart = position(&calls, INHIBIT_PORTAL);
        assert!(register_display < wait && wait < restart, "{calls:#?}");
        assert_eq!(restart, calls.len() - 1, "{calls:#?}");
        assert_eq!(
            calls.iter().filter(|c| c.contains(INHIBIT_PORTAL)).count(),
            1
        );
    }

    #[test]
    fn a_session_that_ends_before_the_screen_saver_leaves_the_backend_alone() {
        let calls = session_names(true, false);
        assert!(calls.iter().any(|c| c.contains("RegisterDisplay")));
        assert!(
            !calls.iter().any(|c| c.contains(INHIBIT_PORTAL)),
            "{calls:#?}"
        );
        let never = session(false);
        assert!(!never.iter().any(|c| c.contains(INHIBIT_PORTAL)));
    }

    #[test]
    fn a_shell_that_never_appears_still_gets_the_graphical_session() {
        let calls = session(false);
        let start = position(&calls, START);
        let register_session = position(&calls, "RegisterSession");
        assert!(start < register_session, "{calls:#?}");
        assert!(!calls.iter().any(|c| c.contains("RegisterDisplay")));
        assert!(!calls.iter().any(|c| c.contains("stop tuna-session.target")));
    }

    #[test]
    fn gdm_registration_retries_transient_failures_for_session_and_display() {
        let alive = AtomicBool::new(true);
        let calls = std::cell::RefCell::new(Vec::new());
        let mut session_attempts = 0usize;
        let mut display_attempts = 0usize;
        let mut run = |program: &str, args: &[String]| {
            let call = line(program, args);
            calls.borrow_mut().push(call.clone());
            if call.contains("RegisterSession") {
                session_attempts += 1;
                session_attempts >= 2
            } else if call.contains("RegisterDisplay") {
                display_attempts += 1;
                display_attempts >= 3
            } else {
                true
            }
        };
        bring_up(&alive, &mut run, &mut |_| {}, &mut OwnedAtOnce);
        let calls = calls.into_inner();
        assert_eq!(session_attempts, 2, "{calls:#?}");
        assert_eq!(display_attempts, 3, "{calls:#?}");
        assert!(position(&calls, "RegisterSession") < position(&calls, "RegisterDisplay"));
    }

    #[test]
    fn early_session_registration_failure_is_retried_once_the_shell_is_up() {
        let alive = AtomicBool::new(true);
        let calls = std::cell::RefCell::new(Vec::new());
        let mut session_attempts = 0usize;
        let mut run = |program: &str, args: &[String]| {
            let call = line(program, args);
            calls.borrow_mut().push(call.clone());
            if call.contains("RegisterSession") {
                session_attempts += 1;
                session_attempts > GDM_REGISTER_ATTEMPTS
            } else {
                true
            }
        };
        bring_up(&alive, &mut run, &mut |_| {}, &mut OwnedAtOnce);
        let calls = calls.into_inner();
        assert_eq!(session_attempts, GDM_REGISTER_ATTEMPTS + 1, "{calls:#?}");
        assert!(
            calls.iter().any(|c| c.contains("RegisterDisplay")),
            "{calls:#?}"
        );
    }

    #[test]
    fn shutdown_during_the_start_stops_the_target_and_skips_the_shell() {
        let alive = AtomicBool::new(true);
        let mut calls = Vec::new();
        let mut run = |program: &str, args: &[String]| {
            let call = line(program, args);
            if call == START {
                alive.store(false, Ordering::Release);
            }
            calls.push(call);
            true
        };
        bring_up(&alive, &mut run, &mut |_| {}, &mut OwnedAtOnce);
        assert_eq!(
            calls,
            [
                START,
                "systemctl --user --no-block stop tuna-session.target"
            ]
        );
    }

    #[test]
    fn the_leader_fifo_hangs_up_for_the_monitor_when_the_session_ends() {
        use std::io::Read;
        use std::os::unix::fs::FileTypeExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LEADER_FIFO);
        let leader = Leader::hold(path.clone());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !std::fs::metadata(&path).is_ok_and(|m| m.file_type().is_fifo()) {
            assert!(std::time::Instant::now() < deadline, "no leader FIFO");
            std::thread::sleep(Duration::from_millis(10));
        }
        // gnome-session-ctl --monitor's side: a blocking read-only open,
        // then a read that returns at the writer's hang-up.
        let (done, hung_up) = std::sync::mpsc::channel();
        let monitor = std::thread::spawn({
            let path = path.clone();
            move || {
                let mut fifo = std::fs::File::open(&path).unwrap();
                let mut byte = [0u8; 1];
                let read = fifo.read(&mut byte).unwrap();
                done.send(read).unwrap();
            }
        });
        let held = std::time::Instant::now() + Duration::from_secs(5);
        while leader.slot.lock().unwrap().fifo.is_none() {
            assert!(
                std::time::Instant::now() < held,
                "leader never held the FIFO"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(hung_up.recv_timeout(Duration::from_millis(200)).is_err());
        drop(leader);
        assert_eq!(hung_up.recv_timeout(Duration::from_secs(5)), Ok(0));
        monitor.join().unwrap();
    }

    #[test]
    fn xwayland_drives_gnome_shells_x11_service_targets() {
        let ready: Vec<String> = x11_ready_calls(2)
            .into_iter()
            .map(|(program, args)| line(program, &args))
            .collect();
        assert_eq!(
            ready,
            [
                "systemctl --user set-environment DISPLAY=:2",
                "gdbus call --session --dest org.freedesktop.DBus --object-path \
                 /org/freedesktop/DBus --method \
                 org.freedesktop.DBus.UpdateActivationEnvironment {'DISPLAY': ':2'}",
                "systemctl --user --no-block --job-mode=fail start \
                 gnome-session-x11-services-ready.target",
            ]
        );
        let closed: Vec<String> = x11_closed_calls()
            .into_iter()
            .map(|(program, args)| line(program, &args))
            .collect();
        assert_eq!(
            closed,
            ["systemctl --user --no-block --job-mode=fail stop gnome-session-x11-services.target"]
        );
    }

    /// `Wants=` units of the shipped session target.
    fn wanted() -> Vec<String> {
        include_str!("../../../share/systemd/user/tuna-session.target")
            .lines()
            .filter_map(|line| line.strip_prefix("Wants="))
            .flat_map(|units| units.split_whitespace().map(str::to_owned))
            .collect()
    }

    #[test]
    fn the_session_target_starts_gnome_51s_plugins_except_those_tuna_owns() {
        let wanted = wanted();
        // gnome-session 51 gnome-session-basic-services.target and
        // gnome-session-services.target, minus Tuna's own services.
        for plugin in [
            "Datetime",
            "Housekeeping",
            "Keyboard",
            "MediaKeys",
            "Power",
            "PrintNotifications",
            "Rfkill",
            "ScreensaverProxy",
            "Sharing",
            "Smartcard",
            "Sound",
            "UsbProtection",
            "Wwan",
        ] {
            let unit = format!("org.gnome.SettingsDaemon.{plugin}.target");
            assert!(wanted.contains(&unit), "{unit} is not started: {wanted:?}");
        }
        // The compositor owns org.gnome.SettingsDaemon.Color (Night
        // Light) and runs Orca, which gsd-a11y-settings would start again.
        for owned in ["Color", "A11ySettings"] {
            let unit = format!("org.gnome.SettingsDaemon.{owned}.target");
            assert!(!wanted.contains(&unit), "{unit} conflicts with Tuna");
        }
        // XSettings follows Xwayland (gnome-session-x11-services.target),
        // and the whole service sets would start the conflicting plugins.
        for indirect in [
            "org.gnome.SettingsDaemon.XSettings.target",
            "gnome-session-basic-services.target",
            "gnome-session-services.target",
        ] {
            assert!(!wanted.iter().any(|u| u == indirect), "{indirect} wanted");
        }
        // Every plugin target is Requisite= gnome-session-initialized.target,
        // itself Requisite= gnome-session.target: same transaction.
        assert!(wanted
            .iter()
            .any(|u| u == "gnome-session-initialized.target"));
        assert!(wanted.iter().any(|u| u == "gnome-session.target"));
    }

    static GREETER_CALLS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    static GREETER_HARDWARE: AtomicBool = AtomicBool::new(false);
    fn greeter_utility(program: &str, args: &[String]) -> bool {
        GREETER_CALLS.lock().unwrap().push(line(program, args));
        true
    }

    #[test]
    fn the_greeter_publishes_only_its_display() {
        let dir = tempfile::tempdir().unwrap();
        let identity = [("XDG_SESSION_CLASS", "greeter".to_owned())];
        let guard = publish_with(
            "wayland-tuna",
            true,
            SessionEnv {
                desktop: "Tuna:GNOME",
                identity: &identity,
                gdk_disable: Some("dmabuf"),
            },
            Some(dir.path().as_os_str().to_owned()),
            greeter_utility,
            &GREETER_HARDWARE,
            |_, _| panic!("the greeter starts no session worker (no target, no GDM registration)"),
        );
        let imported = vec![
            "systemctl --user set-environment WAYLAND_DISPLAY=wayland-tuna \
             XDG_CURRENT_DESKTOP=Tuna:GNOME XDG_SESSION_TYPE=wayland DISPLAY="
                .to_owned(),
            line(
                "gdbus",
                &bus_import_args(&activation_vars("wayland-tuna", "Tuna:GNOME")),
            ),
        ];
        assert_eq!(*GREETER_CALLS.lock().unwrap(), imported);
        assert!(
            guard.leader.is_none(),
            "gnome-session holds the leader FIFO"
        );
        assert!(
            GREETER_HARDWARE.load(Ordering::Acquire),
            "its logind session is its own"
        );
        drop(guard);
        assert_eq!(
            *GREETER_CALLS.lock().unwrap(),
            imported,
            "the end stops no tuna-session.target and starts no session shutdown"
        );
        assert!(!GREETER_HARDWARE.load(Ordering::Acquire));
        assert!(!dir.path().join(LEADER_FIFO).exists());
    }

    static USER_CALLS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    static USER_HARDWARE: AtomicBool = AtomicBool::new(false);
    fn user_utility(program: &str, args: &[String]) -> bool {
        USER_CALLS.lock().unwrap().push(line(program, args));
        true
    }

    #[test]
    fn a_user_session_queues_its_target_leads_and_stops_it() {
        use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
        let dir = tempfile::tempdir().unwrap();
        let worker = std::cell::Cell::new(false);
        let identity = session_identity(|name| {
            [
                ("XDG_SESSION_CLASS", "user"),
                ("XDG_SESSION_DESKTOP", "tuna"),
                ("XDG_SESSION_ID", "2"),
                ("XDG_SEAT", "seat0"),
            ]
            .into_iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.to_owned())
        });
        let guard = publish_with(
            "wayland-tuna",
            false,
            SessionEnv {
                desktop: "Tuna:GNOME",
                identity: &identity,
                gdk_disable: Some("dmabuf"),
            },
            Some(dir.path().as_os_str().to_owned()),
            user_utility,
            &USER_HARDWARE,
            |_, _| worker.set(true),
        );
        assert!(worker.get(), "the session worker starts (target, then GDM)");
        // The session identity reaches the user manager and the bus before
        // tuna-session.target is queued, so units gated on
        // ConditionEnvironment=XDG_SESSION_CLASS=user (localsearch-3) start;
        // the per-session values are cleared there as gnome-session does.
        assert_eq!(
            USER_CALLS.lock().unwrap()[..],
            [
                "systemctl --user set-environment WAYLAND_DISPLAY=wayland-tuna \
                 XDG_CURRENT_DESKTOP=Tuna:GNOME XDG_SESSION_TYPE=wayland DISPLAY= \
                 XDG_SESSION_CLASS=user XDG_SESSION_DESKTOP=tuna GDK_DISABLE=dmabuf",
                "gdbus call --session --dest org.freedesktop.DBus --object-path \
                 /org/freedesktop/DBus --method org.freedesktop.DBus.UpdateActivationEnvironment \
                 {'WAYLAND_DISPLAY': 'wayland-tuna', 'XDG_CURRENT_DESKTOP': 'Tuna:GNOME', \
                 'XDG_SESSION_TYPE': 'wayland', 'DISPLAY': '', 'XDG_SESSION_CLASS': 'user', \
                 'XDG_SESSION_DESKTOP': 'tuna', 'GDK_DISABLE': 'dmabuf'}",
                "systemctl --user unset-environment XDG_SEAT XDG_SESSION_ID XDG_VTNR",
                "systemctl --user --no-block start tuna-session.target",
                "systemctl --user reset-failed xdg-desktop-portal-gtk.service \
                 xdg-desktop-portal-gnome.service",
                "systemctl --user --no-block restart xdg-desktop-portal.service",
            ]
        );
        assert!(guard.leader.is_some());
        assert!(USER_HARDWARE.load(Ordering::Acquire));
        // Release the leader's blocking open as gnome-session-ctl would.
        let fifo = dir.path().join(LEADER_FIFO);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !std::fs::metadata(&fifo).is_ok_and(|m| m.file_type().is_fifo()) {
            assert!(std::time::Instant::now() < deadline, "no leader FIFO");
            std::thread::sleep(Duration::from_millis(10));
        }
        let _monitor = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo)
            .unwrap();
        drop(guard);
        let calls = USER_CALLS.lock().unwrap().clone();
        assert_eq!(
            calls[calls.len() - 2..],
            [
                "systemctl --user --no-block stop tuna-session.target",
                "systemctl --user --no-block --job-mode=replace-irreversibly start \
                 gnome-session-shutdown.target",
            ]
        );
        assert!(!USER_HARDWARE.load(Ordering::Acquire));
    }
}
